//! Production-boundary coverage for constrained single-commit `cherry-pick`.

use crate::common::{GitMcpClient, TempRepository, TestResult, assert_blocked};
use std::{fs, path::Path};
use test_support::process::write_executable_script;

const ALLOWED: &str = "example.invalid/example/cherry-pick-workflows";
const REMOTE_URL: &str = "https://example.invalid/example/cherry-pick-workflows.git";
const BLOCKED_URL: &str = "https://foreign.invalid/elsewhere/not-allowed.git";

async fn init_cp_repo(remote: &str) -> TestResult<TempRepository> {
    let repo = TempRepository::init_with_remote(remote).await?;
    repo.commit("base.txt", "line1\nline2\n", "Initial commit")
        .await?;
    Ok(repo)
}

fn install_failing_hooks(repo: &Path, marker: &Path) {
    let hooks = repo.join(".git/hooks");
    for hook in ["pre-commit", "prepare-commit-msg", "commit-msg"] {
        write_executable_script(
            &hooks.join(hook),
            format!("#!/bin/sh\necho triggered > {}\nexit 1\n", marker.display()),
        );
    }
}

// Requirement: (GITMCP-011) | specs/git-mcp/spec.md#requirement-gitmcp-011-constrained-single-commit-cherry-pick
// Constrained single-commit cherry-pick applies non-merge commits non-interactively with optional provenance and no-commit staging.
// Scenario: (GITMCP-011-a) | specs/git-mcp/spec.md#scenario-clean-single-commit-cherry-pick-applies-with-optional-x-and-no-commit
// Plain cherry-pick, -x provenance, and --no-commit/-n all succeed through MCP without triggering configured Git hooks.
// Proves: clean single-commit cherry-pick applies via ort without running hooks, -x records provenance, and --no-commit stages without committing.
// Flow: Create an authorized repository with failing hooks, commit three non-conflicting commits on a source branch, switch to a task branch, invoke plain cherry-pick, cherry-pick -x, and cherry-pick --no-commit through MCP, assert history/provenance/staged diff and untouched hook marker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_cherry_picks_single_commit_with_provenance_and_no_commit() -> TestResult<()> {
    let repo = init_cp_repo(REMOTE_URL).await?;
    let hook_marker = repo.path.join(".git/hook-triggered");
    repo.git(&["switch", "-c", "source"]).await?;
    let c1 = repo
        .commit("one.txt", "first change\n", "Add one.txt")
        .await?;
    let c2 = repo
        .commit("two.txt", "second change\n", "Add two.txt")
        .await?;
    let c3 = repo
        .commit("three.txt", "third change\n", "Add three.txt")
        .await?;
    repo.git(&["switch", "-c", "task", "main"]).await?;
    install_failing_hooks(&repo.path, &hook_marker);

    let client = GitMcpClient::start(&["--write", "--allow-repo", ALLOWED]).await?;
    client.ok("cherry-pick", &[&c1], &repo.path).await;
    assert_eq!(
        fs::read_to_string(repo.path.join("one.txt"))?,
        "first change\n"
    );
    assert_eq!(
        repo.text(&["log", "-1", "--format=%s"]).await?,
        "Add one.txt"
    );
    assert!(!hook_marker.exists());

    client.ok("cherry-pick", &["-x", &c2], &repo.path).await;
    assert!(
        repo.text(&["log", "-1", "--format=%B"])
            .await?
            .contains(&format!("(cherry picked from commit {c2})"))
    );
    assert!(!hook_marker.exists());

    let head_before = repo.head().await?;
    client
        .ok("cherry-pick", &["--no-commit", &c3], &repo.path)
        .await;
    assert_eq!(repo.head().await?, head_before);
    assert_eq!(
        fs::read_to_string(repo.path.join("three.txt"))?,
        "third change\n"
    );
    assert_eq!(
        repo.text(&["diff", "--cached", "--name-only"]).await?,
        "three.txt"
    );
    assert!(!hook_marker.exists());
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
    let repo = init_cp_repo(REMOTE_URL).await?;
    let hook_marker = repo.path.join(".git/hook-triggered");
    repo.git(&["switch", "-c", "source"]).await?;
    let conflict_sha = repo
        .commit("base.txt", "source-line1\nline2\n", "Source edit")
        .await?;
    repo.git(&["switch", "-c", "task", "main"]).await?;
    let task_head = repo
        .commit("base.txt", "task-line1\nline2\n", "Task edit")
        .await?;
    install_failing_hooks(&repo.path, &hook_marker);

    let client = GitMcpClient::start(&["--write", "--allow-repo", ALLOWED]).await?;
    assert_ne!(
        client
            .call("cherry-pick", &[&conflict_sha], &repo.path)
            .await
            .exit_code,
        Some(0)
    );
    assert!(repo.path.join(".git/CHERRY_PICK_HEAD").exists());
    assert_blocked(
        &client
            .call("cherry-pick", &["--continue"], &repo.path)
            .await,
        "Blocked",
    );

    for (cmd, args) in [
        ("push", &["origin"][..]),
        ("commit", &["-m", "should-block"]),
        ("checkout", &["main"]),
        ("switch", &["main"]),
        ("pull", &["--ff-only"]),
        ("rebase", &["origin/main"]),
        ("reset", &["--mixed", "origin/main"]),
        ("cherry-pick", &[conflict_sha.as_str()]),
    ] {
        assert_blocked(&client.call(cmd, args, &repo.path).await, "Blocked");
    }

    client.ok("cherry-pick", &["--abort"], &repo.path).await;
    assert!(!repo.path.join(".git/CHERRY_PICK_HEAD").exists());
    assert_eq!(repo.head().await?, task_head);
    assert_eq!(
        fs::read_to_string(repo.path.join("base.txt"))?,
        "task-line1\nline2\n"
    );

    assert_ne!(
        client
            .call("cherry-pick", &[&conflict_sha], &repo.path)
            .await
            .exit_code,
        Some(0)
    );
    fs::write(repo.path.join("base.txt"), "resolved-line1\nline2\n")?;
    client.ok("add", &["base.txt"], &repo.path).await;
    client.ok("cherry-pick", &["--continue"], &repo.path).await;
    assert!(!repo.path.join(".git/CHERRY_PICK_HEAD").exists());
    assert_eq!(
        repo.text(&["log", "-1", "--format=%s"]).await?,
        "Source edit"
    );
    assert_eq!(
        fs::read_to_string(repo.path.join("base.txt"))?,
        "resolved-line1\nline2\n"
    );
    assert!(!hook_marker.exists());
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
    let repo = init_cp_repo(REMOTE_URL).await?;
    repo.git(&["switch", "-c", "source"]).await?;
    let a = repo.commit("a.txt", "a\n", "Commit A").await?;
    let b = repo.commit("b.txt", "b\n", "Commit B").await?;
    repo.git(&["switch", "-c", "merge-branch", "main"]).await?;
    repo.commit("m.txt", "m\n", "Commit M").await?;
    repo.git(&["merge", "--no-ff", "-m", "Merge source", "source"])
        .await?;
    let merge = repo.head().await?;
    repo.git(&["switch", "-c", "task", "main"]).await?;
    let refs_before = repo.refs().await?;

    let blocked_repo = init_cp_repo(BLOCKED_URL).await?;
    blocked_repo.git(&["switch", "-c", "source"]).await?;
    let blocked_sha = blocked_repo.commit("x.txt", "x\n", "Blocked").await?;
    blocked_repo.git(&["switch", "-c", "task", "main"]).await?;

    let (ro, client) = tokio::try_join!(
        GitMcpClient::start(&[]),
        GitMcpClient::start(&["--write", "--allow-repo", ALLOWED])
    )?;
    assert_blocked(&ro.call("cherry-pick", &[&a], &repo.path).await, "Blocked");
    assert_blocked(
        &client
            .call("cherry-pick", &[&blocked_sha], &blocked_repo.path)
            .await,
        "Blocked",
    );

    let range = format!("{a}..{b}");
    for args in [
        &[][..],
        &["--edit", &a],
        &["-m", "1", &merge],
        &["--gpg-sign", &a],
        &["-S", &a],
        &["--strategy=recursive", &a],
        &["-X", "theirs", &a],
        &["--ff", &a],
        &["--allow-empty", &a],
        &["--skip"],
        &["--quit"],
        &["--", &a],
        &["-x", "-x", &a],
        &["-n", "--no-commit", &a],
        &[&a, &b],
        &[&range],
        &[&merge],
        &["--continue"],
        &["--abort"],
    ] {
        assert_blocked(
            &client.call("cherry-pick", args, &repo.path).await,
            "Blocked",
        );
    }

    let shallow = repo.path.join(".git/shallow");
    fs::write(&shallow, format!("{merge}\n"))?;
    assert_blocked(
        &client.call("cherry-pick", &[&merge], &repo.path).await,
        "Blocked",
    );
    fs::remove_file(&shallow)?;
    assert_eq!(
        repo.text(&["status", "--porcelain=v1", "--untracked-files=all"])
            .await?,
        ""
    );

    fs::write(repo.path.join("dirty.txt"), "dirty\n")?;
    assert_blocked(
        &client.call("cherry-pick", &[&a], &repo.path).await,
        "Blocked",
    );
    fs::remove_file(repo.path.join("dirty.txt"))?;

    let merge_head = repo.path.join(".git/MERGE_HEAD");
    fs::write(&merge_head, format!("{a}\n"))?;
    assert_blocked(
        &client.call("cherry-pick", &[&a], &repo.path).await,
        "Blocked",
    );
    fs::remove_file(&merge_head)?;

    let (cp_head, seq) = (
        repo.path.join(".git/CHERRY_PICK_HEAD"),
        repo.path.join(".git/sequencer"),
    );
    fs::write(&cp_head, format!("{a}\n"))?;
    fs::create_dir_all(&seq)?;
    for ctrl in ["--continue", "--abort"] {
        assert_blocked(
            &client.call("cherry-pick", &[ctrl], &repo.path).await,
            "Blocked",
        );
    }
    fs::remove_dir_all(&seq)?;
    fs::remove_file(&cp_head)?;

    repo.git(&["switch", "main"]).await?;
    assert_blocked(
        &client.call("cherry-pick", &[&a], &repo.path).await,
        "Blocked",
    );
    repo.git(&["checkout", "--detach", "HEAD"]).await?;
    assert_blocked(
        &client.call("cherry-pick", &[&a], &repo.path).await,
        "Blocked",
    );
    repo.git(&["switch", "task"]).await?;
    assert_eq!(repo.refs().await?, refs_before);
    ro.close().await?;
    client.close().await
}
