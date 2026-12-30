//! Shared isolated Git repository and stdio MCP client helpers for `git-mcp` E2E tests.

use cmd_mcp::CmdResult;
use serde_json::json;
use std::{
    ops::{Deref, DerefMut},
    path::Path,
    time::Duration,
};
use test_support::{
    git::TempGitRepo,
    mcp::{self, Client},
};
use tokio::process::Command;

pub(crate) type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

pub(crate) const E2E_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct TempRepository(TempGitRepo);

impl Deref for TempRepository {
    type Target = TempGitRepo;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for TempRepository {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl TempRepository {
    pub(crate) fn new() -> std::io::Result<Self> {
        Ok(Self(TempGitRepo::new()?))
    }

    pub(crate) async fn init_with_remote(remote_url: &str) -> TestResult<Self> {
        let repo = Self::new()?;
        repo.init_with_identity("main").await?;
        repo.git(&["remote", "add", "origin", remote_url]).await?;
        Ok(repo)
    }

    pub(crate) async fn commit(
        &self,
        path: &str,
        contents: &str,
        message: &str,
    ) -> TestResult<String> {
        let target = self.path.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(target, contents)?;
        self.git(&["add", "--", path]).await?;
        self.git(&["commit", "--no-verify", "-m", message]).await?;
        Ok(self.head().await?)
    }
}

pub(crate) struct GitMcpClient {
    service: Client,
    _home: tempfile::TempDir,
}

impl GitMcpClient {
    pub(crate) async fn start(args: &[&str]) -> TestResult<Self> {
        Self::start_with_env(args, &[], None).await
    }

    pub(crate) async fn start_with_env(
        args: &[&str],
        env: &[(&str, &str)],
        cwd: Option<&Path>,
    ) -> TestResult<Self> {
        let home = tempfile::tempdir()?;
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_git-mcp"));
        TempGitRepo::configure_command(&mut cmd, home.path());
        cmd.arg("--timeout-seconds").arg("60").args(args);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        let service = tokio::time::timeout(E2E_TIMEOUT, mcp::spawn_stdio(cmd)).await??;
        Ok(Self {
            service,
            _home: home,
        })
    }

    pub(crate) async fn call(&self, command: &str, args: &[&str], cwd: &Path) -> CmdResult {
        mcp::call_cmd(
            &self.service,
            "git_command",
            json!({"command": command, "args": args, "cwd": cwd.to_string_lossy()}),
            E2E_TIMEOUT,
        )
        .await
    }

    pub(crate) async fn ok(&self, command: &str, args: &[&str], cwd: &Path) -> CmdResult {
        let result = self.call(command, args, cwd).await;
        assert!(
            result.is_success(),
            "expected git {command} {args:?} to succeed, got: {result:?}"
        );
        result
    }

    pub(crate) async fn close(mut self) -> TestResult<()> {
        let _ = tokio::time::timeout(CLEANUP_TIMEOUT, self.service.close()).await;
        Ok(())
    }

    /// Require graceful shutdown and abort the task if it exceeds the cleanup deadline.
    pub(crate) async fn close_strict(self) -> TestResult<()> {
        let Self { service, _home } = self;
        let mut shutdown = tokio::spawn(async move {
            let mut service = service;
            service.close().await
        });
        match tokio::time::timeout(CLEANUP_TIMEOUT, &mut shutdown).await {
            Ok(result) => {
                result??;
                Ok(())
            }
            Err(_) => {
                shutdown.abort();
                let _ = shutdown.await;
                Err("timed out closing git-mcp client; aborted graceful shutdown".into())
            }
        }
    }
}

pub(crate) fn assert_blocked(result: &CmdResult, expected: &str) {
    assert!(
        !result.is_success(),
        "expected blocked ({expected:?}), got: {result:?}"
    );
    let combined = format!(
        "{}\n{}",
        result.error.as_deref().unwrap_or(""),
        result.stderr.join("\n")
    );
    assert!(
        combined.contains(expected),
        "expected {expected:?} in: {result:?}"
    );
}
