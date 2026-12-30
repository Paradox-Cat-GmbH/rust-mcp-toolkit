//! Fast end-to-end coverage for the real git-mcp branch-setup, stash, and pull handlers.

use crate::common::{GitMcpClient, TempRepository, TestResult, assert_blocked};
use std::{fs, path::PathBuf};
use test_support::process::{output_text, write_executable_script};
use tokio::process::Command;

const GIT_PULL_SHIM: &str = r#"#!/bin/sh
set -e
real_git=/usr/bin/git
repo=''
if [ "$1" = -C ]; then repo=$2; shift 2; fi
if [ "$1" = pull ] && [ -n "$repo" ]; then
    sub=$1; shift
    { printf '%s' "$sub"; for a in "$@"; do printf ' <%s>' "$a"; done; printf '\n'; } >> "${MCP_GIT_SHIM_LOG:?}"
    branch=$("$real_git" -C "$repo" branch --show-current)
    remote=$("$real_git" -C "$repo" config --local --get "branch.${branch}.remote" 2>/dev/null || true)
    if [ -n "$remote" ]; then
        route=$("$real_git" -C "$repo" config --local --get "remote.${remote}.testRoute" 2>/dev/null || true)
        src=$("$real_git" -C "$repo" config --local --get "remote.${remote}.url" 2>/dev/null || true)
        if [ -n "$route" ] && [ -n "$src" ]; then
            exec "$real_git" -C "$repo" -c protocol.file.allow=always -c "url.file://${route}.insteadOf=${src}" "$sub" "$@"
        fi
    fi
    exec "$real_git" -C "$repo" "$sub" "$@"
fi
if [ -n "$repo" ]; then exec "$real_git" -C "$repo" "$@"; fi
exec "$real_git" "$@"
"#;

struct GitPullShim {
    _dir: tempfile::TempDir,
    dir_path: PathBuf,
    log_path: PathBuf,
}

impl GitPullShim {
    fn new() -> std::io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let dir_path = dir.path().to_path_buf();
        write_executable_script(&dir_path.join("git"), GIT_PULL_SHIM);
        Ok(Self {
            log_path: dir_path.join("transfers.log"),
            dir_path,
            _dir: dir,
        })
    }

    fn read_transfers(&self) -> String {
        fs::read_to_string(&self.log_path).unwrap_or_default()
    }
}

// Requirement: (GITMCP-001) | specs/git-mcp/spec.md#requirement-gitmcp-001-read-only-command-allowlist-and-alias-rejection
// Read-only status can report branch information without a write gate.
// Scenario: (GITMCP-001-a) | specs/git-mcp/spec.md#scenario-read-only-command-runs-without-a-gate
// The exact `log --oneline --all` request runs on the read-only server and returns the fixture commit.
// Scenario: (GITMCP-001-e) | specs/git-mcp/spec.md#scenario-status-branch-reporting-is-read-only
// Real Git returns branch and untracked-file information in short status.
// Requirement: (GITMCP-005) | specs/git-mcp/spec.md#requirement-gitmcp-005-globally-blocked-arguments
// The status exception does not allow branch creation or other dangerous flags.
// Scenario: (GITMCP-005-c) | specs/git-mcp/spec.md#scenario-status-branch-exception-is-command-specific
// Other commands still reject --branch and status still rejects destructive flags.
// Proves: the exact read-only log request and branch reporting work through MCP without weakening mutation guards.
// Flow: initialize and commit a real repository, create an untracked file, start the production stdio server, call `log --oneline --all` and short branch status, reject dangerous argument combinations, confirm the branch is unchanged, and close the client.
#[tokio::test]
async fn real_git_mcp_allows_status_branch_reporting() -> TestResult<()> {
    let repo = TempRepository::new()?;
    repo.init_with_identity("main").await?;
    repo.commit("tracked.txt", "committed fixture\n", "initial")
        .await?;
    fs::write(repo.path.join("untracked.txt"), "fixture\n")?;

    let client = GitMcpClient::start(&[]).await?;
    assert!(
        client
            .ok("log", &["--oneline", "--all"], &repo.path)
            .await
            .output
            .concat()
            .contains("initial")
    );
    let status = client
        .ok("status", &["--short", "--branch"], &repo.path)
        .await;
    assert!(
        status
            .output
            .iter()
            .any(|l| l.starts_with("## ") && l.contains("main"))
    );
    assert!(
        status
            .output
            .concat()
            .lines()
            .any(|l| l == "?? untracked.txt")
    );

    for (cmd, args) in [
        ("log", &["--branch"][..]),
        ("branch", &["--branch", "unexpected"]),
        ("status", &["--branch", "--force"]),
        ("status", &["--branch", "--discard-changes"]),
    ] {
        assert_blocked(&client.call(cmd, args, &repo.path).await, "Blocked");
    }
    assert!(
        client
            .ok("status", &["--short", "--branch"], &repo.path)
            .await
            .output
            .iter()
            .any(|l| l.contains("main"))
    );
    client.close().await
}

// Requirement: (GITS-003) | specs/git-support/spec.md#requirement-gits-003-explicit-host-remote-or-origin-parsing
// Configured origins in the supported HTTPS, scp-style SSH, and `ssh://` forms resolve to the same explicit repository identity.
// Scenario: (GITS-003-a) | specs/git-support/spec.md#scenario-supported-url-forms-parse-to-their-explicit-host
// The same allow-listed local branch-creation operation succeeds with HTTPS, `git@HOST:path`, and `ssh://` origins.
// Proves: all supported origin URL forms authorize the same explicit host identity without requiring a transfer.
// Flow: create a local repository with an origin, start production git-mcp with the matching shorthand allow-list, replace the origin with each supported URL form and call local branch creation through MCP, then close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_accepts_supported_origin_url_forms_through_write_gate() -> TestResult<()> {
    let repo =
        TempRepository::init_with_remote("https://github.com/example/stash-applier.git").await?;
    repo.commit("value.txt", "fixture\n", "initial").await?;
    let client = GitMcpClient::start(&["--write", "--allow-repo", "example/stash-applier"]).await?;
    for (url, branch) in [
        (
            "https://user@github.com/example/stash-applier.git/",
            "origin-https",
        ),
        ("git@github.com:example/stash-applier.git", "origin-scp-ssh"),
        (
            "ssh://git@github.com/example/stash-applier.git",
            "origin-ssh-url",
        ),
    ] {
        repo.git(&["remote", "set-url", "origin", url]).await?;
        client.ok("switch", &["--create", branch], &repo.path).await;
    }
    client.close().await
}

// Requirement: (GITS-002) | specs/git-support/spec.md#requirement-gits-002-allow-list-parsing
// Startup reports malformed allow-list values with the canonical value-bearing diagnostic.
// Scenario: (GITS-002-e) | specs/git-support/spec.md#scenario-the-allow-list-normalizes-at-startup
// A malformed startup value fails with the exact `invalid --allow-repo value: <value>` expression.
// Proves: the production binary rejects a known malformed value without replacing the canonical diagnostic with a generic startup error.
// Flow: start production git-mcp with the non-secret malformed value `owner`, assert startup fails and the exact canonical diagnostic includes that value, then release the fixture directory.
#[tokio::test]
async fn real_git_mcp_reports_canonical_malformed_allow_repo_value() -> TestResult<()> {
    let dir = TempRepository::new()?;
    let out = Command::new(env!("CARGO_BIN_EXE_git-mcp"))
        .args([
            "--write",
            "--allow-repo",
            "owner",
            "--timeout-seconds",
            "30",
        ])
        .current_dir(&dir.path)
        .output()
        .await?;
    assert!(!out.status.success());
    assert!(output_text(&out).contains("invalid --allow-repo value: owner"));
    Ok(())
}

// Requirement: (GITMCP-004) | specs/git-mcp/spec.md#requirement-gitmcp-004-constrained-stash-operations
// captures the prescribed branch setup stash
// Scenario: (GITMCP-004-a) | specs/git-mcp/spec.md#scenario-the-exact-branch-setup-stash-push-runs
// captures the prescribed branch setup stash
// Scenario: (GITMCP-004-c) | specs/git-mcp/spec.md#scenario-latest-stash-apply-with-index-runs
// restores the latest stash with its index
// Requirement: (GITMCP-003) | specs/git-mcp/spec.md#requirement-gitmcp-003-constrained-branch-setup-and-clean-main-fast-forward-pull
// creates the requested safe branch
// Scenario: (GITMCP-003-a) | specs/git-mcp/spec.md#scenario-branch-creation-with-write-runs
// creates the requested safe branch
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// exercises the default stdio boundary
// Requirement: (GITMCP-005) | specs/git-mcp/spec.md#requirement-gitmcp-005-globally-blocked-arguments
// Branch setup cannot discard existing workspace changes.
// Scenario: (GITMCP-005-a) | specs/git-mcp/spec.md#scenario-branch-discard-changes-forms-are-blocked
// Switch and checkout branch creation reject --discard-changes before execution.
// Proves: constrained stash push and apply with branch setup run correctly over stdio with the write gate
// Flow: start git-mcp --write --allow-repo example/stash-applier over stdio; branch setups with the tested --discard-changes forms return safety errors, safe branch creation runs, then the exact stash push vector captures the tracked/staged/untracked state and the exact no-reference stash apply --index form restores everything
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_pushes_and_applies_stash_in_allowed_repository() -> TestResult<()> {
    let repo =
        TempRepository::init_with_remote("https://github.com/example/stash-applier.git").await?;
    repo.commit("value.txt", "v1\n", "v1").await?;
    let tracked = repo.path.join("value.txt");
    let untracked = repo.path.join("new.txt");
    fs::write(&tracked, "v2\n")?;
    repo.git(&["add", "--", "value.txt"]).await?;
    assert_eq!(repo.text(&["show", ":value.txt"]).await?, "v2");
    fs::write(&tracked, "v3\n")?;
    fs::write(&untracked, "new\n")?;

    let client = GitMcpClient::start(&["--write", "--allow-repo", "example/stash-applier"]).await?;
    for (cmd, args) in [
        ("switch", &["-c", "discard-switch", "--discard-changes"][..]),
        ("checkout", &["-b", "discard-checkout", "--discard-changes"]),
    ] {
        assert_blocked(&client.call(cmd, args, &repo.path).await, "discard-changes");
    }
    client
        .ok("switch", &["--create", "safe-branch"], &repo.path)
        .await;

    let pushed = client
        .ok(
            "stash",
            &[
                "push",
                "--include-untracked",
                "--message",
                "opencode-branch-setup",
            ],
            &repo.path,
        )
        .await;
    assert!(pushed.error.is_none());
    assert_eq!(fs::read_to_string(&tracked)?, "v1\n");
    assert!(!untracked.exists() && repo.text(&["show", ":value.txt"]).await? == "v1");

    let applied = client.ok("stash", &["apply", "--index"], &repo.path).await;
    assert!(applied.error.is_none());
    assert_eq!(fs::read_to_string(&tracked)?, "v3\n");
    assert_eq!(fs::read_to_string(&untracked)?, "new\n");
    assert_eq!(repo.text(&["show", ":value.txt"]).await?, "v2");
    client.close().await
}

// Requirement: (GITMCP-003) | specs/git-mcp/spec.md#requirement-gitmcp-003-constrained-branch-setup-and-clean-main-fast-forward-pull
// fast-forwards only the approved clean main
// Scenario: (GITMCP-003-d) | specs/git-mcp/spec.md#scenario-pull-requires-exact-flags-clean-state-main-branch-and-an-allowed-remote
// fast-forwards only the approved clean main
// Scenario: (GITMCP-003-f) | specs/git-mcp/spec.md#scenario-untracked-working-directory-blocks-pull
// refuses pull with untracked changes
// Scenario: (GITMCP-003-h) | specs/git-mcp/spec.md#scenario-unallowlisted-main-remote-blocks-pull
// rejects an unapproved main remote
// Requirement: (GITMCP-002) | specs/git-mcp/spec.md#requirement-gitmcp-002-write-operations-and-the-allow-repo-transfer-gate
// rejects unsafe fetch forms
// Scenario: (GITMCP-002-h) | specs/git-mcp/spec.md#scenario-selected-fetch-options-and-refspecs-are-blocked
// rejects unsafe fetch forms
// Scenario: (GITMCP-002-m) | specs/git-mcp/spec.md#scenario-unallowlisted-fetch-remote-is-blocked
// `fetch upstream` is rejected when its configured fetch URL is outside the allow-list.
// Scenario: (GITMCP-002-d) | specs/git-mcp/spec.md#scenario-raw-url-push-targets-are-blocked
// rejects raw URL transfer targets
// Scenario: (GITMCP-002-e) | specs/git-mcp/spec.md#scenario-unallowlisted-push-urls-are-blocked
// An origin pushurl outside the allow-list blocks the push.
// Scenario: (GITMCP-002-f) | specs/git-mcp/spec.md#scenario-configured-remote-outside-allow-list-url-is-blocked
// An additional origin URL outside the allow-list blocks the push.
// Scenario: (GITMCP-002-g) | specs/git-mcp/spec.md#scenario-ambiguous-destinations-are-blocked
// rejects multiple effective destinations
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// exercises the default stdio boundary
// Requirement: (GITS-002) | specs/git-support/spec.md#requirement-gits-002-allow-list-parsing
// Valid repeatable shorthand allow-list values are normalized and accepted at startup.
// Scenario: (GITS-002-e) | specs/git-support/spec.md#scenario-the-allow-list-normalizes-at-startup
// Both valid repeated values are recognized, including the second identity used to prove an ambiguous destination.
// Proves: constrained pull fast-forwards clean main and rejects unsafe fetch and push forms, including unallowlisted configured transfer destinations, over stdio; both valid repeated shorthand allow-list values are accepted.
// Flow: start git-mcp --write with --allow-repo example/pull-repo and --allow-repo example/ambiguous-push-repo over stdio; selected blocked fetch forms are rejected without touching the tree; pull --ff-only fast-forwards a clean main to v2; an unallowlisted branch.main.remote blocks pull; push and fetch to an unallowlisted configured upstream, a raw URL push target, an unapproved pushurl, and an additional outside-allow-list origin URL are blocked; replacing that outside URL with a second allow-listed URL proves both configured destinations match the repeated allow-list values but remain ambiguous; an untracked working-tree change blocks pull.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_git_mcp_pulls_clean_main_before_branch_setup() -> TestResult<()> {
    let remote = TempRepository::new()?;
    remote.git(&["init", "--bare"]).await?;
    let remote_path = remote.path.to_string_lossy().into_owned();

    let seed = TempRepository::init_with_remote(&remote_path).await?;
    seed.commit("value.txt", "v1\n", "v1").await?;
    seed.git(&["push", "origin", "main"]).await?;
    seed.commit("value.txt", "v2\n", "v2").await?;
    seed.git(&["push", "origin", "main"]).await?;
    remote
        .git(&["symbolic-ref", "HEAD", "refs/heads/main"])
        .await?;

    let repo = TempRepository::new()?;
    repo.git(&["clone", &remote_path, "."]).await?;
    repo.git(&["reset", "--hard", "HEAD~1"]).await?;
    let fake_origin = "https://github.com/example/pull-repo.git";
    repo.git(&["remote", "set-url", "origin", fake_origin])
        .await?;
    repo.git(&["config", "--local", "remote.origin.testRoute", &remote_path])
        .await?;
    assert_eq!(fs::read_to_string(repo.path.join("value.txt"))?, "v1\n");

    let shim = GitPullShim::new()?;
    let shim_path = format!("{}:/usr/bin:/bin", shim.dir_path.display());
    let client = GitMcpClient::start_with_env(
        &[
            "--write",
            "--allow-repo",
            "example/pull-repo",
            "--allow-repo",
            "example/ambiguous-push-repo",
        ],
        &[
            ("PATH", &shim_path),
            ("MCP_GIT_SHIM_LOG", shim.log_path.to_str().unwrap()),
        ],
        None,
    )
    .await?;

    for args in [
        ["origin", "+main:topic"],
        ["origin", "-p"],
        ["origin", "-pt"],
        ["origin", "--prune-tags"],
        ["origin", "--prune-tags=refs/tags/*"],
    ] {
        assert_blocked(
            &client.call("fetch", &args, &repo.path).await,
            "Blocked git fetch",
        );
    }
    assert_eq!(fs::read_to_string(repo.path.join("value.txt"))?, "v1\n");

    assert!(
        client
            .ok("pull", &["--ff-only"], &repo.path)
            .await
            .error
            .is_none()
    );
    assert_eq!(fs::read_to_string(repo.path.join("value.txt"))?, "v2\n");
    assert_eq!(shim.read_transfers(), "pull <--ff-only>\n");

    repo.git(&[
        "remote",
        "add",
        "upstream",
        "https://github.com/example/unapproved-pull-repo.git",
    ])
    .await?;
    repo.git(&["config", "--local", "branch.main.remote", "upstream"])
        .await?;
    repo.git(&["config", "--local", "branch.main.merge", "refs/heads/main"])
        .await?;
    assert_blocked(
        &client.call("pull", &["--ff-only"], &repo.path).await,
        "outside allowed repository",
    );

    repo.git(&["config", "--local", "branch.main.remote", "origin"])
        .await?;
    let res = client.call("push", &["upstream", "main"], &repo.path).await;
    assert_blocked(&res, "outside allowed repository");
    assert_blocked(&res, "configured remote upstream");
    assert_blocked(
        &client.call("fetch", &["upstream"], &repo.path).await,
        "outside allowed repository",
    );
    assert_blocked(
        &client
            .call("push", &[fake_origin, "main"], &repo.path)
            .await,
        "configured remote name",
    );

    repo.git(&[
        "config",
        "--local",
        "remote.origin.pushurl",
        "https://github.com/example/unapproved-pushurl.git",
    ])
    .await?;
    let res = client.call("push", &["origin", "main"], &repo.path).await;
    assert_blocked(&res, "outside allowed repository");
    assert_blocked(&res, "configured remote origin");

    repo.git(&["config", "--local", "--unset-all", "remote.origin.pushurl"])
        .await?;
    repo.git(&[
        "config",
        "--local",
        "--add",
        "remote.origin.url",
        "https://github.com/example/unapproved-multiple.git",
    ])
    .await?;
    assert_blocked(
        &client.call("push", &["origin", "main"], &repo.path).await,
        "outside allowed repository",
    );

    repo.git(&["config", "--local", "--unset-all", "remote.origin.url"])
        .await?;
    repo.git(&[
        "config",
        "--local",
        "--add",
        "remote.origin.url",
        fake_origin,
    ])
    .await?;
    repo.git(&[
        "config",
        "--local",
        "--add",
        "remote.origin.url",
        "https://github.com/example/ambiguous-push-repo.git",
    ])
    .await?;
    let res = client.call("push", &["origin", "main"], &repo.path).await;
    assert_blocked(&res, "ambiguous destinations");
    assert_blocked(&res, "configured remote origin");

    fs::write(repo.path.join("untracked.txt"), "blocked\n")?;
    assert_blocked(
        &client.call("pull", &["--ff-only"], &repo.path).await,
        "working directory must be clean",
    );
    client.close().await
}
