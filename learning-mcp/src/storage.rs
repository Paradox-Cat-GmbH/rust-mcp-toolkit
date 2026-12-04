use crate::model::{Dataset, Issue, LocatedRecord, Record};
#[cfg(unix)]
use cap_fs_ext::OpenOptionsExt;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::{Component, Path},
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_ENTRIES: usize = 8192;
pub(crate) const MAX_FILE: u64 = 1024 * 1024;
pub(crate) const MAX_TOTAL: usize = 32 * 1024 * 1024;

enum ScanEntryOutcome {
    Continue,
    StopDirectory,
}

static TEMP_ID: AtomicU64 = AtomicU64::new(0);
pub struct Repository {
    root: Dir,
    canonical_path: String,
}

fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|v| matches!(v, Component::Normal(_)))
        && !path.contains('\\')
}
fn read_file(dir: &Dir, path: &str) -> Result<Vec<u8>, String> {
    read_file_with_metadata(dir, path).map(|(bytes, _)| bytes)
}

// Capture metadata from the opened file so atomic replacement preserves the mode of what it read.
fn read_file_with_metadata(
    dir: &Dir,
    path: &str,
) -> Result<(Vec<u8>, cap_std::fs::Metadata), String> {
    if !safe_path(path) {
        return Err("unsafe relative path".into());
    }
    let meta = dir.symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err("expected a regular file, not a symlink".into());
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let file = dir.open_with(path, &options).map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("expected a regular file, not a symlink".into());
    }
    let mut data = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > MAX_FILE {
        return Err("record exceeds the 1 MiB file limit".into());
    }
    Ok((data, metadata))
}

fn remove_owned(dir: &Dir, path: &str, file: &cap_std::fs::File) -> std::io::Result<()> {
    let metadata = dir.symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(std::io::Error::other(
            "Owned repair state was replaced; left untouched",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let named = dir.open_with(path, &options)?;
    let own = same_file::Handle::from_file(file.try_clone()?.into_std())?;
    let named = same_file::Handle::from_file(named.into_std())?;
    if own != named {
        return Err(std::io::Error::other(
            "Owned repair state was replaced; left untouched",
        ));
    }
    dir.remove_file(path)
}
fn parse(path: &str, bytes: &[u8]) -> Result<Record, Issue> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        Issue::new(
            path,
            "format.utf8",
            "record is not UTF-8",
            "Save the record as UTF-8 Markdown.",
        )
    })?;
    let mut lines = text.lines();
    if lines.next() != Some("---") {
        return Err(Issue::new(
            path,
            "format.frontmatter",
            "record must begin with YAML frontmatter",
            "Use the versioned template with opening and closing --- lines.",
        ));
    }
    let mut yaml = String::new();
    let mut closed = false;
    for line in lines {
        if line == "---" {
            closed = true;
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    if !closed {
        return Err(Issue::new(
            path,
            "format.frontmatter",
            "frontmatter has no closing ---",
            "Close the frontmatter before the Markdown body.",
        ));
    }
    serde_yaml_ng::from_str(&yaml).map_err(|error| {
        let mut issue = Issue::new(
            path,
            "format.schema",
            error.to_string(),
            "Correct the YAML using authoring guidance; unknown fields are rejected.",
        );
        issue.line = error.location().map(|location| location.line() + 1);
        issue
    })
}
impl Repository {
    pub fn open(root: &Path) -> Result<Self, String> {
        let canonical = root
            .canonicalize()
            .map_err(|e| format!("invalid repository root: {e}"))?;
        let canonical_path = canonical.to_str().ok_or("canonical repository path must be UTF-8; move the checkout to a UTF-8 path and restart")?.to_owned();
        if !canonical.join(".git").exists() {
            return Err(
                "root must be an existing Git checkout (.git directory or worktree file)".into(),
            );
        }
        let root =
            Dir::open_ambient_dir(&canonical, ambient_authority()).map_err(|e| e.to_string())?;
        Ok(Self {
            root,
            canonical_path,
        })
    }
    pub(crate) fn canonical_path(&self) -> &str {
        &self.canonical_path
    }
    pub fn inheritance(&self) -> std::io::Result<(std::fs::File, String)> {
        Ok((
            self.root.try_clone()?.into_std_file(),
            self.canonical_path.clone(),
        ))
    }
    pub(crate) fn from_inherited(
        file: std::fs::File,
        canonical_path: String,
    ) -> std::io::Result<Self> {
        if !file.metadata()?.is_dir() {
            return Err(std::io::Error::other(
                "Inherited repository must be a directory",
            ));
        }
        Ok(Self {
            root: Dir::from_std_file(file),
            canonical_path,
        })
    }
    fn subjects(&self) -> Result<Option<Dir>, String> {
        match self.root.symlink_metadata("subjects") {
            Ok(meta) => {
                if !meta.is_dir() || meta.file_type().is_symlink() {
                    return Err("subjects must be a real directory, never a symlink".into());
                }
                self.root
                    .open_dir_nofollow("subjects")
                    .map(Some)
                    .map_err(|e| e.to_string())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    pub(crate) fn scan(&self) -> Dataset {
        let mut data = Dataset::default();
        let dir = match self.subjects() {
            Ok(Some(dir)) => dir,
            Ok(None) => return data,
            Err(e) => {
                data.issue("subjects", "path.unsafe", e, "Remove symlinks or unsafe filesystem entries; do not change permissions to bypass this check.");
                return data;
            }
        };
        let mut count = 0;
        let mut total = 0;
        Self::walk(&dir, "", 0, &mut count, &mut total, &mut data);
        data
    }
    fn walk(
        dir: &Dir,
        prefix: &str,
        depth: usize,
        count: &mut usize,
        total: &mut usize,
        data: &mut Dataset,
    ) {
        if depth > 16 {
            data.issue(
                "subjects",
                "limit.depth",
                "learning directory exceeds 16 levels",
                "Reduce nesting.",
            );
            return;
        }
        let Some(names) = Self::entry_names(dir, count, data) else {
            return;
        };
        for name in names {
            match Self::process_entry(dir, prefix, &name, depth, count, total, data) {
                ScanEntryOutcome::Continue => {}
                ScanEntryOutcome::StopDirectory => return,
            }
        }
    }

    fn entry_names(dir: &Dir, count: &mut usize, data: &mut Dataset) -> Option<Vec<String>> {
        let entries = match dir.entries() {
            Ok(entries) => entries,
            Err(error) => {
                data.issue(
                    "subjects",
                    "io.read",
                    error.to_string(),
                    "Make the learning directory readable.",
                );
                return None;
            }
        };
        let mut names = Vec::new();
        for entry in entries {
            *count += 1;
            if *count > MAX_ENTRIES {
                data.issue(
                    "subjects",
                    "limit.entries",
                    "learning directory exceeds 8192 entries",
                    "Reduce the directory size.",
                );
                return None;
            }
            match entry {
                Ok(entry) => match entry.file_name().into_string() {
                    Ok(name) => names.push(name),
                    Err(_) => data.issue(
                        "subjects",
                        "path.encoding",
                        "non-UTF-8 path",
                        "Use UTF-8 filenames.",
                    ),
                },
                Err(error) => data.issue(
                    "subjects",
                    "io.read",
                    error.to_string(),
                    "Make entries readable.",
                ),
            }
        }
        names.sort();
        Some(names)
    }

    fn process_entry(
        dir: &Dir,
        prefix: &str,
        name: &str,
        depth: usize,
        count: &mut usize,
        total: &mut usize,
        data: &mut Dataset,
    ) -> ScanEntryOutcome {
        let relative = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let path = format!("subjects/{relative}");
        if !Self::valid_entry_name(&relative, name, &path, data) {
            return ScanEntryOutcome::Continue;
        }
        let meta = match dir.symlink_metadata(name) {
            Ok(meta) => meta,
            Err(error) => {
                data.issue(
                    &path,
                    "io.read",
                    error.to_string(),
                    "Resolve the filesystem error.",
                );
                return ScanEntryOutcome::Continue;
            }
        };
        if meta.file_type().is_symlink() {
            data.issue(
                &path,
                "path.symlink",
                "symlinks are not supported in learning content",
                "Replace the symlink with a regular in-repository record.",
            );
            return ScanEntryOutcome::Continue;
        }
        let generated_target =
            relative == "README.md" || (relative.split('/').count() == 2 && name == "progress.md");
        if generated_target && !meta.is_file() {
            data.issue(&path, "generated.type", "reserved generated target is not a regular file", "Move the conflicting directory or special entry out of the generated target path before repair.");
            return ScanEntryOutcome::Continue;
        }
        if meta.is_dir() {
            match dir.open_dir_nofollow(name) {
                Ok(child) => Self::walk(&child, &relative, depth + 1, count, total, data),
                Err(error) => data.issue(
                    &path,
                    "io.read",
                    error.to_string(),
                    "Make the directory readable.",
                ),
            }
            return ScanEntryOutcome::Continue;
        }
        if !meta.is_file() {
            data.issue(
                &path,
                "path.type",
                "only regular files and directories are supported",
                "Remove special files from learning content.",
            );
            return ScanEntryOutcome::Continue;
        }
        if name.ends_with(".md") {
            Self::process_markdown(dir, name, &path, generated_target, total, data)
        } else {
            ScanEntryOutcome::Continue
        }
    }

    fn valid_entry_name(relative: &str, name: &str, path: &str, data: &mut Dataset) -> bool {
        if !safe_path(relative) || matches!(name, ".git" | ".opencode") {
            data.issue(
                path,
                "path.unsafe",
                "reserved or unsafe path",
                "Keep learning content separate from configuration and Git metadata.",
            );
            return false;
        }
        if name != "README.md"
            && !name.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte)
            })
        {
            data.issue(
                path,
                "path.format",
                "use lowercase ASCII filenames with digits, dots, underscores or hyphens",
                "Rename the file and repair references; IDs remain stable.",
            );
            return false;
        }
        true
    }

    fn process_markdown(
        dir: &Dir,
        name: &str,
        path: &str,
        generated_target: bool,
        total: &mut usize,
        data: &mut Dataset,
    ) -> ScanEntryOutcome {
        let bytes = match read_file(dir, name) {
            Ok(bytes) => bytes,
            Err(error) => {
                data.issue(
                    path,
                    "io.read",
                    error,
                    "Use readable regular Markdown files under 1 MiB.",
                );
                return ScanEntryOutcome::Continue;
            }
        };
        *total += bytes.len();
        if *total > MAX_TOTAL {
            data.issue(
                "subjects",
                "limit.bytes",
                "learning Markdown exceeds 32 MiB",
                "Reduce or archive the active learning dataset.",
            );
            return ScanEntryOutcome::StopDirectory;
        }
        if generated_target {
            data.targets.insert(path.to_owned(), Some(bytes));
        } else {
            match parse(path, &bytes) {
                Ok(record) => data.records.push(LocatedRecord {
                    path: path.to_owned(),
                    record,
                }),
                Err(error) => data.issues.push(error),
            }
            data.sources.insert(path.to_owned(), bytes);
        }
        ScanEntryOutcome::Continue
    }
    pub(crate) fn repair(
        &self,
        snapshot: &Dataset,
        changes: &BTreeMap<String, Vec<u8>>,
    ) -> Result<Vec<String>, (Vec<String>, String)> {
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        if cmd_mcp::cli_cancelled() {
            return Err((
                Vec::new(),
                "CLI command cancelled before generated repair".into(),
            ));
        }
        let current = self.scan();
        if !current.issues.is_empty()
            || current.sources != snapshot.sources
            || current.targets != snapshot.targets
        {
            return Err((
                Vec::new(),
                "learning files changed during validation; retry after reviewing concurrent edits"
                    .into(),
            ));
        }
        let subjects = match self.subjects() {
            Ok(Some(dir)) => dir,
            Ok(None) => {
                self.root
                    .create_dir("subjects")
                    .map_err(|e| (Vec::new(), e.to_string()))?;
                self.subjects()
                    .map_err(|e| (Vec::new(), e))?
                    .ok_or_else(|| (Vec::new(), "subjects disappeared".into()))?
            }
            Err(e) => return Err((Vec::new(), e)),
        };
        let mut options = OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .follow(FollowSymlinks::No);
        // Unix locks and temporary publications start private regardless of umask.
        #[cfg(unix)]
        options.mode(0o600);
        let lock = subjects
            .open_with(".learning-mcp.lock", &options)
            .map_err(|e| {
                (
                    Vec::new(),
                    format!("cannot acquire repair lock: {e}; another repair may be active"),
                )
            })?;
        let result = self.write_changes(&subjects, snapshot, changes, &options);
        let cleanup = remove_owned(&subjects, ".learning-mcp.lock", &lock);
        drop(lock);
        match (result, cleanup) {
            (Err((paths, cause)), Err(error)) => Err((
                paths,
                format!("{cause}; repair lock cleanup failed: {error}"),
            )),
            (Ok(paths), Err(error)) => Err((
                paths,
                format!("generated files updated but repair lock cleanup failed: {error}"),
            )),
            (result, _) => result,
        }
    }
    fn write_changes(
        &self,
        subjects: &Dir,
        snapshot: &Dataset,
        changes: &BTreeMap<String, Vec<u8>>,
        options: &OpenOptions,
    ) -> Result<Vec<String>, (Vec<String>, String)> {
        let mut written = Vec::new();
        for (path, bytes) in changes {
            if cmd_mcp::cli_cancelled() {
                return Err((
                    written,
                    "CLI command cancelled during generated repair".into(),
                ));
            }
            let relative = path
                .strip_prefix("subjects/")
                .filter(|p| safe_path(p))
                .ok_or_else(|| (written.clone(), "unsafe generated target".into()))?;
            let (parent, filename) = relative.rsplit_once('/').unwrap_or((".", relative));
            let mut dir = subjects
                .try_clone()
                .map_err(|e| (written.clone(), e.to_string()))?;
            if parent != "." {
                for component in parent.split('/') {
                    dir = dir
                        .open_dir_nofollow(component)
                        .map_err(|e| (written.clone(), e.to_string()))?;
                }
            }
            let target = match dir.symlink_metadata(filename) {
                Ok(_) => Some(
                    read_file_with_metadata(&dir, filename).map_err(|e| (written.clone(), e))?,
                ),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err((written, e.to_string())),
            };
            let actual = target.as_ref().map(|(bytes, _)| bytes.as_slice());
            let expected = snapshot
                .targets
                .get(path)
                .and_then(|bytes| bytes.as_deref());
            if actual != expected {
                return Err((
                    written,
                    format!("target {path} changed; refusing overwrite"),
                ));
            }
            // Same-directory create-new and rename avoid following a target symlink or exposing partial contents.
            let temp = format!(
                ".learning-mcp-{}-{}.tmp",
                std::process::id(),
                TEMP_ID.fetch_add(1, Ordering::Relaxed)
            );
            let mut file = dir
                .open_with(&temp, options)
                .map_err(|e| (written.clone(), e.to_string()))?;
            let result = (|| -> Result<(), String> {
                for chunk in bytes.chunks(64 * 1024) {
                    if cmd_mcp::cli_cancelled() {
                        return Err("CLI command cancelled during generated write".into());
                    }
                    file.write_all(chunk).map_err(|e| e.to_string())?;
                }
                file.sync_all().map_err(|e| e.to_string())?;
                #[cfg(unix)]
                if let Some((_, metadata)) = &target {
                    // Copy permissions to the open temporary handle, never through a pathname.
                    file.set_permissions(metadata.permissions())
                        .map_err(|e| e.to_string())?;
                    file.sync_all().map_err(|e| e.to_string())?;
                }
                if cmd_mcp::cli_cancelled() {
                    return Err("CLI command cancelled before generated publication".into());
                }
                dir.rename(&temp, &dir, filename).map_err(|e| e.to_string())
            })();
            if result.is_err() {
                let _ = remove_owned(&dir, &temp, &file);
            }
            result.map_err(|error| (written.clone(), error))?;
            written.push(path.clone());
        }
        Ok(written)
    }
}
