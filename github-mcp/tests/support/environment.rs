use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tempfile::TempDir;
use tokio::process::Command;

const USER_DIRECTORIES: [&str; 6] = [
    "home",
    "xdg-config",
    "xdg-cache",
    "xdg-data",
    "xdg-state",
    "gh-config",
];

pub(crate) struct IsolatedEnvironment {
    root: TempDir,
}

impl IsolatedEnvironment {
    pub(crate) fn new() -> io::Result<Self> {
        let root = TempDir::new()?;
        for directory in USER_DIRECTORIES {
            std::fs::create_dir(root.path().join(directory))?;
        }
        Ok(Self { root })
    }

    pub(crate) fn path(&self) -> &Path {
        self.root.path()
    }

    pub(crate) fn configure_command<'a>(
        &self,
        command: &'a mut Command,
        path: &Path,
    ) -> &'a mut Command {
        command
            .env_clear()
            .current_dir(self.path())
            .env("PATH", path)
            .env("HOME", self.path().join("home"))
            .env("XDG_CONFIG_HOME", self.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", self.path().join("xdg-cache"))
            .env("XDG_DATA_HOME", self.path().join("xdg-data"))
            .env("XDG_STATE_HOME", self.path().join("xdg-state"))
            .env("GH_CONFIG_DIR", self.path().join("gh-config"))
            .env("TMPDIR", self.path())
    }
}

pub(crate) fn write_executable(path: &Path, contents: &str) -> io::Result<()> {
    std::fs::write(path, contents)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}
