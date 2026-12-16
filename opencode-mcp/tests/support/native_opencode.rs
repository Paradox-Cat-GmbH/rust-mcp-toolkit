//! Isolated fake `opencode` executable for black-box MCP process tests.

#[path = "../../../cmd-mcp/tests/support/linked_worktree.rs"]
mod linked_worktree;

use linked_worktree::LinkedWorktree;
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;
use tokio::process::Command as TokioCommand;

const FAKE_OPENCODE: &str = r#"#!/bin/sh
ACTUAL_CWD=$(pwd -P)
{
  printf 'CALL\000%s\000%s\000%s\000%s\000%d\000' "$ACTUAL_CWD" "$PWD" "${NATIVE_MARKER-}" "${OPENCODE_PASSWORD-}" "$#"
  printf '%s\000' "$@"
} >> "$FAKE_OPENCODE_LOG"
if [ "$1" = "session" ] && [ "$2" = "export" ] && [ "${FAKE_EXPORT_FILE+x}" = x ]; then
  cat "$FAKE_EXPORT_FILE"
else
  printf '%s\n' "${FAKE_STDOUT-fake native stdout}"
fi
if [ "${FAKE_STDERR+x}" = x ]; then
  printf '%s\n' "$FAKE_STDERR" >&2
fi
if [ "$1" = "session" ] && [ "$2" = "export" ]; then
  if [ "${FAKE_EXPORT_STDERR_FILE+x}" = x ]; then
    cat "$FAKE_EXPORT_STDERR_FILE" >&2
  fi
  if [ "${FAKE_EXPORT_EXIT+x}" = x ]; then
    exit "$FAKE_EXPORT_EXIT"
  fi
fi
if [ "${FAKE_DELAY+x}" = x ]; then
  exec sleep "$FAKE_DELAY"
fi
exit "${FAKE_EXIT-0}"
"#;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NativeCall {
    pub(crate) cwd: String,
    pub(crate) pwd: String,
    pub(crate) marker: String,
    pub(crate) password: String,
    pub(crate) args: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FixtureEntry {
    Directory,
    File(Vec<u8>),
    Symlink(PathBuf),
}

pub(crate) struct Harness {
    temp: TempDir,
    working_directory: PathBuf,
    nested_directory: PathBuf,
    native_directory: PathBuf,
    empty_path: PathBuf,
    private_home: PathBuf,
    native_log: PathBuf,
    has_native: bool,
}

impl Harness {
    pub(crate) fn new(with_native: bool) -> Self {
        let temp_root = Path::new("/tmp/opencode");
        fs::create_dir_all(temp_root).unwrap();
        let temp = tempfile::tempdir_in(temp_root).unwrap();
        let root = temp.path();
        let working_directory = root.join("working-directory");
        let nested_directory = working_directory.join("nested");
        let native_directory = root.join("bin");
        let empty_path = root.join("empty-path");
        let private_home = root.join("private-home");
        for directory in [
            &working_directory,
            &nested_directory,
            &native_directory,
            &empty_path,
            &private_home,
        ] {
            fs::create_dir(directory).unwrap();
        }

        if with_native {
            let executable = native_directory.join("opencode");
            fs::write(&executable, FAKE_OPENCODE).unwrap();
            let mut permissions = fs::metadata(&executable).unwrap().permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&executable, permissions).unwrap();
        }
        let native_log = root.join("native-calls.log");

        Self {
            temp,
            working_directory,
            nested_directory,
            native_directory,
            empty_path,
            private_home,
            native_log,
            has_native: with_native,
        }
    }

    pub(crate) fn working_directory(&self) -> &Path {
        &self.working_directory
    }

    pub(crate) fn nested_directory(&self) -> &Path {
        &self.nested_directory
    }

    pub(crate) fn missing_directory(&self) -> PathBuf {
        self.temp.path().join("does-not-exist")
    }

    pub(crate) fn snapshot_fixture(&self) -> Vec<(PathBuf, FixtureEntry)> {
        snapshot_tree(self.temp.path())
    }

    pub(crate) fn write_native_export(&self, contents: &str) -> PathBuf {
        let path = self.temp.path().join("native-export.txt");
        fs::write(&path, contents).expect("write synthetic native export");
        path
    }

    pub(crate) fn write_large_native_export(&self, size: usize) -> PathBuf {
        let path = self.temp.path().join("large-native-export.txt");
        let mut file = fs::File::create(&path).expect("create oversized synthetic export");
        assert_eq!(size % 4, 0, "synthetic Unicode export size must be aligned");
        let chunk = "🙂".repeat(16 * 1024).into_bytes();
        let mut remaining = size;
        while remaining > 0 {
            let bytes = remaining.min(chunk.len());
            file.write_all(&chunk[..bytes])
                .expect("write oversized synthetic export");
            remaining -= bytes;
        }
        path
    }

    pub(crate) fn prepare_worktree_directory(&self) -> PathBuf {
        let main_checkout = self.temp.path().join("repo");
        let linked_checkout = self
            .temp
            .path()
            .join(".worktrees")
            .join("repo")
            .join("branchslug");
        let worktree = LinkedWorktree::create_at(&main_checkout, &linked_checkout);
        assert!(worktree.main_checkout().join(".git").is_dir());
        assert!(worktree.linked_checkout().join(".git").is_file());
        worktree.linked_checkout().to_path_buf()
    }

    pub(crate) fn mcp_command(&self, timeout_seconds: Option<u64>) -> TokioCommand {
        let mut command = TokioCommand::new(env!("CARGO_BIN_EXE_opencode-mcp"));
        command
            .env_clear()
            .current_dir(&self.working_directory)
            .env("PATH", self.controlled_path())
            .env("HOME", &self.private_home)
            .env("TMPDIR", self.temp.path())
            .env("XDG_CONFIG_HOME", &self.private_home)
            .env("XDG_DATA_HOME", &self.private_home)
            .env("XDG_CACHE_HOME", &self.private_home)
            .env("XDG_STATE_HOME", &self.private_home)
            .env("FAKE_OPENCODE_LOG", &self.native_log)
            .env("NATIVE_MARKER", "inherited-from-mcp")
            .env("OPENCODE_PASSWORD", "native-environment-secret")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        if let Some(timeout) = timeout_seconds {
            let timeout = timeout.to_string();
            command.args(["--timeout-seconds", timeout.as_str()]);
        }
        command
    }

    pub(crate) fn run_mcp_cli(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_opencode-mcp"));
        command
            .env_clear()
            .current_dir(&self.working_directory)
            .env("PATH", self.controlled_path())
            .env("HOME", &self.private_home)
            .env("TMPDIR", self.temp.path())
            .env("XDG_CONFIG_HOME", &self.private_home)
            .env("XDG_DATA_HOME", &self.private_home)
            .env("XDG_CACHE_HOME", &self.private_home)
            .env("XDG_STATE_HOME", &self.private_home)
            .stdin(Stdio::null())
            .args(args)
            .output()
            .unwrap()
    }

    pub(crate) fn native_calls(&self) -> Vec<NativeCall> {
        let Ok(bytes) = fs::read(&self.native_log) else {
            return Vec::new();
        };
        let fields = bytes
            .split(|byte| *byte == 0)
            .map(<[u8]>::to_vec)
            .collect::<Vec<_>>();
        let mut index = 0;
        let mut calls = Vec::new();
        while index < fields.len() {
            if fields[index].is_empty() {
                break;
            }
            assert_eq!(fields[index], b"CALL");
            index += 1;
            let cwd = field_string(&fields[index]);
            let pwd = field_string(&fields[index + 1]);
            let marker = field_string(&fields[index + 2]);
            let password = field_string(&fields[index + 3]);
            let count = field_string(&fields[index + 4]).parse::<usize>().unwrap();
            index += 5;
            let args = fields[index..index + count]
                .iter()
                .map(|field| field_string(field))
                .collect();
            index += count;
            calls.push(NativeCall {
                cwd,
                pwd,
                marker,
                password,
                args,
            });
        }
        calls
    }

    pub(crate) fn private_home_is_empty(&self) -> bool {
        fs::read_dir(&self.private_home).unwrap().next().is_none()
    }

    fn controlled_path(&self) -> std::ffi::OsString {
        if self.has_native {
            std::env::join_paths([
                &self.native_directory,
                Path::new("/usr/bin"),
                Path::new("/bin"),
            ])
            .unwrap()
        } else {
            self.empty_path.as_os_str().to_owned()
        }
    }
}

fn snapshot_tree(root: &Path) -> Vec<(PathBuf, FixtureEntry)> {
    fn visit(
        directory: &Path,
        relative_directory: &Path,
        entries: &mut Vec<(PathBuf, FixtureEntry)>,
    ) {
        let mut children = fs::read_dir(directory)
            .unwrap_or_else(|error| panic!("read {}: {error}", directory.display()))
            .collect::<Result<Vec<_>, _>>()
            .unwrap_or_else(|error| panic!("read an entry under {}: {error}", directory.display()));
        children.sort_by_key(|entry| entry.file_name());

        for entry in children {
            let path = entry.path();
            let relative_path = relative_directory.join(entry.file_name());
            let file_type = entry
                .file_type()
                .unwrap_or_else(|error| panic!("inspect {}: {error}", path.display()));
            if file_type.is_dir() {
                entries.push((relative_path.clone(), FixtureEntry::Directory));
                visit(&path, &relative_path, entries);
            } else if file_type.is_file() {
                let contents = fs::read(&path)
                    .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
                entries.push((relative_path, FixtureEntry::File(contents)));
            } else if file_type.is_symlink() {
                let target = fs::read_link(&path)
                    .unwrap_or_else(|error| panic!("read link {}: {error}", path.display()));
                entries.push((relative_path, FixtureEntry::Symlink(target)));
            } else {
                panic!("unexpected special entry in fixture: {}", path.display());
            }
        }
    }

    let mut entries = Vec::new();
    visit(root, Path::new(""), &mut entries);
    entries.sort_by(|(left, _), (right, _)| left.cmp(right));
    entries
}

fn field_string(field: &[u8]) -> String {
    String::from_utf8(field.to_vec()).unwrap()
}
