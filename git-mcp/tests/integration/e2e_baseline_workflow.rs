//! Production-boundary coverage for earlier-commit baseline benchmarking workflows.

use crate::common::{GitMcpClient, TempRepository, TestResult, assert_blocked};
use std::fs;

const ALLOWED: &str = "example.invalid/example/baseline-benchmarking";
const REMOTE_URL: &str = "https://example.invalid/example/baseline-benchmarking.git";
const BLOCKED_URL: &str = "https://foreign.invalid/elsewhere/not-allowed.git";

async fn init_baseline_repo(remote: &str) -> TestResult<TempRepository> {
    let repo = TempRepository::init_with_remote(remote).await?;
    repo.commit("app.txt", "baseline-v1\n", "Initial commit")
        .await?;
    repo.commit("config.txt", "default=1\n", "Add config")
        .await?;
    Ok(repo)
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
    let repo = init_baseline_repo(REMOTE_URL).await?;
    let earlier_sha = repo.head().await?;

    repo.git(&["switch", "-c", "bench-source", "main"]).await?;
    fs::write(repo.path.join("app.txt"), "baseline-v1\nbench-hook\n")?;
    fs::write(repo.path.join("config.txt"), "default=1\nbench=1\n")?;
    repo.git(&["add", "--", "app.txt", "config.txt"]).await?;
    repo.git(&["commit", "--no-verify", "-m", "Add benchmark harness"])
        .await?;
    let bench_sha = repo.head().await?;

    let feature = "task/ABPI-0-peak-heap-memory-optimization";
    repo.git(&["switch", "-c", feature, "main"]).await?;
    let feature_sha = repo
        .commit("opt.txt", "optimized-heap\n", "Peak heap optimization")
        .await?;
    assert_eq!(repo.text(&["status", "--short"]).await?, "");

    let client = GitMcpClient::start(&["--write", "--allow-repo", ALLOWED]).await?;
    client
        .ok(
            "checkout",
            &["-b", "tmp/baseline-test", &earlier_sha],
            &repo.path,
        )
        .await;
    assert_eq!(
        repo.text(&["branch", "--show-current"]).await?,
        "tmp/baseline-test"
    );
    assert_eq!(repo.head().await?, earlier_sha);

    client
        .ok("cherry-pick", &["-n", &bench_sha], &repo.path)
        .await;
    assert_eq!(repo.head().await?, earlier_sha);
    assert!(!repo.text(&["status", "--short"]).await?.is_empty());

    fs::write(repo.path.join("config.txt"), "default=1\nbench=dirty\n")?;
    client
        .ok(
            "restore",
            &["--staged", "--worktree", "--", "config.txt"],
            &repo.path,
        )
        .await;
    assert_eq!(
        fs::read_to_string(repo.path.join("config.txt"))?,
        "default=1\n"
    );
    assert!(repo.text(&["status", "--short"]).await?.contains("app.txt"));

    client
        .ok("restore", &["--staged", "--worktree", "."], &repo.path)
        .await;
    assert_eq!(repo.text(&["status", "--short"]).await?, "");
    assert_eq!(repo.head().await?, earlier_sha);

    client.ok("switch", &[feature], &repo.path).await;
    assert_eq!(repo.text(&["branch", "--show-current"]).await?, feature);
    assert_eq!(repo.head().await?, feature_sha);
    client
        .ok("checkout", &["tmp/baseline-test"], &repo.path)
        .await;
    assert_eq!(
        repo.text(&["branch", "--show-current"]).await?,
        "tmp/baseline-test"
    );
    client.ok("switch", &[feature], &repo.path).await;

    client
        .ok("branch", &["-d", "tmp/baseline-test"], &repo.path)
        .await;
    let refs = repo.refs().await?;
    assert!(
        !refs.contains("refs/heads/tmp/baseline-test")
            && refs.contains(&format!("refs/heads/{feature} {feature_sha}"))
    );
    client.close().await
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
    let repo = init_baseline_repo(REMOTE_URL).await?;
    let main_sha = repo.head().await?;
    for args in [
        &["branch", "master", main_sha.as_str()][..],
        &["branch", "merged-tmp", main_sha.as_str()],
        &[
            "update-ref",
            "refs/remotes/origin/remote-only",
            main_sha.as_str(),
        ],
        &["tag", "v1.0", main_sha.as_str()],
    ] {
        repo.git(args).await?;
    }
    repo.git(&["switch", "-c", "unmerged-tmp", "main"]).await?;
    let unmerged_sha = repo
        .commit("unmerged.txt", "only-here\n", "Unmerged commit")
        .await?;
    repo.git(&["switch", "-c", "feature", "main"]).await?;
    let feature_sha = repo
        .commit("feature.txt", "feature\n", "Feature commit")
        .await?;

    let blocked = init_baseline_repo(BLOCKED_URL).await?;
    blocked.git(&["switch", "-c", "feature"]).await?;
    blocked.git(&["branch", "other", "main"]).await?;

    let (ro, wr) = tokio::try_join!(
        GitMcpClient::start(&[]),
        GitMcpClient::start(&["--write", "--allow-repo", ALLOWED])
    )?;
    for (cmd, args) in [
        ("switch", &["main"][..]),
        ("checkout", &["main"]),
        ("restore", &["--staged", "--worktree", "."]),
        ("branch", &["-d", "merged-tmp"]),
    ] {
        assert_blocked(
            &ro.call(cmd, args, &repo.path).await,
            "server was not started with --write",
        );
    }
    ro.ok("branch", &["--show-current"], &repo.path).await;
    ro.ok("branch", &["-a"], &repo.path).await;

    for (cmd, args) in [
        ("switch", &["other"][..]),
        ("checkout", &["other"]),
        ("restore", &["--staged", "--worktree", "."]),
        ("branch", &["-d", "other"]),
    ] {
        assert_blocked(
            &wr.call(cmd, args, &blocked.path).await,
            "outside allowed repository",
        );
    }

    let refs_before = repo.refs().await?;
    for (cmd, args) in [
        ("switch", &["does-not-exist"][..]),
        ("checkout", &["does-not-exist"]),
        ("switch", &["remote-only"]),
        ("checkout", &["remote-only"]),
        ("switch", &[main_sha.as_str()]),
        ("checkout", &[main_sha.as_str()]),
        ("switch", &["v1.0"]),
        ("switch", &["HEAD"]),
        ("switch", &["@{-1}"]),
        ("switch", &["refs/heads/main"]),
        ("switch", &["--force", "main"]),
        ("checkout", &["-f", "main"]),
        ("switch", &["main", "--", "app.txt"]),
        ("checkout", &["main", "--"]),
    ] {
        assert_blocked(&wr.call(cmd, args, &repo.path).await, "Blocked git");
    }
    assert_eq!(repo.refs().await?, refs_before);

    fs::write(repo.path.join("app.txt"), "dirty\n")?;
    for cmd in ["switch", "checkout"] {
        assert_blocked(
            &wr.call(cmd, &["main"], &repo.path).await,
            "working directory must be clean",
        );
    }
    repo.git(&["add", "--", "app.txt"]).await?;
    for cmd in ["switch", "checkout"] {
        assert_blocked(
            &wr.call(cmd, &["main"], &repo.path).await,
            "working directory must be clean",
        );
    }
    wr.ok("restore", &["--staged", "--worktree", "."], &repo.path)
        .await;
    fs::write(repo.path.join("untracked.tmp"), "temp\n")?;
    for cmd in ["switch", "checkout"] {
        assert_blocked(
            &wr.call(cmd, &["main"], &repo.path).await,
            "working directory must be clean",
        );
    }
    fs::remove_file(repo.path.join("untracked.tmp"))?;

    fs::write(repo.path.join("app.txt"), "keep-me\n")?;
    for args in [
        &[][..],
        &["--staged", "."],
        &["--worktree", "."],
        &["--staged", "--worktree"],
        &["--staged", "--staged", "--worktree", "."],
        &["--staged", "--worktree", "--source=HEAD", "."],
        &["--staged", "--worktree", "-s", "HEAD", "."],
        &["--staged", "--worktree", "--ours", "."],
        &["--staged", "--worktree", "../outside"],
        &["--staged", "--worktree", "--", "dir/../../outside"],
        &["--staged", "--worktree", "/etc/passwd"],
        &["--staged", "--worktree", ":/"],
        &["--staged", "--worktree", ":(top)app.txt"],
        &["--staged", "--worktree", "--", "-dash"],
    ] {
        assert_blocked(
            &wr.call("restore", args, &repo.path).await,
            "Blocked git restore",
        );
    }
    assert_eq!(fs::read_to_string(repo.path.join("app.txt"))?, "keep-me\n");
    wr.ok("restore", &["--staged", "--worktree", "."], &repo.path)
        .await;

    for protected in ["main", "master"] {
        repo.git(&["switch", protected]).await?;
        fs::write(repo.path.join("app.txt"), "protected-edit\n")?;
        assert_blocked(
            &wr.call("restore", &["--staged", "--worktree", "."], &repo.path)
                .await,
            "protected default branches",
        );
        assert_eq!(
            fs::read_to_string(repo.path.join("app.txt"))?,
            "protected-edit\n"
        );
        repo.git(&["checkout", "--", "app.txt"]).await?;
    }
    repo.git(&["switch", "--detach", &feature_sha]).await?;
    fs::write(repo.path.join("app.txt"), "detached-edit\n")?;
    assert_blocked(
        &wr.call("restore", &["--staged", "--worktree", "."], &repo.path)
            .await,
        "HEAD is detached",
    );
    repo.git(&["checkout", "--", "app.txt"]).await?;
    repo.git(&["switch", "feature"]).await?;

    let git_dir = repo.path.join(".git");
    for (marker, is_dir) in [
        ("CHERRY_PICK_HEAD", false),
        ("MERGE_HEAD", false),
        ("rebase-merge", true),
        ("sequencer", true),
    ] {
        let p = git_dir.join(marker);
        if is_dir {
            fs::create_dir(&p)?;
        } else {
            fs::write(&p, format!("{feature_sha}\n"))?;
        }
        for (cmd, args) in [
            ("switch", &["main"][..]),
            ("checkout", &["main"]),
            ("restore", &["--staged", "--worktree", "."]),
            ("branch", &["-d", "merged-tmp"]),
        ] {
            assert_blocked(&wr.call(cmd, args, &repo.path).await, "in progress");
        }
        if is_dir {
            fs::remove_dir_all(&p)?;
        } else {
            fs::remove_file(&p)?;
        }
    }

    for args in [
        &["-d", "main"][..],
        &["-d", "master"],
        &["-d", "feature"],
        &["-d", "does-not-exist"],
        &["-d", "remote-only"],
        &["-D", "merged-tmp"],
        &["--delete", "merged-tmp"],
        &["-df", "merged-tmp"],
        &["-d", "merged-tmp", "unmerged-tmp"],
    ] {
        assert_blocked(&wr.call("branch", args, &repo.path).await, "Blocked");
    }
    assert!(
        !wr.call("branch", &["-d", "unmerged-tmp"], &repo.path)
            .await
            .is_success()
    );
    assert!(
        repo.refs()
            .await?
            .contains(&format!("refs/heads/unmerged-tmp {unmerged_sha}"))
    );
    ro.close().await?;
    wr.close().await
}
