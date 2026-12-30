//! Isolated Git repository and linked-worktree fixtures for black-box E2E tests.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};

const FIXTURE_DIRECTORY: &str = ".rust-mcp-git-fixture";
const FIXTURE_DATE: &str = "2000-01-01T00:00:00+00:00";

/// Build a synchronous isolated `git` command anchored in `directory`.
/// Creates the `.rust-mcp-git-fixture` support files lazily on first use.
pub fn git_command(directory: &Path) -> Command {
    let repository = directory.canonicalize().unwrap_or_else(|error| {
        panic!(
            "failed to canonicalize Git fixture directory {}: {error}",
            directory.display()
        )
    });
    let fixture = repository.join(FIXTURE_DIRECTORY);
    let home = fixture.join("home");
    let global_config = fixture.join("global-config");
    let templates = fixture.join("templates");
    let hooks = fixture.join("hooks");
    let excludes = fixture.join("global-excludes");

    if !excludes.exists() {
        for path in [home.join(".config"), templates.clone(), hooks.clone()] {
            fs::create_dir_all(&path).unwrap_or_else(|error| {
                panic!(
                    "failed to create Git fixture directory {}: {error}",
                    path.display()
                )
            });
        }
        fs::write(&global_config, "").expect("create isolated Git config");
        fs::write(&excludes, format!("{FIXTURE_DIRECTORY}/\n"))
            .expect("create Git fixture excludes");
    }

    let mut command = Command::new("git");
    clear_git_env_std(&mut command);
    command
        .current_dir(directory)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", global_config)
        .env("GIT_TEMPLATE_DIR", templates)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_AUTHOR_NAME", "rust-mcp-tools test fixture")
        .env("GIT_AUTHOR_EMAIL", "rust-mcp-tools-fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", FIXTURE_DATE)
        .env("GIT_COMMITTER_NAME", "rust-mcp-tools test fixture")
        .env(
            "GIT_COMMITTER_EMAIL",
            "rust-mcp-tools-fixture@example.invalid",
        )
        .env("GIT_COMMITTER_DATE", FIXTURE_DATE)
        .arg("-c")
        .arg("init.defaultBranch=main")
        .arg("-c")
        .arg("commit.gpgsign=false")
        .arg("-c")
        .arg("tag.gpgsign=false");
    set_path_config(&mut command, "core.hooksPath", &hooks);
    set_path_config(&mut command, "core.excludesFile", &excludes);
    command
}

fn clear_git_env_std(command: &mut Command) {
    for (name, _) in std::env::vars_os().filter(|(name, _)| {
        name.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
    }) {
        command.env_remove(name);
    }
}

fn set_path_config(command: &mut Command, key: &str, path: &Path) {
    let mut setting = OsString::from(key);
    setting.push("=");
    setting.push(path.as_os_str());
    command.arg("-c").arg(setting);
}

/// Deterministic local Git fixture with a registered linked worktree.
pub struct LinkedWorktree {
    main_checkout: PathBuf,
    linked_checkout: PathBuf,
}

impl LinkedWorktree {
    pub fn create_at(main_checkout: &Path, linked_checkout: &Path) -> Self {
        fs::create_dir_all(main_checkout.parent().expect("main checkout parent")).unwrap();
        fs::create_dir_all(linked_checkout.parent().expect("linked checkout parent")).unwrap();
        assert!(!main_checkout.exists(), "main checkout must start absent");
        assert!(
            !linked_checkout.exists(),
            "linked checkout must start absent"
        );
        fs::create_dir(main_checkout).expect("create main checkout");

        run_git_ok(git_command(main_checkout).args(["init", "--quiet"]), "init");
        fs::write(
            main_checkout.join("fixture.txt"),
            "deterministic linked worktree fixture\n",
        )
        .expect("write fixture file");
        run_git_ok(
            git_command(main_checkout).args(["add", "--", "fixture.txt"]),
            "stage fixture file",
        );
        run_git_ok(
            git_command(main_checkout)
                .args([
                    "-c",
                    "user.name=rust-mcp-tools E2E",
                    "-c",
                    "user.email=rust-mcp-tools-e2e@example.invalid",
                    "commit",
                    "--quiet",
                    "--message",
                    "fixture commit",
                ])
                .env("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z")
                .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z"),
            "commit fixture file",
        );
        run_git_ok(
            git_command(main_checkout)
                .args(["worktree", "add", "--quiet", "--detach"])
                .arg(linked_checkout)
                .arg("HEAD"),
            "add linked checkout",
        );

        let main_checkout = fs::canonicalize(main_checkout).expect("canonicalize main");
        let linked_checkout = fs::canonicalize(linked_checkout).expect("canonicalize linked");
        let git_file = fs::read_to_string(linked_checkout.join(".git")).expect(".git file");
        assert!(git_file.starts_with("gitdir: "), "got {git_file:?}");

        Self {
            main_checkout,
            linked_checkout,
        }
    }

    pub fn main_checkout(&self) -> &Path {
        &self.main_checkout
    }

    pub fn linked_checkout(&self) -> &Path {
        &self.linked_checkout
    }
}

fn run_git_ok(command: &mut Command, action: &str) -> Output {
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("failed to {action} with git: {error}"));
    assert!(
        output.status.success(),
        "failed to {action} with git ({}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// Async isolated Git test repository with a single reusable HOME directory
/// (avoids creating a new `TempDir` per Git invocation).
pub struct TempGitRepo {
    _root: tempfile::TempDir,
    pub path: PathBuf,
    home: PathBuf,
}

impl TempGitRepo {
    pub fn new() -> std::io::Result<Self> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("repo");
        let home = root.path().join("home");
        fs::create_dir(&path)?;
        fs::create_dir(&home)?;
        Ok(Self {
            _root: root,
            path,
            home,
        })
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn configure_command(command: &mut tokio::process::Command, home: &Path) {
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("LC_ALL", "C");
    }

    pub async fn output(&self, args: &[&str]) -> anyhow::Result<Output> {
        let mut command = tokio::process::Command::new("git");
        Self::configure_command(&mut command, &self.home);
        command
            .current_dir(&self.path)
            .args(args)
            .kill_on_drop(true);
        Ok(tokio::time::timeout(Duration::from_secs(60), command.output()).await??)
    }

    pub async fn git(&self, args: &[&str]) -> anyhow::Result<()> {
        let output = self.output(args).await?;
        anyhow::ensure!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    pub async fn bytes(&self, args: &[&str]) -> anyhow::Result<Vec<u8>> {
        let output = self.output(args).await?;
        anyhow::ensure!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(output.stdout)
    }

    pub async fn text(&self, args: &[&str]) -> anyhow::Result<String> {
        Ok(String::from_utf8(self.bytes(args).await?)?
            .trim()
            .to_owned())
    }

    pub async fn head(&self) -> anyhow::Result<String> {
        self.text(&["rev-parse", "HEAD"]).await
    }

    pub async fn tree(&self) -> anyhow::Result<String> {
        self.text(&["rev-parse", "HEAD^{tree}"]).await
    }

    pub async fn refs(&self) -> anyhow::Result<String> {
        self.text(&["for-each-ref", "--format=%(refname) %(objectname)"])
            .await
    }

    pub async fn init_with_identity(&self, branch: &str) -> anyhow::Result<()> {
        self.git(&["init", "--initial-branch", branch]).await?;
        self.git(&["config", "--local", "user.name", "Test User"])
            .await?;
        self.git(&["config", "--local", "user.email", "test@example.invalid"])
            .await?;
        Ok(())
    }

    pub async fn commit(
        &self,
        relative_path: &str,
        contents: &str,
        message: &str,
    ) -> anyhow::Result<String> {
        let target = self.path.join(relative_path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&target, contents)?;
        self.git(&["add", "--", relative_path]).await?;
        self.git(&["commit", "-m", message]).await?;
        self.head().await
    }
}
