//! Process, PATH, executable script, and companion-recording test helpers.

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Output,
};

/// Prepend the Cargo-built companion executable's directory onto `PATH`.
pub fn path_with_companion(executable: &str, inherited_path: Option<OsString>) -> OsString {
    let executable = Path::new(executable);
    assert!(
        executable.is_absolute(),
        "Cargo-provided companion CLI path must be absolute: {executable:?}"
    );
    assert!(
        executable.is_file(),
        "Cargo-built companion CLI is not a regular file at {executable:?}"
    );
    let directory = executable
        .parent()
        .filter(|directory| directory.is_dir())
        .unwrap_or_else(|| {
            panic!("Cargo-built companion CLI has no existing parent directory: {executable:?}")
        });
    prepend_path(directory, inherited_path)
}

/// Prepend `directory` to `inherited_path` (or empty PATH if `None`).
pub fn prepend_path(directory: &Path, inherited_path: Option<OsString>) -> OsString {
    let mut paths = vec![directory.to_path_buf()];
    if let Some(inherited) = inherited_path {
        paths.extend(env::split_paths(&inherited));
    }
    env::join_paths(paths).unwrap_or_else(|error| {
        panic!(
            "could not construct PATH with {}: {error}",
            directory.display()
        )
    })
}

/// Write an executable script at `path` (mode `0o755` on Unix).
pub fn write_executable_script(path: &Path, content: impl AsRef<[u8]>) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create script parent dir");
    }
    fs::write(path, content).expect("write executable script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .expect("set executable permissions");
    }
}

/// Copy a production executable to `dst` with a distinct inode so `/proc/self/exe`
/// never aliases the Cargo build directory beside companion binaries.
pub fn install_executable_copy(src: &Path, dst: &Path) {
    fs::copy(src, dst).expect("copy executable");
    fs::set_permissions(dst, fs::metadata(src).unwrap().permissions())
        .expect("preserve executable permissions");
}

/// Combine lossy UTF-8 stdout and stderr from a process `Output`.
pub fn output_text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Snapshot entry recording filesystem entry kind, bytes/link target, and permissions.
#[derive(Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub kind: &'static str,
    pub bytes: Vec<u8>,
    pub permissions: fs::Permissions,
}

/// Recursively snapshot a directory tree without following symlinks.
pub fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, TreeEntry> {
    fn walk(root: &Path, path: &Path, entries: &mut BTreeMap<PathBuf, TreeEntry>) {
        let metadata = fs::symlink_metadata(path).unwrap();
        let (kind, bytes) = if metadata.file_type().is_symlink() {
            (
                "symlink",
                fs::read_link(path)
                    .unwrap()
                    .as_os_str()
                    .as_encoded_bytes()
                    .to_vec(),
            )
        } else if metadata.is_file() {
            ("file", fs::read(path).unwrap())
        } else if metadata.is_dir() {
            ("directory", Vec::new())
        } else {
            ("special", Vec::new())
        };
        entries.insert(
            path.strip_prefix(root).unwrap().to_owned(),
            TreeEntry {
                kind,
                bytes,
                permissions: metadata.permissions(),
            },
        );
        if metadata.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                walk(root, &entry.unwrap().path(), entries);
            }
        }
    }
    let mut entries = BTreeMap::new();
    walk(root, root, &mut entries);
    entries
}

/// A PATH-installed recording wrapper that logs each companion invocation's argv.
#[cfg(unix)]
pub struct RecordingCompanion {
    pub path: OsString,
    pub log: PathBuf,
}

#[cfg(unix)]
impl RecordingCompanion {
    pub fn install(root: &Path, name: &str, log_env: &str, real_env: &str) -> Self {
        let bin = root.join("recording-bin");
        let companion = bin.join(name);
        write_executable_script(
            &companion,
            format!(
                "#!/bin/sh\nprintf '\\n--- invocation ---\\n' >> \"${log_env}\"\nprintf '%s\\n' \"$@\" >> \"${log_env}\"\nexec \"${real_env}\" \"$@\"\n"
            ),
        );
        Self {
            path: prepend_path(&bin, env::var_os("PATH")),
            log: root.join(format!("{name}-argv.log")),
        }
    }

    pub fn invocations(&self) -> Vec<Vec<String>> {
        fs::read_to_string(&self.log)
            .unwrap()
            .split("\n--- invocation ---\n")
            .filter(|entry| !entry.is_empty())
            .map(|entry| entry.lines().map(str::to_owned).collect())
            .collect()
    }
}
