#![cfg(unix)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

//! Production-boundary coverage for constrained single-commit `cherry-pick`.

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cmd_mcp::CmdResult;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{CallToolRequest, CallToolRequestParams, ClientRequest, ServerResult};
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::transport::TokioChildProcess;
use tokio::process::Command;

const ALLOWED_REPOSITORY: &str = "example.invalid/example/cherry-pick-workflows";
const REMOTE_URL: &str = "https://example.invalid/example/cherry-pick-workflows.git";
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
    repo.git(&["config", "user.name", "Cherry Pick Tester"])
        .await?;
    repo.git(&["config", "user.email", "cherry-pick@example.invalid"])
        .await?;
    repo.git(&["remote", "add", "origin", remote_url]).await?;
    repo.commit("base.txt", "line1\nline2\n", "Initial commit")
        .await?;
    Ok(repo)
}

fn install_failing_hooks(repo: &Path, marker: &Path) -> TestResult<()> {
    let hooks_dir = repo.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks_dir)?;
    for hook in ["pre-commit", "prepare-commit-msg", "commit-msg"] {
        let hook_path = hooks_dir.join(hook);
        let script = format!("#!/bin/sh\necho triggered > {}\nexit 1\n", marker.display());
        std::fs::write(&hook_path, script)?;
        std::fs::set_permissions(&hook_path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

#[derive(Clone, Default)]
struct TestClientHandler;

impl ClientHandler for TestClientHandler {}

struct McpGitClient {
    _home: tempfile::TempDir,
    service: RunningService<RoleClient, TestClientHandler>,
}

impl McpGitClient {
    async fn start(args: &[&str]) -> TestResult<Self> {
        let home = tempfile::tempdir()?;
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_git-mcp"));
        configure_isolated_git_command(&mut cmd, home.path());
        cmd.arg("--timeout-seconds")
            .arg(SERVER_TIMEOUT_SECONDS)
            .args(args);
        let transport = TokioChildProcess::new(cmd)?;
        let service =
            tokio::time::timeout(E2E_TIMEOUT, TestClientHandler.serve(transport)).await??;
        Ok(Self {
            _home: home,
            service,
        })
    }

    async fn call_git(&self, command: &str, args: &[&str], cwd: &Path) -> TestResult<CmdResult> {
        let arguments = serde_json::json!({
            "command": command,
            "args": args,
            "cwd": cwd.to_string_lossy(),
        });
        let request = ClientRequest::CallToolRequest(CallToolRequest::new(
            CallToolRequestParams::new("git_command")
                .with_arguments(arguments.as_object().cloned().unwrap_or_default()),
        ));
        let response =
            tokio::time::timeout(E2E_TIMEOUT, self.service.send_request(request)).await??;
        let ServerResult::CallToolResult(result) = response else {
            return Err("unexpected MCP response variant".into());
        };
        let text = result
            .content
            .first()
            .and_then(|item| item.as_text())
            .map(|text| text.text.as_str())
            .ok_or("missing text content in MCP tool result")?;
        command_response::decode_text(text)
    }

    async fn close(self) -> TestResult<()> {
        let _ = tokio::time::timeout(CLEANUP_TIMEOUT, self.service.cancel()).await;
        Ok(())
    }
}

async fn start_write_client() -> TestResult<McpGitClient> {
    McpGitClient::start(&["--write", "--allow-repo", ALLOWED_REPOSITORY]).await
}

fn assert_blocked(result: &CmdResult, context: &str) {
    assert_ne!(
        result.exit_code,
        Some(0),
        "expected blocked result for {context}, got {result:?}"
    );
    let error = result.error.as_deref().unwrap_or_default();
    assert!(
        error.contains("Blocked"),
        "expected Blocked diagnostic for {context}, got {result:?}"
    );
}

// Requirement: (GITMCP-011) | specs/git-mcp/spec.md#requirement-gitmcp-011-constrained-single-commit-cherry-pick
// Constrained single-commit cherry-pick applies non-merge commits non-interactively with optional provenance and no-commit staging.
// Scenario: (GITMCP-011-a) | specs/git-mcp/spec.md#scenario-clean-single-commit-cherry-pick-applies-with-optional-x-and-no-commit
// Plain cherry-pick, -x provenance, and --no-commit/-n all succeed through MCP without triggering configured Git hooks.
// Proves: clean single-commit cherry-pick applies via ort without running hooks, -x records provenance, and --no-commit stages without committing.
// Flow: Create an authorized repository with failing hooks, commit three non-conflicting commits on a source branch, switch to a task branch, invoke plain cherry-pick, cherry-pick -x, and cherry-pick --no-commit through MCP, assert history/provenance/staged diff and untouched hook marker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_cherry_picks_single_commit_with_provenance_and_no_commit() -> TestResult<()> {
    let repo = init_repo_with_remote(REMOTE_URL).await?;
    let hook_marker = repo.path.join(".git").join("hook-triggered");

    repo.git(&["switch", "-c", "source"]).await?;
    let commit_plain = repo
        .commit("one.txt", "first change\n", "Add one.txt")
        .await?;
    let commit_provenance = repo
        .commit("two.txt", "second change\n", "Add two.txt")
        .await?;
    let commit_no_commit = repo
        .commit("three.txt", "third change\n", "Add three.txt")
        .await?;

    repo.git(&["switch", "-c", "task", "main"]).await?;
    install_failing_hooks(&repo.path, &hook_marker)?;

    let client = start_write_client().await?;
    // Plain single-commit cherry-pick.
    let plain = client
        .call_git("cherry-pick", &[&commit_plain], &repo.path)
        .await?;
    assert_eq!(plain.exit_code, Some(0), "plain pick failed: {plain:?}");
    assert_eq!(
        std::fs::read_to_string(repo.path.join("one.txt"))?,
        "first change\n"
    );
    assert_eq!(
        repo.text(&["log", "-1", "--format=%s"]).await?,
        "Add one.txt"
    );
    assert!(
        !hook_marker.exists(),
        "hook must not run during cherry-pick"
    );

    // Cherry-pick with -x provenance line.
    let with_x = client
        .call_git("cherry-pick", &["-x", &commit_provenance], &repo.path)
        .await?;
    assert_eq!(with_x.exit_code, Some(0), "-x pick failed: {with_x:?}");
    let body = repo.text(&["log", "-1", "--format=%B"]).await?;
    assert!(
        body.contains(&format!("(cherry picked from commit {commit_provenance})")),
        "expected -x provenance in commit message, got: {body}"
    );
    assert!(
        !hook_marker.exists(),
        "hook must not run during cherry-pick -x"
    );

    // Cherry-pick with --no-commit stages changes without advancing HEAD.
    let head_before = repo.head().await?;
    let no_commit = client
        .call_git(
            "cherry-pick",
            &["--no-commit", &commit_no_commit],
            &repo.path,
        )
        .await?;
    assert_eq!(
        no_commit.exit_code,
        Some(0),
        "--no-commit pick failed: {no_commit:?}"
    );
    assert_eq!(
        repo.head().await?,
        head_before,
        "--no-commit must not advance HEAD"
    );
    assert_eq!(
        std::fs::read_to_string(repo.path.join("three.txt"))?,
        "third change\n"
    );
    let staged = repo.text(&["diff", "--cached", "--name-only"]).await?;
    assert_eq!(staged, "three.txt");
    assert!(
        !hook_marker.exists(),
        "hook must not run during cherry-pick --no-commit"
    );

    client.close().await
}

// Requirement: (GITMCP-011) | specs/git-mcp/spec.md#requirement-gitmcp-011-constrained-single-commit-cherry-pick
// Active cherry-pick state supports conflict resolution, clean abort, and blocks conflicting commands.
// Scenario: (GITMCP-011-b) | specs/git-mcp/spec.md#scenario-conflicting-cherry-pick-resolves-via-add-and-cherry-pick-continue
// Conflicting cherry-pick rejects --continue until resolved and staged via add, then completes non-interactively without hooks.
// Scenario: (GITMCP-011-c) | specs/git-mcp/spec.md#scenario-active-cherry-pick-can-be-aborted-cleanly
// Active cherry-pick --abort clears CHERRY_PICK_HEAD and restores the pre-pick branch and working tree.
// Scenario: (GITMCP-011-d) | specs/git-mcp/spec.md#scenario-active-cherry-pick-blocks-conflicting-commands
// While CHERRY_PICK_HEAD is active, push, commit, checkout, switch, pull, rebase, reset, and another cherry-pick start are blocked.
// Proves: conflict handling, abort recovery, and active-state command guards enforce safe single-commit cherry-pick workflows.
// Flow: Create conflicting commits on source and task branches, trigger a cherry-pick conflict, verify --continue is blocked while unmerged and all conflicting commands are blocked, abort and verify clean restoration, re-trigger the conflict, resolve and stage via add, complete via --continue without running hooks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_resolves_and_aborts_conflicting_cherry_picks() -> TestResult<()> {
    let repo = init_repo_with_remote(REMOTE_URL).await?;
    let hook_marker = repo.path.join(".git").join("hook-triggered");

    repo.git(&["switch", "-c", "source"]).await?;
    let conflicting_commit = repo
        .commit("base.txt", "source-line1\nline2\n", "Source edit")
        .await?;

    repo.git(&["switch", "-c", "task", "main"]).await?;
    let task_head_before = repo
        .commit("base.txt", "task-line1\nline2\n", "Task edit")
        .await?;
    install_failing_hooks(&repo.path, &hook_marker)?;

    let client = start_write_client().await?;
    // Trigger conflict.
    let conflict = client
        .call_git("cherry-pick", &[&conflicting_commit], &repo.path)
        .await?;
    assert_ne!(conflict.exit_code, Some(0), "expected conflict exit code");
    assert!(
        repo.path.join(".git").join("CHERRY_PICK_HEAD").exists(),
        "CHERRY_PICK_HEAD must exist during conflict"
    );

    // --continue is blocked while unmerged paths remain.
    let continue_unmerged = client
        .call_git("cherry-pick", &["--continue"], &repo.path)
        .await?;
    assert_blocked(
        &continue_unmerged,
        "cherry-pick --continue with unmerged paths",
    );

    // Conflicting commands are blocked during active cherry-pick.
    for (cmd, args) in [
        ("push", &["origin"][..]),
        ("commit", &["-m", "should-block"][..]),
        ("checkout", &["main"][..]),
        ("switch", &["main"][..]),
        ("pull", &["--ff-only"][..]),
        ("rebase", &["origin/main"][..]),
        ("reset", &["--mixed", "origin/main"][..]),
        ("cherry-pick", &[conflicting_commit.as_str()][..]),
    ] {
        let blocked = client.call_git(cmd, args, &repo.path).await?;
        assert_blocked(
            &blocked,
            &format!("{cmd} {args:?} during active cherry-pick"),
        );
    }

    // Abort restores pre-pick state cleanly.
    let abort = client
        .call_git("cherry-pick", &["--abort"], &repo.path)
        .await?;
    assert_eq!(
        abort.exit_code,
        Some(0),
        "cherry-pick --abort failed: {abort:?}"
    );
    assert!(
        !repo.path.join(".git").join("CHERRY_PICK_HEAD").exists(),
        "CHERRY_PICK_HEAD must be cleared after abort"
    );
    assert_eq!(repo.head().await?, task_head_before);
    assert_eq!(
        std::fs::read_to_string(repo.path.join("base.txt"))?,
        "task-line1\nline2\n"
    );

    // Re-trigger conflict, resolve, stage with `add`, and complete with `--continue`.
    let conflict_again = client
        .call_git("cherry-pick", &[&conflicting_commit], &repo.path)
        .await?;
    assert_ne!(conflict_again.exit_code, Some(0));

    std::fs::write(repo.path.join("base.txt"), "resolved-line1\nline2\n")?;
    let add = client.call_git("add", &["base.txt"], &repo.path).await?;
    assert_eq!(
        add.exit_code,
        Some(0),
        "git add during cherry-pick failed: {add:?}"
    );

    let continued = client
        .call_git("cherry-pick", &["--continue"], &repo.path)
        .await?;
    assert_eq!(
        continued.exit_code,
        Some(0),
        "cherry-pick --continue failed: {continued:?}"
    );
    assert!(!repo.path.join(".git").join("CHERRY_PICK_HEAD").exists());
    assert_eq!(
        repo.text(&["log", "-1", "--format=%s"]).await?,
        "Source edit"
    );
    assert_eq!(
        std::fs::read_to_string(repo.path.join("base.txt"))?,
        "resolved-line1\nline2\n"
    );
    assert!(
        !hook_marker.exists(),
        "hook must not run during cherry-pick --continue"
    );

    client.close().await
}

// Requirement: (GITMCP-011) | specs/git-mcp/spec.md#requirement-gitmcp-011-constrained-single-commit-cherry-pick
// Unsafe cherry-pick arguments, targets, branches, worktree states, and authorization failures are rejected before mutation.
// Scenario: (GITMCP-011-e) | specs/git-mcp/spec.md#scenario-unsafe-cherry-pick-arguments-targets-and-states-are-rejected
// Read-only mode, unallowlisted repos, unsafe flags, ranges, multiple commits, merge commits, default/detached branches, dirty trees, active operations, and sequencer state are all blocked.
// Proves: every denied cherry-pick form fails closed without mutating refs, index, or working tree.
// Flow: Construct an authorized repository with normal and merge commits plus an unauthorized repository, test read-only rejection, unauthorized rejection, malformed/unsafe arguments, merge commit rejection, main/detached rejection, dirty-tree rejection, missing-state/sequencer control rejection, and active-operation rejection, asserting refs remain unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_rejects_unsafe_cherry_pick_requests() -> TestResult<()> {
    let repo = init_repo_with_remote(REMOTE_URL).await?;
    repo.git(&["switch", "-c", "source"]).await?;
    let commit_a = repo.commit("a.txt", "a\n", "Commit A").await?;
    let commit_b = repo.commit("b.txt", "b\n", "Commit B").await?;

    // Create a merge commit on a side branch.
    repo.git(&["switch", "-c", "merge-branch", "main"]).await?;
    repo.commit("m.txt", "m\n", "Commit M").await?;
    repo.git(&["merge", "--no-ff", "-m", "Merge source", "source"])
        .await?;
    let merge_commit = repo.head().await?;

    repo.git(&["switch", "-c", "task", "main"]).await?;
    let refs_before = repo.refs().await?;

    // Read-only server blocks cherry-pick.
    let ro_client = McpGitClient::start(&[]).await?;
    let ro_res = ro_client
        .call_git("cherry-pick", &[&commit_a], &repo.path)
        .await?;
    assert_blocked(&ro_res, "cherry-pick without --write");
    ro_client.close().await?;

    // Unallowlisted repository blocks cherry-pick.
    let blocked_repo = init_repo_with_remote(BLOCKED_REMOTE_URL).await?;
    blocked_repo.git(&["switch", "-c", "source"]).await?;
    let blocked_commit = blocked_repo
        .commit("x.txt", "x\n", "Blocked commit")
        .await?;
    blocked_repo.git(&["switch", "-c", "task", "main"]).await?;

    let client = start_write_client().await?;
    let unauth = client
        .call_git("cherry-pick", &[&blocked_commit], &blocked_repo.path)
        .await?;
    assert_blocked(&unauth, "cherry-pick in unallowlisted repository");

    // Unsafe arguments, multiple commits, ranges, and unsupported controls.
    let range = format!("{commit_a}..{commit_b}");
    let bad_invocations: &[&[&str]] = &[
        &[],
        &["--edit", &commit_a],
        &["-m", "1", &merge_commit],
        &["--gpg-sign", &commit_a],
        &["-S", &commit_a],
        &["--strategy=recursive", &commit_a],
        &["-X", "theirs", &commit_a],
        &["--ff", &commit_a],
        &["--allow-empty", &commit_a],
        &["--skip"],
        &["--quit"],
        &["--", &commit_a],
        &["-x", "-x", &commit_a],
        &["-n", "--no-commit", &commit_a],
        &[&commit_a, &commit_b],
        &[&range],
    ];
    for args in bad_invocations {
        let res = client.call_git("cherry-pick", args, &repo.path).await?;
        assert_blocked(&res, &format!("unsafe cherry-pick args {args:?}"));
    }

    // Merge commit is rejected (both normally and at a shallow boundary where
    // `rev-list --parents` suppresses grafted parents).
    let merge_res = client
        .call_git("cherry-pick", &[&merge_commit], &repo.path)
        .await?;
    assert_blocked(&merge_res, "merge commit cherry-pick");

    let shallow_file = repo.path.join(".git").join("shallow");
    std::fs::write(&shallow_file, format!("{merge_commit}\n"))?;
    let shallow_merge_res = client
        .call_git("cherry-pick", &[&merge_commit], &repo.path)
        .await?;
    assert_blocked(
        &shallow_merge_res,
        "shallow-boundary merge commit cherry-pick",
    );
    std::fs::remove_file(&shallow_file)?;
    assert_eq!(
        repo.text(&["status", "--porcelain=v1", "--untracked-files=all"])
            .await?,
        "",
        "shallow merge rejection must leave index and working tree clean"
    );

    // Controls without active CHERRY_PICK_HEAD are rejected.
    for control in ["--continue", "--abort"] {
        let res = client
            .call_git("cherry-pick", &[control], &repo.path)
            .await?;
        assert_blocked(&res, &format!("cherry-pick {control} without active state"));
    }

    // Dirty tree (untracked file) is rejected.
    let untracked = repo.path.join("dirty.txt");
    std::fs::write(&untracked, "dirty\n")?;
    let dirty_res = client
        .call_git("cherry-pick", &[&commit_a], &repo.path)
        .await?;
    assert_blocked(&dirty_res, "cherry-pick with dirty working tree");
    std::fs::remove_file(&untracked)?;

    // Active MERGE_HEAD blocks starting cherry-pick.
    let merge_head = repo.path.join(".git").join("MERGE_HEAD");
    std::fs::write(&merge_head, format!("{commit_a}\n"))?;
    let active_merge = client
        .call_git("cherry-pick", &[&commit_a], &repo.path)
        .await?;
    assert_blocked(&active_merge, "cherry-pick during active MERGE_HEAD");
    std::fs::remove_file(&merge_head)?;

    // Multi-commit sequencer state blocks --continue and --abort.
    let cherry_head = repo.path.join(".git").join("CHERRY_PICK_HEAD");
    let sequencer_dir = repo.path.join(".git").join("sequencer");
    std::fs::write(&cherry_head, format!("{commit_a}\n"))?;
    std::fs::create_dir_all(&sequencer_dir)?;
    for control in ["--continue", "--abort"] {
        let res = client
            .call_git("cherry-pick", &[control], &repo.path)
            .await?;
        assert_blocked(&res, &format!("cherry-pick {control} with sequencer state"));
    }
    std::fs::remove_dir_all(&sequencer_dir)?;
    std::fs::remove_file(&cherry_head)?;

    // Protected default branch `main` is rejected.
    repo.git(&["switch", "main"]).await?;
    let on_main = client
        .call_git("cherry-pick", &[&commit_a], &repo.path)
        .await?;
    assert_blocked(&on_main, "cherry-pick on main");

    // Detached HEAD is rejected.
    repo.git(&["checkout", "--detach", "HEAD"]).await?;
    let detached = client
        .call_git("cherry-pick", &[&commit_a], &repo.path)
        .await?;
    assert_blocked(&detached, "cherry-pick on detached HEAD");

    repo.git(&["switch", "task"]).await?;
    assert_eq!(
        repo.refs().await?,
        refs_before,
        "rejected calls must not mutate refs"
    );
    client.close().await
}
