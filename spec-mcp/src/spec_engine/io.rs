#[cfg(unix)]
use cap_fs_ext::OpenOptionsExt;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{ambient_authority, fs::Dir, fs::OpenOptions};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::{self, Read, Write},
    path::{Component, Path},
};
use uuid::Uuid;

const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;
const MAX_DIRECTORY_DEPTH: usize = 128;
const IO_CHUNK_BYTES: usize = 64 * 1024;

pub(crate) enum SpecScanError {
    MissingDirectory,
    Io(io::Error),
}

/// One operation's capability-rooted view of the selected canonical checkout.
/// All paths passed to this type are repository-relative and every parent is
/// reopened from the pinned root handle without following symlinks.
pub(crate) struct RepositoryIo {
    root: Dir,
    bytes_read: Cell<usize>,
    entries_seen: Cell<usize>,
    cache: RefCell<HashMap<String, String>>,
}

impl RepositoryIo {
    pub(crate) fn open(root: &Path) -> io::Result<Self> {
        Ok(Self {
            root: Dir::open_ambient_dir(root, ambient_authority())?,
            bytes_read: Cell::new(0),
            entries_seen: Cell::new(0),
            cache: RefCell::new(HashMap::new()),
        })
    }

    pub(crate) fn read_text(&self, relative: &str) -> io::Result<String> {
        if let Some(cached) = self.cache.borrow().get(relative) {
            return Ok(cached.clone());
        }
        let (parent, leaf) = self.open_parent(relative)?;
        let text = self.read_leaf(&parent, &leaf)?;
        if relative.starts_with("specs/") {
            self.cache
                .borrow_mut()
                .insert(relative.to_owned(), text.clone());
        }
        Ok(text)
    }

    pub(crate) fn read_optional_text(&self, relative: &str) -> io::Result<Option<String>> {
        if let Some(cached) = self.cache.borrow().get(relative) {
            return Ok(Some(cached.clone()));
        }
        let (parent, leaf) = match self.open_parent(relative) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let metadata = match parent.symlink_metadata(&leaf) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let text = self.read_leaf_with_metadata(&parent, &leaf, metadata)?;
        if relative.starts_with("specs/") {
            self.cache
                .borrow_mut()
                .insert(relative.to_owned(), text.clone());
        }
        Ok(Some(text))
    }

    pub(crate) fn collect_spec_files(&self) -> Result<Vec<String>, SpecScanError> {
        let specs = self.open_directory("specs").map_err(|error| {
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) {
                SpecScanError::MissingDirectory
            } else {
                SpecScanError::Io(error)
            }
        })?;
        let mut files = Vec::new();
        self.walk_spec_files(&specs, "specs", 0, &mut files)
            .map_err(SpecScanError::Io)?;
        files.sort();
        Ok(files)
    }

    pub(crate) fn collect_source_files(&self) -> io::Result<Vec<String>> {
        let mut files = Vec::new();
        self.walk_source_files(&self.root, "", 0, &mut files)?;
        files.sort();
        Ok(files)
    }

    pub(crate) fn write_atomically(&self, relative: &str, content: &[u8]) -> io::Result<()> {
        Self::check_cancelled()?;
        let (parent, leaf) = self.open_parent(relative)?;
        let _ = ensure_replaceable_target(&parent, &leaf)?;

        // The random suffix prevents attackers from predicting the temporary
        // name; create_new and no-follow make a colliding link unusable. Unix
        // publications start private regardless of the process umask.
        let temporary = format!(".{leaf}.spec-mcp-{}.tmp", Uuid::new_v4());
        let mut options = OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .follow(FollowSymlinks::No);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = parent.open_with(&temporary, &options)?;
        for chunk in content.chunks(IO_CHUNK_BYTES) {
            Self::check_cancelled()?;
            file.write_all(chunk)?;
        }
        file.sync_all()?;
        Self::check_cancelled()?;
        #[cfg(unix)]
        if let Some(metadata) = ensure_replaceable_target(&parent, &leaf)? {
            // Apply the existing target's permissions to the open temporary
            // handle, never through a pathname that could follow a symlink.
            file.set_permissions(metadata.permissions())?;
            file.sync_all()?;
        }
        #[cfg(not(unix))]
        let _ = ensure_replaceable_target(&parent, &leaf)?;
        Self::check_cancelled()?;
        // Do not clean up by name after a failed write: another actor could
        // have replaced that name.
        parent.rename(&temporary, &parent, &leaf)?;
        self.cache.borrow_mut().remove(relative);
        Ok(())
    }

    fn open_directory(&self, relative: &str) -> io::Result<Dir> {
        let components = relative_components(relative)?;
        let mut directory = self.root.try_clone()?;
        for component in components {
            directory = open_dir_component(&directory, component)?;
        }
        Ok(directory)
    }

    fn open_parent(&self, relative: &str) -> io::Result<(Dir, String)> {
        let components = relative_components(relative)?;
        let (leaf, parents) = components
            .split_last()
            .ok_or_else(|| invalid_path("repository-relative path is empty"))?;
        let mut directory = self.root.try_clone()?;
        for component in parents {
            directory = open_dir_component(&directory, component)?;
        }
        Ok((directory, (*leaf).to_owned()))
    }

    fn read_leaf(&self, parent: &Dir, leaf: &str) -> io::Result<String> {
        let metadata = parent.symlink_metadata(leaf)?;
        self.read_leaf_with_metadata(parent, leaf, metadata)
    }

    fn read_leaf_with_metadata(
        &self,
        parent: &Dir,
        leaf: &str,
        metadata: cap_std::fs::Metadata,
    ) -> io::Result<String> {
        require_regular_file(&metadata)?;
        if metadata.len() > MAX_FILE_BYTES as u64 {
            return Err(limit_error("repository file exceeds the 16 MiB limit"));
        }

        let already_read = self.bytes_read.get();
        let remaining = MAX_TOTAL_BYTES.saturating_sub(already_read);
        if metadata.len() > remaining as u64 {
            return Err(limit_error(
                "repository reads exceed the 64 MiB total limit",
            ));
        }
        let allowed = MAX_FILE_BYTES.min(remaining);

        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        let mut file = parent.open_with(leaf, &options)?;
        if !file.metadata()?.is_file() {
            return Err(invalid_path("repository input is not a regular file"));
        }

        let mut bytes = Vec::new();
        let mut buffer = [0; IO_CHUNK_BYTES];
        loop {
            Self::check_cancelled()?;
            let remaining_bytes = allowed.saturating_sub(bytes.len());
            if remaining_bytes == 0 {
                break;
            }
            let read_limit = buffer.len().min(remaining_bytes);
            let count = file.read(&mut buffer[..read_limit])?;
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..count]);
            self.bytes_read
                .set(self.bytes_read.get().saturating_add(count));
        }

        let length = bytes.len();
        if length > MAX_FILE_BYTES {
            return Err(limit_error("repository file exceeds the 16 MiB limit"));
        }
        if length > remaining {
            return Err(limit_error(
                "repository reads exceed the 64 MiB total limit",
            ));
        }
        if length as u64 != metadata.len() || file.metadata()?.len() != metadata.len() {
            return Err(limit_error(
                "repository input changed during its bounded read",
            ));
        }
        String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    fn walk_spec_files(
        &self,
        directory: &Dir,
        prefix: &str,
        depth: usize,
        output: &mut Vec<String>,
    ) -> io::Result<()> {
        self.check_depth(prefix, depth)?;
        for name in self.directory_names(directory, prefix)? {
            Self::check_cancelled()?;
            let relative = join_relative(prefix, &name);
            let metadata = match directory.symlink_metadata(&name) {
                Ok(metadata) => metadata,
                Err(error) if is_atomic_temp(&name) && error.kind() == io::ErrorKind::NotFound => {
                    // A concurrent publication may have renamed this temporary
                    // after enumeration; no filesystem entry remains to inspect.
                    continue;
                }
                Err(error) => return Err(at_path(&relative, error)),
            };
            if metadata.file_type().is_symlink() {
                return Err(path_error(&relative, "symlink entries are not supported"));
            }
            if metadata.is_dir() {
                let child = directory
                    .open_dir_nofollow(&name)
                    .map_err(|error| at_path(&relative, error))?;
                self.walk_spec_files(&child, &relative, depth + 1, output)?;
            } else if metadata.is_file() {
                if is_atomic_temp(&name) {
                    continue;
                }
                if name == "spec.md" {
                    output.push(relative);
                }
            } else if name == "spec.md" || is_atomic_temp(&name) {
                return Err(path_error(
                    &relative,
                    "repository input must be a regular file",
                ));
            }
        }
        Ok(())
    }

    fn walk_source_files(
        &self,
        directory: &Dir,
        prefix: &str,
        depth: usize,
        output: &mut Vec<String>,
    ) -> io::Result<()> {
        self.check_depth(prefix, depth)?;
        for name in self.directory_names(directory, prefix)? {
            Self::check_cancelled()?;
            if matches!(name.as_str(), ".git" | "target") {
                continue;
            }
            let relative = join_relative(prefix, &name);
            let metadata = match directory.symlink_metadata(&name) {
                Ok(metadata) => metadata,
                Err(error) if is_atomic_temp(&name) && error.kind() == io::ErrorKind::NotFound => {
                    // A concurrent publication may have renamed this temporary
                    // after enumeration; no filesystem entry remains to inspect.
                    continue;
                }
                Err(error) => return Err(at_path(&relative, error)),
            };
            if metadata.file_type().is_symlink() {
                return Err(path_error(&relative, "symlink entries are not supported"));
            }
            if metadata.is_dir() {
                let child = directory
                    .open_dir_nofollow(&name)
                    .map_err(|error| at_path(&relative, error))?;
                self.walk_source_files(&child, &relative, depth + 1, output)?;
            } else if metadata.is_file() {
                if is_atomic_temp(&name) {
                    continue;
                }
                if is_source_file(&name) {
                    output.push(relative);
                }
            } else if is_atomic_temp(&name) || is_source_file(&name) {
                return Err(path_error(&relative, "source inputs must be regular files"));
            }
        }
        Ok(())
    }

    fn directory_names(&self, directory: &Dir, prefix: &str) -> io::Result<Vec<String>> {
        let entries = directory
            .entries()
            .map_err(|error| at_path(prefix, error))?;
        let mut names = Vec::new();
        for entry in entries {
            Self::check_cancelled()?;
            let entry = entry.map_err(|error| at_path(prefix, error))?;
            self.count_entry()?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| path_error(prefix, "repository paths must use UTF-8 filenames"))?;
            if relative_components(&name)
                .map(|components| components.len() != 1)
                .unwrap_or(true)
            {
                return Err(path_error(
                    prefix,
                    "repository contains an unsafe path entry",
                ));
            }
            names.push(name);
        }
        names.sort();
        Ok(names)
    }

    fn count_entry(&self) -> io::Result<()> {
        let count = self.entries_seen.get().saturating_add(1);
        self.entries_seen.set(count);
        if count > MAX_ENTRIES {
            Err(limit_error("repository traversal exceeds 100,000 entries"))
        } else {
            Ok(())
        }
    }

    fn check_depth(&self, path: &str, depth: usize) -> io::Result<()> {
        if depth > MAX_DIRECTORY_DEPTH {
            Err(path_error(
                path,
                "repository traversal exceeds 128 directory levels",
            ))
        } else {
            Self::check_cancelled()
        }
    }

    fn check_cancelled() -> io::Result<()> {
        if cmd_mcp::cli_cancelled() {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "CLI command cancelled during repository IO",
            ))
        } else {
            Ok(())
        }
    }
}

fn relative_components(relative: &str) -> io::Result<Vec<&str>> {
    if relative.is_empty()
        || relative.starts_with('/')
        || relative.ends_with('/')
        || relative.contains(['\\', '\0'])
    {
        return Err(invalid_path(
            "repository path must be relative and normalized",
        ));
    }
    let raw = relative.split('/').collect::<Vec<_>>();
    let mut components = Vec::with_capacity(raw.len());
    for (raw_component, component) in raw.iter().zip(Path::new(relative).components()) {
        match component {
            Component::Normal(value) if !raw_component.is_empty() => {
                components.push(*raw_component);
                if value.to_str() != Some(*raw_component) {
                    return Err(invalid_path("repository path is not valid UTF-8"));
                }
            }
            _ => return Err(invalid_path("repository path contains an unsafe component")),
        }
    }
    if components.len() != raw.len() {
        return Err(invalid_path("repository path is not normalized"));
    }
    Ok(components)
}

fn require_regular_file(metadata: &cap_std::fs::Metadata) -> io::Result<()> {
    if metadata.file_type().is_symlink() {
        Err(invalid_path("symlink inputs are not supported"))
    } else if !metadata.is_file() {
        Err(invalid_path("repository input must be a regular file"))
    } else {
        Ok(())
    }
}

fn open_dir_component(directory: &Dir, component: &str) -> io::Result<Dir> {
    let metadata = directory.symlink_metadata(component)?;
    if metadata.file_type().is_symlink() {
        return Err(invalid_path(
            "symlink directory components are not supported",
        ));
    }
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "repository parent component is not a directory",
        ));
    }
    directory.open_dir_nofollow(component)
}

fn ensure_replaceable_target(
    directory: &Dir,
    leaf: &str,
) -> io::Result<Option<cap_std::fs::Metadata>> {
    match directory.symlink_metadata(leaf) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(invalid_path("generated target must not be a symlink"))
        }
        Ok(metadata) if !metadata.is_file() => {
            Err(invalid_path("generated target must be a regular file"))
        }
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_source_file(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| matches!(extension.to_str(), Some("rs" | "kt" | "kts")))
}

fn is_atomic_temp(name: &str) -> bool {
    let Some(suffix) = name.strip_suffix(".tmp") else {
        return false;
    };
    let Some((prefix, nonce)) = suffix.rsplit_once(".spec-mcp-") else {
        return false;
    };
    prefix.starts_with('.') && Uuid::parse_str(nonce).is_ok()
}

fn join_relative(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    }
}

fn at_path(path: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{path}: {error}"))
}

fn path_error(path: &str, message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{path}: {message}"))
}

fn invalid_path(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn limit_error(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(super) fn slug(value: &str) -> String {
    let mut output = String::new();
    let mut separator = false;
    for character in value.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            if separator && !output.is_empty() {
                output.push('-');
            }
            output.push(character);
            separator = false;
        } else {
            separator = true;
        }
    }
    output
}
