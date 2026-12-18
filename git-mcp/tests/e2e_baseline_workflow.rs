#![cfg(unix)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

//! Production-boundary coverage for earlier-commit baseline benchmarking
//! workflows: clean local branch switching, constrained `restore`, and safe
//! non-force `branch -d`.

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;

use std::path::{Path, PathBuf};
use std::time::Duration;

use cmd_mcp::CmdResult;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{CallToolRequest, CallToolRequestParams, ClientRequest, ServerResult};
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::transport::TokioChildProcess;
use tokio::process::Command;

const ALLOWED_REPOSITORY: &str = "example.invalid/example/baseline-benchmarking";
const REMOTE_URL: &str = "https://example.invalid/example/baseline-benchmarking.git";
const BLOCKED_REMOTE_URL: &str = "https://foreign.invalid/elsewhere/not-allowed.git";
const SERVER_TIMEOUT_SECONDS: &str = "60";
const E2E_TIMEOUT: Duration = Duration::from_secs(60);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

struct TempRepository {
    _directory: tempfile::TempDir,
    path: PathBuf,
}

impl TempRepository {
    fn new() -> std::io::Result<Self> {
        let directory = tempfile::tempdir()?;
        Ok(Self {
            path: directory.path().to_path_buf(),
            _directory: directory,
        })
    }

    async fn git(&self, args: &[&str]) -> TestResult<()> {
        run_git(&self.path, args).await
    }

    async fn text(&self, args: &[&str]) -> TestResult<String> {
        git_text(&self.path, args).await
    }

    async fn head(&self) -> TestResult<String> {
        self.text(&["rev-parse", "HEAD"]).await
    }

    async fn refs(&self) -> TestResult<String> {
        self.text(&["for-each-ref", "--format=%(refname) %(objectname)"])
            .await
    }

    async fn status_short(&self) -> TestResult<String> {
        self.text(&["status", "--short"]).await
    }

    async fn commit(&self, path: &str, contents: &str, message: &str) -> TestResult<String> {
        commit_file(&self.path, path, contents, message).await
    }
}

fn configure_isolated_git_command(cmd: &mut Command, home: &Path) {
    for (key, _) in std::env::vars_os() {
        let key_str = key.to_string_lossy();
        if key_str.len() >= 4 && key_str[..4].eq_ignore_ascii_case("GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd.env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
}

async fn run_git_output(cwd: &Path, args: &[&str]) -> TestResult<std::process::Output> {
    let home = tempfile::tempdir()?;
    let mut cmd = Command::new("git");
    configure_isolated_git_command(&mut cmd, home.path());
    cmd.arg("-C").arg(cwd).args(args);
    let output = cmd.output().await?;
    Ok(output)
}

async fn run_git(cwd: &Path, args: &[&str]) -> TestResult<()> {
    let output = run_git_output(cwd, args).await?;
    if !output.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(())
}

async fn git_text(cwd: &Path, args: &[&str]) -> TestResult<String> {
    let output = run_git_output(cwd, args).await?;
    if !output.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

async fn commit_file(cwd: &Path, path: &str, contents: &str, message: &str) -> TestResult<String> {
    let file_path = cwd.join(path);
    if let Some(parent) = file_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&file_path, contents)?;
    run_git(cwd, &["add", "--", path]).await?;
    run_git(cwd, &["commit", "--no-verify", "-m", message]).await?;
    git_text(cwd, &["rev-parse", "HEAD"]).await
}

async fn init_repo_with_remote(remote_url: &str) -> TestResult<TempRepository> {
    let repo = TempRepository::new()?;
    repo.git(&["init", "-b", "main"]).await?;
    repo.git(&["config", "user.name", "Baseline Tester"])
        .await?;
    repo.git(&["config", "user.email", "baseline@example.invalid"])
        .await?;
    repo.git(&["remote", "add", "origin", remote_url]).await?;
    repo.commit("app.txt", "baseline-v1\n", "Initial commit")
        .await?;
    repo.commit("config.txt", "default=1\n", "Add config")
        .await?;
    Ok(repo)
}

#[derive(Clone, Default)]
struct TestClientHandler;

impl ClientHandler for TestClientHandler {}

struct GitMcpClient {
    service: RunningService<RoleClient, TestClientHandler>,
    _home: tempfile::TempDir,
}

impl GitMcpClient {
    async fn start(write: bool) -> TestResult<Self> {
        let home = tempfile::tempdir()?;
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_git-mcp"));
        configure_isolated_git_command(&mut cmd, home.path());
        cmd.arg("--timeout-seconds").arg(SERVER_TIMEOUT_SECONDS);
        if write {
            cmd.arg("--write")
                .arg("--allow-repo")
                .arg(ALLOWED_REPOSITORY);
        }
        let transport = TokioChildProcess::new(cmd)?;
        let service = tokio::time::timeout(E2E_TIMEOUT, TestClientHandler.serve(transport))
            .await
            .map_err(|_| "timed out starting git-mcp client")??;
        Ok(Self {
            service,
            _home: home,
        })
    }

    async fn call(
        &self,
        command: &str,
        args: &[&str],
        repo: &TempRepository,
    ) -> TestResult<CmdResult> {
        let request = CallToolRequestParams::new("git_command").with_arguments(
            serde_json::json!({
                "command": command,
                "args": args,
                "cwd": repo.path.to_string_lossy(),
            })
            .as_object()
            .expect("git_command arguments should be a JSON object")
            .clone(),
        );
        let response = tokio::time::timeout(
            E2E_TIMEOUT,
            self.service
                .send_request(ClientRequest::CallToolRequest(CallToolRequest::new(
                    request,
                ))),
        )
        .await
        .map_err(|_| format!("timed out calling git {command} {args:?}"))??;

        let ServerResult::CallToolResult(call_result) = response else {
            return Err(format!("unexpected MCP response: {response:?}").into());
        };
        let text = call_result
            .content
            .first()
            .and_then(|content| content.as_text())
            .map(|text| text.text.as_str())
            .ok_or("git_command returned no text content")?;
        command_response::decode_text(text)
    }

    async fn ok(
        &self,
        command: &str,
        args: &[&str],
        repo: &TempRepository,
    ) -> TestResult<CmdResult> {
        let result = self.call(command, args, repo).await?;
        assert!(
            result.is_success(),
            "expected git {command} {args:?} to succeed, got: {result:?}"
        );
        Ok(result)
    }

    async fn close(self) -> TestResult<()> {
        let _ = tokio::time::timeout(CLEANUP_TIMEOUT, self.service.cancel()).await;
        Ok(())
    }
}

fn assert_blocked(result: &CmdResult, expected_substring: &str) {
    assert!(
        !result.is_success(),
        "expected blocked result containing {expected_substring:?}, got: {result:?}"
    );
    let combined = format!(
        "{}\n{}",
        result.error.as_deref().unwrap_or(""),
        result.stderr.join("\n")
    );
    assert!(
        combined.contains(expected_substring),
        "expected error containing {expected_substring:?}, got: {result:?}"
    );
}

// Requirement: (GITMCP-003) | specs/git-mcp/spec.md#requirement-gitmcp-003-constrained-branch-setup-and-clean-main-fast-forward-pull
// Clean local branch switches run with --no-guess for any existing local refs/heads/<branch>.
// Scenario: (GITMCP-003-m) | specs/git-mcp/spec.md#scenario-clean-existing-local-branch-switch-runs
// Clean switch and checkout target existing local branches and restore HEAD accurately.
// Requirement: (GITMCP-012) | specs/git-mcp/spec.md#requirement-gitmcp-012-constrained-worktree-restore-and-safe-local-branch-deletion
// Constrained restore and safe non-force branch deletion support baseline benchmarking cleanup on non-default branches.
// Scenario: (GITMCP-012-a) | specs/git-mcp/spec.md#scenario-constrained-restore-discards-staged-and-worktree-changes-on-a-non-default-branch
// Restore --staged --worktree discards cherry-pick -n and worktree modifications cleanly from HEAD.
// Scenario: (GITMCP-012-c) | specs/git-mcp/spec.md#scenario-safe-non-force-branch-deletion-removes-a-merged-temporary-local-branch
// Non-force branch -d removes a merged temporary local branch after returning to the feature branch.
// Proves: the complete earlier-commit baseline benchmarking workflow runs end to end through the production stdio MCP server without worktrees.
// Flow: seed a feature branch ahead of an earlier commit and a standalone benchmark-framework commit, run checkout -b tmp/baseline-test <earlier>, cherry-pick -n <benchmark>, restore --staged --worktree on a single path and on `.`, switch back to the feature branch (and verify checkout as well), then delete tmp/baseline-test with branch -d.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_supports_earlier_commit_baseline_benchmarking_workflow() -> TestResult<()> {
    let repo = init_repo_with_remote(REMOTE_URL).await?;
    let earlier_sha = repo.head().await?;

    // Standalone benchmark-framework commit on a separate branch.
    repo.git(&["switch", "-c", "bench-source", "main"]).await?;
    std::fs::write(repo.path.join("app.txt"), "baseline-v1\nbench-hook\n")?;
    std::fs::write(repo.path.join("config.txt"), "default=1\nbench=1\n")?;
    repo.git(&["add", "--", "app.txt", "config.txt"]).await?;
    repo.git(&["commit", "--no-verify", "-m", "Add benchmark harness"])
        .await?;
    let bench_sha = repo.head().await?;

    // Feature branch ahead of earlier_sha.
    let feature_branch = "task/ABPI-0-peak-heap-memory-optimization";
    repo.git(&["switch", "-c", feature_branch, "main"]).await?;
    let feature_sha = repo
        .commit("opt.txt", "optimized-heap\n", "Peak heap optimization")
        .await?;
    assert_eq!(repo.status_short().await?, "");

    let client = GitMcpClient::start(true).await?;

    // 1. Check out earlier commit onto temporary local branch.
    client
        .ok(
            "checkout",
            &["-b", "tmp/baseline-test", earlier_sha.as_str()],
            &repo,
        )
        .await?;
    assert_eq!(
        repo.text(&["branch", "--show-current"]).await?,
        "tmp/baseline-test"
    );
    assert_eq!(repo.head().await?, earlier_sha);

    // 2. Apply standalone benchmark-framework commit without committing.
    client
        .ok("cherry-pick", &["-n", bench_sha.as_str()], &repo)
        .await?;
    assert_eq!(repo.head().await?, earlier_sha);
    assert!(!repo.status_short().await?.is_empty());

    // Simulate an additional unstaged worktree edit on config.txt.
    std::fs::write(repo.path.join("config.txt"), "default=1\nbench=dirty\n")?;

    // 3a. Path-scoped restore with explicit `--`.
    client
        .ok(
            "restore",
            &["--staged", "--worktree", "--", "config.txt"],
            &repo,
        )
        .await?;
    assert_eq!(
        std::fs::read_to_string(repo.path.join("config.txt"))?,
        "default=1\n"
    );
    assert!(
        repo.status_short().await?.contains("app.txt"),
        "app.txt should remain modified until restoring `.`"
    );

    // 3b. Whole-tree restore `.` cleans remaining staged/unstaged changes.
    client
        .ok("restore", &["--staged", "--worktree", "."], &repo)
        .await?;
    assert_eq!(repo.status_short().await?, "");
    assert_eq!(repo.head().await?, earlier_sha);

    // 4. Switch back to the existing feature branch.
    client.ok("switch", &[feature_branch], &repo).await?;
    assert_eq!(
        repo.text(&["branch", "--show-current"]).await?,
        feature_branch
    );
    assert_eq!(repo.head().await?, feature_sha);
    assert_eq!(repo.status_short().await?, "");

    // Verify `checkout <existing-local-branch>` also works on a clean tree.
    client.ok("checkout", &["tmp/baseline-test"], &repo).await?;
    assert_eq!(
        repo.text(&["branch", "--show-current"]).await?,
        "tmp/baseline-test"
    );
    client.ok("switch", &[feature_branch], &repo).await?;
    assert_eq!(repo.head().await?, feature_sha);

    // 5. Delete the merged temporary local branch with safe non-force `branch -d`.
    client
        .ok("branch", &["-d", "tmp/baseline-test"], &repo)
        .await?;
    let refs = repo.refs().await?;
    assert!(
        !refs.contains("refs/heads/tmp/baseline-test"),
        "temporary branch should be deleted: {refs}"
    );
    assert!(refs.contains(&format!("refs/heads/{feature_branch} {feature_sha}")));

    client.close().await?;
    Ok(())
}

// Requirement: (GITMCP-003) | specs/git-mcp/spec.md#requirement-gitmcp-003-constrained-branch-setup-and-clean-main-fast-forward-pull
// Unsafe or dirty branch switches are blocked before mutating HEAD or creating remote-tracking branches.
// Scenario: (GITMCP-003-c) | specs/git-mcp/spec.md#scenario-unsafe-or-dirty-branch-switches-are-blocked
// Dirty working trees, active operations, remote-only/non-branch targets, and force/pathspec forms are rejected.
// Requirement: (GITMCP-012) | specs/git-mcp/spec.md#requirement-gitmcp-012-constrained-worktree-restore-and-safe-local-branch-deletion
// Unsafe restore and branch -d invocations fail closed without mutating repository state.
// Scenario: (GITMCP-012-b) | specs/git-mcp/spec.md#scenario-unsafe-restore-forms-paths-protected-branches-and-active-operations-are-blocked
// Restore is blocked on main/master/detached HEAD, during active operations, with --source or extra flags, or with traversal/absolute/magic paths.
// Scenario: (GITMCP-012-d) | specs/git-mcp/spec.md#scenario-unsafe-branch-deletion-forms-and-protected-targets-are-blocked
// Branch -d is blocked in read-only mode, on main/master/current/nonexistent branches, with -D/--delete/-f/multiple targets, or during active operations.
// Proves: all security invariants for existing local branch switch, restore, and branch -d hold across read-only, unauthorized, dirty, protected-branch, active-operation, and malformed-argument cases.
// Flow: exercise read-only and --write stdio servers against authorized and unauthorized repositories with dirty trees, protected default branches, detached HEAD, remote-only refs, active rebase/cherry-pick/merge/sequencer markers, and unsafe options/paths; assert every blocked call fails closed with unchanged refs and files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_blocks_unsafe_branch_switches_restores_and_branch_deletes() -> TestResult<()>
{
    let repo = init_repo_with_remote(REMOTE_URL).await?;
    let main_sha = repo.head().await?;

    // Create master branch, a merged local branch, an unmerged local branch, and a remote-only ref.
    repo.git(&["branch", "master", main_sha.as_str()]).await?;
    repo.git(&["branch", "merged-tmp", main_sha.as_str()])
        .await?;
    repo.git(&[
        "update-ref",
        "refs/remotes/origin/remote-only",
        main_sha.as_str(),
    ])
    .await?;
    repo.git(&["tag", "v1.0", main_sha.as_str()]).await?;

    repo.git(&["switch", "-c", "unmerged-tmp", "main"]).await?;
    let unmerged_sha = repo
        .commit("unmerged.txt", "only-here\n", "Unmerged commit")
        .await?;

    repo.git(&["switch", "-c", "feature", "main"]).await?;
    let feature_sha = repo
        .commit("feature.txt", "feature\n", "Feature commit")
        .await?;

    let blocked_repo = init_repo_with_remote(BLOCKED_REMOTE_URL).await?;
    blocked_repo.git(&["switch", "-c", "feature"]).await?;
    blocked_repo.git(&["branch", "other", "main"]).await?;

    let read_only = GitMcpClient::start(false).await?;
    let write_client = GitMcpClient::start(true).await?;

    // Read-only mode blocks switch, checkout, restore, and branch -d while allowing branch listing.
    for (cmd, args) in [
        ("switch", &["main"][..]),
        ("checkout", &["main"][..]),
        ("restore", &["--staged", "--worktree", "."][..]),
        ("branch", &["-d", "merged-tmp"][..]),
    ] {
        let res = read_only.call(cmd, args, &repo).await?;
        assert_blocked(&res, "server was not started with --write");
    }
    read_only.ok("branch", &["--show-current"], &repo).await?;
    read_only.ok("branch", &["-a"], &repo).await?;

    // Unauthorized repository blocks switch, checkout, restore, and branch -d.
    for (cmd, args) in [
        ("switch", &["other"][..]),
        ("checkout", &["other"][..]),
        ("restore", &["--staged", "--worktree", "."][..]),
        ("branch", &["-d", "other"][..]),
    ] {
        let res = write_client.call(cmd, args, &blocked_repo).await?;
        assert_blocked(&res, "outside allowed repository");
    }

    // Switch/checkout negatives on clean feature branch: non-local, remote-only, SHA, tag, HEAD, force, pathspec.
    let refs_before = repo.refs().await?;
    for (cmd, args) in [
        ("switch", &["does-not-exist"][..]),
        ("checkout", &["does-not-exist"][..]),
        ("switch", &["remote-only"][..]),
        ("checkout", &["remote-only"][..]),
        ("switch", &[main_sha.as_str()][..]),
        ("checkout", &[main_sha.as_str()][..]),
        ("switch", &["v1.0"][..]),
        ("switch", &["HEAD"][..]),
        ("switch", &["@{-1}"][..]),
        ("switch", &["refs/heads/main"][..]),
        ("switch", &["--force", "main"][..]),
        ("checkout", &["-f", "main"][..]),
        ("switch", &["main", "--", "app.txt"][..]),
        ("checkout", &["main", "--"][..]),
    ] {
        let res = write_client.call(cmd, args, &repo).await?;
        assert_blocked(&res, "Blocked git");
    }
    assert_eq!(repo.refs().await?, refs_before);
    assert_eq!(repo.text(&["branch", "--show-current"]).await?, "feature");

    // Dirty working tree (unstaged, untracked, staged) blocks switch and checkout.
    std::fs::write(repo.path.join("app.txt"), "dirty-worktree\n")?;
    for cmd in ["switch", "checkout"] {
        let res = write_client.call(cmd, &["main"], &repo).await?;
        assert_blocked(&res, "working directory must be clean");
    }
    repo.git(&["add", "--", "app.txt"]).await?;
    for cmd in ["switch", "checkout"] {
        let res = write_client.call(cmd, &["main"], &repo).await?;
        assert_blocked(&res, "working directory must be clean");
    }
    // Restore cleans staged change before untracked check.
    write_client
        .ok("restore", &["--staged", "--worktree", "."], &repo)
        .await?;
    std::fs::write(repo.path.join("untracked.tmp"), "temp\n")?;
    for cmd in ["switch", "checkout"] {
        let res = write_client.call(cmd, &["main"], &repo).await?;
        assert_blocked(&res, "working directory must be clean");
    }
    std::fs::remove_file(repo.path.join("untracked.tmp"))?;

    // Restore negatives: unsafe flags and unsafe paths.
    std::fs::write(repo.path.join("app.txt"), "keep-me\n")?;
    for args in [
        &[][..],
        &["--staged", "."][..],
        &["--worktree", "."][..],
        &["--staged", "--worktree"][..],
        &["--staged", "--staged", "--worktree", "."][..],
        &["--staged", "--worktree", "--source=HEAD", "."][..],
        &["--staged", "--worktree", "-s", "HEAD", "."][..],
        &["--staged", "--worktree", "--ours", "."][..],
        &["--staged", "--worktree", "../outside"][..],
        &["--staged", "--worktree", "--", "dir/../../outside"][..],
        &["--staged", "--worktree", "/etc/passwd"][..],
        &["--staged", "--worktree", ":/"][..],
        &["--staged", "--worktree", ":(top)app.txt"][..],
        &["--staged", "--worktree", "--", "-dash"][..],
    ] {
        let res = write_client.call("restore", args, &repo).await?;
        assert_blocked(&res, "Blocked git restore");
    }
    assert_eq!(
        std::fs::read_to_string(repo.path.join("app.txt"))?,
        "keep-me\n"
    );
    write_client
        .ok("restore", &["--staged", "--worktree", "."], &repo)
        .await?;

    // Restore is blocked on main, master, and detached HEAD.
    for protected in ["main", "master"] {
        repo.git(&["switch", protected]).await?;
        std::fs::write(repo.path.join("app.txt"), "protected-edit\n")?;
        let res = write_client
            .call("restore", &["--staged", "--worktree", "."], &repo)
            .await?;
        assert_blocked(&res, "protected default branches");
        assert_eq!(
            std::fs::read_to_string(repo.path.join("app.txt"))?,
            "protected-edit\n"
        );
        repo.git(&["checkout", "--", "app.txt"]).await?;
    }
    repo.git(&["switch", "--detach", feature_sha.as_str()])
        .await?;
    std::fs::write(repo.path.join("app.txt"), "detached-edit\n")?;
    let res = write_client
        .call("restore", &["--staged", "--worktree", "."], &repo)
        .await?;
    assert_blocked(&res, "HEAD is detached");
    repo.git(&["checkout", "--", "app.txt"]).await?;
    repo.git(&["switch", "feature"]).await?;

    // Active operation markers block switch, checkout, restore, and branch -d.
    let git_dir = repo.path.join(".git");
    for (marker, is_dir) in [
        ("CHERRY_PICK_HEAD", false),
        ("MERGE_HEAD", false),
        ("rebase-merge", true),
        ("sequencer", true),
    ] {
        let marker_path = git_dir.join(marker);
        if is_dir {
            std::fs::create_dir(&marker_path)?;
        } else {
            std::fs::write(&marker_path, format!("{feature_sha}\n"))?;
        }
        for (cmd, args) in [
            ("switch", &["main"][..]),
            ("checkout", &["main"][..]),
            ("restore", &["--staged", "--worktree", "."][..]),
            ("branch", &["-d", "merged-tmp"][..]),
        ] {
            let res = write_client.call(cmd, args, &repo).await?;
            assert_blocked(&res, "in progress");
        }
        if is_dir {
            std::fs::remove_dir_all(&marker_path)?;
        } else {
            std::fs::remove_file(&marker_path)?;
        }
    }

    // branch -d negatives: protected defaults, current HEAD, nonexistent/remote-only, force/delete/multiple, unmerged.
    for args in [
        &["-d", "main"][..],
        &["-d", "master"][..],
        &["-d", "feature"][..],
        &["-d", "does-not-exist"][..],
        &["-d", "remote-only"][..],
        &["-D", "merged-tmp"][..],
        &["--delete", "merged-tmp"][..],
        &["-df", "merged-tmp"][..],
        &["-d", "merged-tmp", "unmerged-tmp"][..],
    ] {
        let res = write_client.call("branch", args, &repo).await?;
        assert_blocked(&res, "Blocked");
    }

    // Non-force `branch -d` on an unmerged branch is rejected by Git without deleting it.
    let unmerged_res = write_client
        .call("branch", &["-d", "unmerged-tmp"], &repo)
        .await?;
    assert!(
        !unmerged_res.is_success(),
        "expected non-force branch -d to refuse unmerged branch: {unmerged_res:?}"
    );
    assert!(
        repo.refs()
            .await?
            .contains(&format!("refs/heads/unmerged-tmp {unmerged_sha}")),
        "unmerged branch must remain intact"
    );

    read_only.close().await?;
    write_client.close().await?;
    Ok(())
}
