//! End-to-end coverage for the production rm-mcp binary under the request-time model.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

use rmcp::model::CallToolRequestParams;
use serde_json::{Map, Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;
use test_support::{
    git::git_command,
    mcp::{self, Client},
    responses::{decode_structured, single_text},
};

const TIMEOUT: Duration = Duration::from_secs(30);
const CLEANUP: Duration = Duration::from_secs(5);
const ORIGIN: &str = "https://github.com/example/rm-mcp-repo.git";

fn run_git(repo: &Path, args: &[&str]) {
    let out = git_command(repo).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed ({}):\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_repo(dir: &Path, add_origin: bool) -> PathBuf {
    fs::create_dir(dir).unwrap();
    let repo = fs::canonicalize(dir).unwrap();
    run_git(&repo, &["init", "-q"]);
    fs::write(repo.join("value.txt"), "v1\n").unwrap();
    run_git(&repo, &["add", "--", "value.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "v1"]);
    if add_origin {
        run_git(&repo, &["remote", "add", "origin", ORIGIN]);
    }
    repo
}

fn add_worktree(repo: &Path, target: &Path) -> PathBuf {
    run_git(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            target.to_str().unwrap(),
        ],
    );
    fs::canonicalize(target).unwrap()
}

fn worktree_admin(worktree: &Path) -> PathBuf {
    let gitdir = fs::read_to_string(worktree.join(".git"))
        .unwrap()
        .strip_prefix("gitdir: ")
        .unwrap()
        .trim_end_matches('\n')
        .to_owned();
    let p = Path::new(&gitdir);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        worktree.join(p)
    }
}

async fn spawn_rm(cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Client {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_rm-mcp"));
    cmd.current_dir(cwd).args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    mcp::spawn_stdio(cmd).await.unwrap()
}

async fn spawn_allowed(cwd: &Path, repo: &str, env: &[(&str, &str)]) -> Client {
    spawn_rm(cwd, &["--allow-repo", repo, "--timeout-seconds", "30"], env).await
}

async fn spawn_allowed_with_home(cwd: &Path, repo: &str, home: &Path) -> Client {
    let xdg = home.join(".config");
    spawn_allowed(
        cwd,
        repo,
        &[
            ("HOME", home.to_str().unwrap()),
            ("XDG_CONFIG_HOME", xdg.to_str().unwrap()),
        ],
    )
    .await
}

async fn close(mut client: Client) {
    tokio::time::timeout(CLEANUP, client.close())
        .await
        .unwrap()
        .unwrap();
}

async fn remove_with_text(
    client: &Client,
    cwd: Option<&Path>,
    path: &str,
    dry_run: bool,
    request_id: Option<&str>,
) -> (Value, String) {
    let mut args = Map::from_iter([
        ("path".into(), json!(path)),
        ("recursive".into(), json!(false)),
        ("dry_run".into(), json!(dry_run)),
    ]);
    if let Some(cwd) = cwd {
        args.insert("cwd".into(), json!(cwd.to_string_lossy()));
    }
    if let Some(id) = request_id {
        args.insert("request_id".into(), json!(id));
    }
    let result = mcp::call_tool(client, "remove_path", Value::Object(args), TIMEOUT).await;
    let text = single_text(&result).to_owned();
    assert!(text.starts_with("success: "));
    (decode_structured(&result).unwrap(), text)
}

async fn remove(
    client: &Client,
    cwd: Option<&Path>,
    path: &str,
    dry_run: bool,
    request_id: Option<&str>,
) -> Value {
    remove_with_text(client, cwd, path, dry_run, request_id)
        .await
        .0
}

fn assert_gate_fails(resp: &Value, expected: &str, ctx: &str) {
    assert_eq!(resp["success"], false, "{ctx}: {resp:?}");
    let err = resp["error"].as_str().unwrap_or_default();
    assert!(
        err.contains(expected),
        "{ctx}: expected {expected:?} in {resp:?}"
    );
}

fn assert_null_approval(resp: &Value, ctx: &str) {
    for field in [
        "request_id",
        "request_expires_at_unix_ms",
        "request_expires_in_seconds",
    ] {
        assert!(resp[field].is_null(), "{ctx}: {field} should be null");
    }
}

async fn approve_and_remove(client: &Client, root: Option<&Path>, file_root: &Path, name: &str) {
    fs::write(file_root.join(name), "data").unwrap();
    let dry = remove(client, root, name, true, None).await;
    assert_eq!(dry["success"], true, "dry run failed: {dry:?}");
    let id = dry["request_id"].as_str().unwrap();
    let exec = remove(client, root, name, false, Some(id)).await;
    assert_eq!(exec["success"], true, "execute failed: {exec:?}");
    assert!(!file_root.join(name).exists(), "{name} should be removed");
}

async fn assert_worktree_rejected(client: &Client, root: &Path, expected: &str, ctx: &str) {
    let resp = remove(client, Some(root), "keep.txt", true, None).await;
    assert_gate_fails(&resp, expected, ctx);
    assert!(root.join("keep.txt").exists(), "{ctx}: target must survive");
}

async fn assert_origin_rejected(
    client: &Client,
    repo: &Path,
    expected: &str,
    forbidden: &[&str],
    ctx: &str,
) {
    let target = repo.join("target.txt");
    fs::write(&target, "must survive").unwrap();
    let (resp, text) = remove_with_text(client, Some(repo), "target.txt", true, None).await;
    assert_eq!(resp["success"], false, "{ctx}");
    assert_eq!(resp["action"], "error", "{ctx}");
    assert_eq!(resp["dry_run"], true, "{ctx}");
    assert!(resp["path"].is_null(), "{ctx}");
    assert_null_approval(&resp, ctx);
    let err = resp["error"].as_str().unwrap();
    assert!(err.contains(expected), "{ctx}: {err}");
    for secret in forbidden {
        assert!(
            !err.contains(secret) && !text.contains(secret),
            "{ctx}: disclosed {secret}"
        );
    }
    assert_eq!(fs::read_to_string(target).unwrap(), "must survive");
}

// Requirement: (RMMCP-001) | specs/rm-mcp/spec.md#requirement-rmmcp-001-per-request-sandbox-root-from-the-request-cwd
// confines removal to the request root
// Scenario: (RMMCP-001-a) | specs/rm-mcp/spec.md#scenario-the-request-cwd-is-the-only-removal-root
// confines removal to the request root
// Requirement: (RMMCP-005) | specs/rm-mcp/spec.md#requirement-rmmcp-005-explicit-recursion-and-missing-path-behavior
// removes a file without recursion
// Scenario: (RMMCP-005-a) | specs/rm-mcp/spec.md#scenario-non-recursive-removal-unlinks-a-file
// removes a file without recursion
// Scenario: (RMMCP-005-e) | specs/rm-mcp/spec.md#scenario-dry-runs-never-mutate
// A successful dry run leaves the existing target intact.
// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// authorizes the matching checkout
// Scenario: (RMMCP-009-a) | specs/rm-mcp/spec.md#scenario-matching-primary-checkout-authorizes-the-request
// authorizes the matching checkout
// Requirement: (RMMCP-002) | specs/rm-mcp/spec.md#requirement-rmmcp-002-mandatory-two-phase-approvals-with-bounded-issuance
// issues approval metadata without mutation
// Scenario: (RMMCP-002-a) | specs/rm-mcp/spec.md#scenario-successful-dry-run-issues-a-one-time-token
// issues approval metadata without mutation
// Scenario: (RMMCP-002-b) | specs/rm-mcp/spec.md#scenario-matching-execute-consumes-the-token-and-removes-the-target
// consumes approval and removes the file
// Scenario: (RMMCP-002-c) | specs/rm-mcp/spec.md#scenario-token-replay-is-rejected
// Replaying a consumed approval is rejected with fresh-dry-run guidance.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// exercises the default stdio boundary
// Requirement: (RMMCP-012) | specs/rm-mcp/spec.md#requirement-rmmcp-012-structured-response-envelope
// Readable YAML retains approval, execute and failure response semantics.
// Scenario: (RMMCP-012-a) | specs/rm-mcp/spec.md#scenario-approved-dry-run-returns-the-approval-metadata
// Approval includes the normalized path and expiry metadata.
// Scenario: (RMMCP-012-b) | specs/rm-mcp/spec.md#scenario-execute-success-returns-the-normalized-path
// Execute returns the path with false dry_run and null approval metadata.
// Scenario: (RMMCP-012-c) | specs/rm-mcp/spec.md#scenario-errors-carry-the-structured-shape
// Reusing a consumed approval returns a structured failure.
// Scenario: (RMMCP-012-d) | specs/rm-mcp/spec.md#scenario-readable-removal-responses
// Approval, execute and error envelopes contain indentation and physical newlines.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Removal success and failures use readable structured fields.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// Approval, execute and replay errors are readable YAML without a JSON wrapper.
// Requirement: (GITS-002) | specs/git-support/spec.md#requirement-gits-002-allow-list-parsing
// A GitHub shorthand allow-list value authorizes the matching explicit GitHub origin.
// Scenario: (GITS-002-a) | specs/git-support/spec.md#scenario-plain-shorthand-defaults-to-github-com
// The startup value `example/rm-mcp-repo` authorizes its matching GitHub repository.
// Requirement: (GITS-003) | specs/git-support/spec.md#requirement-gits-003-explicit-host-remote-or-origin-parsing
// An explicit HTTPS origin with a `.git` suffix resolves to its host-aware identity.
// Scenario: (GITS-003-a) | specs/git-support/spec.md#scenario-supported-url-forms-parse-to-their-explicit-host
// This test exercises the HTTPS `.git` form only; other supported URL forms are not tested here.
// Requirement: (GITS-004) | specs/git-support/spec.md#requirement-gits-004-single-owner-limitation
// A URL with one owner segment parses as a single-owner repository identity.
// Scenario: (GITS-004-a) | specs/git-support/spec.md#scenario-one-owner-segment-parses
// The matching origin has one owner segment between its host and repository name.
// Proves: the complete readable two-phase response contract for a non-recursive removal is confined to the canonicalized request cwd, and the shorthand allow-list value matches its explicit HTTPS `.git` origin.
// Flow: start rm-mcp with --allow-repo example/rm-mcp-repo in a neutral directory, approve and remove a file using its request cwd, assert readable non-JSON fields and metadata, preserve a sibling file and check replay fails; the repository uses https://github.com/example/rm-mcp-repo.git as its origin; close.
#[tokio::test]
async fn real_rm_mcp_removes_contents_in_the_request_directory() {
    let ws = TempDir::new().unwrap();
    let startup = fs::canonicalize(ws.path()).unwrap();
    let first = init_repo(&ws.path().join("first-repo"), true);
    let second = init_repo(&ws.path().join("second-repo"), true);
    let client = spawn_allowed(&startup, "example/rm-mcp-repo", &[]).await;
    fs::write(first.join("primary-file.txt"), "data").unwrap();
    fs::write(second.join("primary-file.txt"), "data").unwrap();

    let dry = remove(&client, Some(&first), "primary-file.txt", true, None).await;
    assert_eq!(dry["success"], true);
    assert_eq!(dry["action"], "would_remove");
    assert_eq!(dry["path"], "primary-file.txt");
    assert_eq!(dry["request_expires_in_seconds"], 300);
    assert!(dry["request_expires_at_unix_ms"].is_u64());
    assert!(first.join("primary-file.txt").exists());
    let id = dry["request_id"].as_str().unwrap().to_owned();

    let exec = remove(&client, Some(&first), "primary-file.txt", false, Some(&id)).await;
    assert_eq!(exec["success"], true);
    assert_eq!(exec["action"], "removed");
    assert_eq!(exec["path"], "primary-file.txt");
    assert_eq!(exec["dry_run"], false);
    assert_null_approval(&exec, "execute");
    assert!(!first.join("primary-file.txt").exists());
    assert!(second.join("primary-file.txt").exists());

    let replay = remove(&client, Some(&first), "primary-file.txt", false, Some(&id)).await;
    assert_eq!(replay["success"], false);
    assert_eq!(replay["action"], "error");
    assert_eq!(replay["dry_run"], false);
    assert_eq!(
        replay["error"].as_str(),
        Some("missing or expired removal approval; perform a fresh dry run first")
    );
    close(client).await;
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// removes from a non-Git request root
// Scenario: (RMMCP-009-i) | specs/rm-mcp/spec.md#scenario-legacy-mode-removes-from-a-plain-directory
// removes from a non-Git request root
// Proves: legacy-mode removal succeeds from a plain non-Git request root
// Flow: start the real rm-mcp binary in a neutral directory with no --allow-repo and remove a file by naming the plain directory as the request cwd; verify dry-run and execute succeed and file is gone
#[tokio::test]
async fn real_rm_mcp_legacy_mode_requires_no_git() {
    let ws = TempDir::new().unwrap();
    let startup = fs::canonicalize(ws.path()).unwrap();
    let sandbox = ws.path().join("sandbox");
    fs::create_dir(&sandbox).unwrap();
    let sandbox = fs::canonicalize(&sandbox).unwrap();
    let client = spawn_rm(&startup, &[], &[]).await;
    approve_and_remove(&client, Some(&sandbox), &sandbox, "plain.txt").await;
    close(client).await;
}

// Requirement: (RMMCP-004) | specs/rm-mcp/spec.md#requirement-rmmcp-004-protected-components
// default and configured protected names are ASCII case-insensitive
// Scenario: (RMMCP-004-a) | specs/rm-mcp/spec.md#scenario-direct-protected-paths-are-blocked
// every .git case variant and a configured --protect name is rejected without deletion or approval
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// protected-path checks run through the production rm-mcp stdio tool
// Proves: the production remove_path boundary rejects .git ASCII case variants and a case-variant of a configured --protect name, returns no approval metadata, and leaves each protected entry unchanged
// Flow: start the real rm-mcp binary over stdio in legacy mode with --protect Radio-Cache, create .git case variants and rAdIo-cAcHe in a plain sandbox, issue dry-run requests for each, assert the protected-component error with null approval fields and exact before/after bytes, then close
#[tokio::test]
async fn real_rm_mcp_rejects_case_insensitive_protected_names() {
    let ws = TempDir::new().unwrap();
    let startup = fs::canonicalize(ws.path()).unwrap();
    let sandbox = ws.path().join("sandbox");
    fs::create_dir(&sandbox).unwrap();
    let sandbox = fs::canonicalize(&sandbox).unwrap();
    let protected = [".git", ".GIT", ".Git", ".gIt", "rAdIo-cAcHe"];
    for path in protected {
        fs::write(sandbox.join(path), format!("protected contents for {path}")).unwrap();
    }
    let client = spawn_rm(
        &startup,
        &["--protect", "Radio-Cache", "--timeout-seconds", "30"],
        &[],
    )
    .await;
    for path in protected {
        let entry = sandbox.join(path);
        let before = fs::read(&entry).unwrap();
        let resp = remove(&client, Some(&sandbox), path, true, None).await;
        assert_gate_fails(&resp, "path contains protected component", path);
        assert_eq!(resp["action"], "error");
        assert_eq!(resp["dry_run"], true);
        assert!(resp["path"].is_null());
        assert_null_approval(&resp, path);
        assert_eq!(fs::read(&entry).unwrap(), before);
    }
    close(client).await;
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// rejects a mismatched repository identity
// Scenario: (RMMCP-009-c) | specs/rm-mcp/spec.md#scenario-identity-mismatch-fails-the-request-closed
// rejects a mismatched repository identity
// Scenario: (RMMCP-009-d) | specs/rm-mcp/spec.md#scenario-plain-and-repository-subdirectory-request-roots-fail-closed
// rejects non-primary roots
// Requirement: (RMMCP-001) | specs/rm-mcp/spec.md#requirement-rmmcp-001-per-request-sandbox-root-from-the-request-cwd
// rejects an unresolvable request root
// Scenario: (RMMCP-001-d) | specs/rm-mcp/spec.md#scenario-invalid-cwd-is-rejected-before-any-removal
// rejects an unresolvable request root
// Requirement: (CMD-002) | specs/cmd/spec.md#requirement-cmd-002-canonical-cwd-resolution
// An unresolved request cwd is rejected with the shared diagnostic before removal.
// Scenario: (CMD-002-c) | specs/cmd/spec.md#scenario-invalid-cwd-is-rejected-before-execution
// The exact Invalid cwd error is returned and the process-directory target remains untouched.
// Requirement: (GITS-002) | specs/git-support/spec.md#requirement-gits-002-allow-list-parsing
// Malformed allow-list values fail server startup.
// Scenario: (GITS-002-d) | specs/git-support/spec.md#scenario-malformed-values-parse-to-none
// Startup fails and the test checks the `invalid --allow-repo` prefix, not the complete canonical diagnostic.
// Proves: the per-request allow-repo gate fails closed for plain, subdirectory, and unresolvable cwd requests (returning the exact Invalid cwd error without removing a process-directory target), while a matching request on the same server succeeds; a mismatched identity server fails closed and an invalid startup value fails with the tested diagnostic prefix
// Flow: one server process started in a neutral directory serves plain directory, repository subdirectory, and unresolvable cwd requests and then the same first server authorizes the matching repository; assert the exact Invalid cwd response and that the process-directory target remains; a separate mismatched-identity server fails its request closed; a separate process with an invalid --allow-repo value fails startup with the asserted prefix; verify no unintended removal and close
#[tokio::test]
async fn real_rm_mcp_request_gate_fails_closed() {
    let ws = TempDir::new().unwrap();
    let startup = fs::canonicalize(ws.path()).unwrap();
    let repo = init_repo(&ws.path().join("repo"), true);
    let subdir = repo.join("nested");
    fs::create_dir(&subdir).unwrap();
    let plain = ws.path().join("plain");
    fs::create_dir(&plain).unwrap();
    let plain = fs::canonicalize(&plain).unwrap();

    let client = spawn_allowed(&startup, "example/rm-mcp-repo", &[]).await;
    fs::write(plain.join("file.txt"), "data").unwrap();
    assert_gate_fails(
        &remove(&client, Some(&plain), "file.txt", true, None).await,
        "no readable .git entry",
        "plain",
    );
    assert!(plain.join("file.txt").exists());
    assert_gate_fails(
        &remove(&client, Some(&subdir), "file.txt", true, None).await,
        "no readable .git entry",
        "subdir",
    );

    let missing = ws.path().join("does-not-exist");
    let invalid_target = ws.path().join("file.txt");
    fs::write(&invalid_target, "must remain").unwrap();
    let expected_error = format!(
        "Invalid cwd {}: {}",
        missing.display(),
        fs::canonicalize(&missing).unwrap_err()
    );
    assert_eq!(
        remove(&client, Some(&missing), "file.txt", true, None).await,
        json!({"success":false,"action":"error","dry_run":true,"path":null,"error":expected_error,"request_id":null,"request_expires_at_unix_ms":null,"request_expires_in_seconds":null})
    );
    assert_eq!(fs::read_to_string(&invalid_target).unwrap(), "must remain");
    approve_and_remove(&client, Some(&repo), &repo, "file.txt").await;
    close(client).await;

    let mismatched = spawn_allowed(&startup, "other/owner", &[]).await;
    fs::write(repo.join("file.txt"), "data").unwrap();
    assert_gate_fails(
        &remove(&mismatched, Some(&repo), "file.txt", true, None).await,
        "does not match any --allow-repo",
        "mismatch",
    );
    assert!(repo.join("file.txt").exists());
    close(mismatched).await;

    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_rm-mcp"))
        .args([
            "--allow-repo",
            "not-a-valid-identity",
            "--timeout-seconds",
            "30",
        ])
        .current_dir(&repo)
        .output()
        .await
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid --allow-repo"));
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// fails closed for origin errors without exposing configured URL material
// Scenario: (RMMCP-009-c) | specs/rm-mcp/spec.md#scenario-identity-mismatch-fails-the-request-closed
// rejects a mismatched identity without rendering the configured URL
// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// rejects malformed and ambiguous origins without exposing their values
// Scenario: (RMMCP-009-o) | specs/rm-mcp/spec.md#scenario-malformed-or-ambiguous-origins-fail-without-disclosure
// fails before approval without exposing malformed or ambiguous URL values
// Requirement: (GITS-003) | specs/git-support/spec.md#requirement-gits-003-explicit-host-remote-or-origin-parsing
// The request-time origin gate does not treat an `@` in the path as URL userinfo.
// Scenario: (GITS-003-d) | specs/git-support/spec.md#scenario-url-authority-boundaries-fail-closed
// A host-looking path suffix is rejected before approval and its configured URL is not disclosed.
// Proves: malformed, ambiguous, host-spoofed, and mismatched origins fail before approval without exposing configured URL material in either the structured error or native MCP output
// Flow: create repositories with synthetic malformed, multiple, host-spoofed, and mismatched origin values, start production rm-mcp with an allowed identity for malformed/multiple/mismatched cases and a second synthetic allow-list identity for the spoofed case, send dry-run requests through MCP, assert failure reasons, null approval metadata, intact targets, and redaction in errors and native text, then close both
#[tokio::test]
async fn real_rm_mcp_rejects_credential_bearing_origins_without_disclosure() {
    let ws = TempDir::new().unwrap();
    let root = fs::canonicalize(ws.path()).unwrap();

    let malformed_url = "https://synthetic-malformed-user:synthetic-malformed-password@/synthetic-owner/synthetic-repo?token=malformed-secret";
    let amb_1 = "https://synthetic-ambiguous-user-one:synthetic-ambiguous-password-one@example.invalid/synthetic-owner/synthetic-repository-one.git?token=ambiguous-secret-one";
    let amb_2 = "ssh://synthetic-ambiguous-user-two:synthetic-ambiguous-password-two@example.invalid/synthetic-owner/synthetic-repository-two.git?token=ambiguous-secret-two";
    let spoofed_url = "https://unapproved.invalid/redirect@example.invalid/example/rm-mcp-repo.git";
    let mismatch_url = "https://synthetic-mismatch-user:synthetic-mismatch-password-mismatch-secret@example.invalid/synthetic-owner/synthetic-repository.git";

    let setup = |name: &str, urls: &[&str]| {
        let r = init_repo(&root.join(name), false);
        for url in urls {
            run_git(
                &r,
                &["config", "--local", "--add", "remote.origin.url", url],
            );
        }
        r
    };
    let malformed = setup("malformed-origin", &[malformed_url]);
    let ambiguous = setup("ambiguous-origin", &[amb_1, amb_2]);
    let spoofed = setup("spoofed-origin", &[spoofed_url]);
    let mismatched = setup("mismatched-origin", &[mismatch_url]);

    let client = spawn_allowed(&root, "example/rm-mcp-repo", &[]).await;
    assert_origin_rejected(
        &client,
        &malformed,
        "configured origin URL has no explicit host identity in a supported URL form",
        &[
            malformed_url,
            "synthetic-malformed-user",
            "synthetic-malformed-password",
            "synthetic-owner",
            "synthetic-repo",
            "malformed-secret",
        ],
        "malformed",
    )
    .await;
    assert_origin_rejected(
        &client,
        &ambiguous,
        "expected exactly one configured URL, found 2",
        &[
            amb_1,
            amb_2,
            "example.invalid",
            "synthetic-ambiguous-user-one",
            "synthetic-ambiguous-password-one",
            "synthetic-owner",
            "synthetic-repository-one.git",
            "ambiguous-secret-one",
            "synthetic-ambiguous-user-two",
            "synthetic-ambiguous-password-two",
            "synthetic-repository-two.git",
            "ambiguous-secret-two",
        ],
        "ambiguous",
    )
    .await;
    assert_origin_rejected(
        &client,
        &mismatched,
        "configured origin identity does not match any --allow-repo value",
        &[
            mismatch_url,
            "synthetic-mismatch-user",
            "synthetic-mismatch-password",
            "example.invalid",
            "synthetic-owner",
            "synthetic-repository.git",
            "mismatch-secret",
        ],
        "mismatched",
    )
    .await;
    close(client).await;

    let spoofed_client = spawn_allowed(&root, "example.invalid/example/rm-mcp-repo", &[]).await;
    assert_origin_rejected(
        &spoofed_client,
        &spoofed,
        "configured origin URL has no explicit host identity in a supported URL form",
        &[
            spoofed_url,
            "unapproved.invalid",
            "redirect",
            "example.invalid",
        ],
        "spoofed",
    )
    .await;
    close(spoofed_client).await;
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// authorizes a registered linked checkout using its common repository origin
// Scenario: (RMMCP-009-j) | specs/rm-mcp/spec.md#scenario-matching-registered-linked-checkout-authorizes-an-ordinary-file-removal
// removes an ordinary file from a matching registered linked checkout
// Requirement: (RMMCP-002) | specs/rm-mcp/spec.md#requirement-rmmcp-002-mandatory-two-phase-approvals-with-bounded-issuance
// binds each approval to the canonical request root
// Scenario: (RMMCP-002-e) | specs/rm-mcp/spec.md#scenario-a-token-cannot-execute-against-a-different-root
// rejects execution at another root without consuming the linked-root approval
// Proves: a registered linked-worktree root with the allowed common origin can remove an ordinary file while its metadata remains protected and its approval stays bound to that exact root
// Flow: create a real repository and detached linked worktree, start the production rm-mcp binary with the matching allow-list, reject a direct .git removal, issue an approval from the linked root, reject executing it from the primary root, execute it from the linked root, verify the target and metadata outcomes, then close the server
#[tokio::test]
async fn real_rm_mcp_authorizes_registered_linked_worktree() {
    let ws = TempDir::new().unwrap();
    let root = fs::canonicalize(ws.path()).unwrap();
    let repo = init_repo(&root.join("primary"), true);
    let linked = add_worktree(&repo, &root.join("linked"));
    let admin = worktree_admin(&linked);
    let snapshots = [
        (linked.join(".git"), fs::read(linked.join(".git")).unwrap()),
        (
            admin.join("commondir"),
            fs::read(admin.join("commondir")).unwrap(),
        ),
        (
            admin.join("gitdir"),
            fs::read(admin.join("gitdir")).unwrap(),
        ),
        (
            repo.join(".git/config"),
            fs::read(repo.join(".git/config")).unwrap(),
        ),
    ];
    assert!(!Path::new(std::str::from_utf8(&snapshots[1].1).unwrap().trim()).is_absolute());

    let client = spawn_allowed(&root, "example/rm-mcp-repo", &[]).await;
    fs::write(linked.join("linked-file.txt"), "linked data").unwrap();
    fs::write(repo.join("linked-file.txt"), "primary data").unwrap();

    assert_gate_fails(
        &remove(&client, Some(&linked), ".git", true, None).await,
        "path contains protected component",
        ".git",
    );
    assert!(linked.join(".git").exists());

    let dry = remove(&client, Some(&linked), "linked-file.txt", true, None).await;
    assert_eq!(dry["success"], true);
    let id = dry["request_id"].as_str().unwrap().to_owned();

    assert_gate_fails(
        &remove(&client, Some(&repo), "linked-file.txt", false, Some(&id)).await,
        "request directory from the dry run",
        "wrong root",
    );
    assert!(repo.join("linked-file.txt").exists());

    let exec = remove(&client, Some(&linked), "linked-file.txt", false, Some(&id)).await;
    assert_eq!(exec["success"], true);
    assert!(!linked.join("linked-file.txt").exists());
    assert!(repo.join("linked-file.txt").exists());
    for (path, before) in snapshots {
        assert_eq!(fs::read(path).unwrap(), before);
    }
    assert!(admin.is_dir());
    close(client).await;
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// reads bounded repository config through the pinned common directory
// Scenario: (RMMCP-009-p) | specs/rm-mcp/spec.md#scenario-repository-configs-at-or-below-128-kib-authorize
// 73,307-byte and 131,072-byte configs authorize dry runs with tokens
// Scenario: (RMMCP-009-q) | specs/rm-mcp/spec.md#scenario-repository-config-above-128-kib-fails-closed
// a 131,073-byte config fails with no token and preserves the target
// Proves: the production request-time authorization accepts valid pinned config through exactly 128 KiB and rejects the first larger size before issuing approval, without mutating the target
// Flow: create a real repository and registered linked worktree, pad the common config with valid comment bytes to 73,307 and 131,072 bytes and assert successful dry runs return tokens while the target remains, then pad it to 131,073 bytes and assert the bounded-read error, absent token, and intact target before closing the production MCP client
#[tokio::test]
async fn real_rm_mcp_bounds_pinned_repository_config_reads() {
    let ws = TempDir::new().unwrap();
    let root = fs::canonicalize(ws.path()).unwrap();
    let repo = init_repo(&root.join("primary"), true);
    let linked = add_worktree(&repo, &root.join("linked-config-bound"));
    let cfg_path = repo.join(".git/config");
    let base = fs::read(&cfg_path).unwrap();
    let target = linked.join("keep.txt");
    fs::write(&target, "preserve").unwrap();

    let pad = |size: usize| {
        let mut buf = base.clone();
        buf.resize(size, b'#');
        fs::write(&cfg_path, &buf).unwrap();
        assert_eq!(fs::metadata(&cfg_path).unwrap().len(), size as u64);
    };

    let client = spawn_allowed(&root, "example/rm-mcp-repo", &[]).await;
    for size in [73_307, 131_072] {
        pad(size);
        let resp = remove(&client, Some(&linked), "keep.txt", true, None).await;
        assert_eq!(resp["success"], true, "{size}: {resp:?}");
        assert_eq!(resp["action"], "would_remove");
        assert_eq!(resp["dry_run"], true);
        assert!(resp["request_id"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(fs::read(&target).unwrap(), b"preserve");
    }
    pad(131_073);
    let over = remove(&client, Some(&linked), "keep.txt", true, None).await;
    assert_gate_fails(
        &over,
        "config metadata exceeds the bounded read limit",
        "131073",
    );
    assert!(over["request_id"].is_null());
    assert_eq!(fs::read(&target).unwrap(), b"preserve");
    close(client).await;
}

// Requirement: (RMMCP-001) | specs/rm-mcp/spec.md#requirement-rmmcp-001-per-request-sandbox-root-from-the-request-cwd
// uses the process directory when cwd is omitted
// Scenario: (RMMCP-001-c) | specs/rm-mcp/spec.md#scenario-missing-cwd-uses-the-process-working-directory
// removes only within the process directory selected at startup
// Requirement: (CMD-002) | specs/cmd/spec.md#requirement-cmd-002-canonical-cwd-resolution
// resolves an omitted request cwd against the process directory
// Scenario: (CMD-002-d) | specs/cmd/spec.md#scenario-effective-directory-falls-back-to-the-process-cwd
// falls back to the canonical process directory when cwd is absent
// Proves: omitting cwd in a real MCP session started inside a registered linked worktree binds both approval phases to that startup root, leaving primary and sibling worktree targets untouched
// Flow: create a primary repository and two detached linked worktrees, start the production rm-mcp binary in one linked worktree, issue a dry run and execute without cwd, verify only that linked worktree's same-named target is removed while the primary and sibling targets survive, then close the server
#[tokio::test]
async fn real_rm_mcp_uses_linked_startup_worktree_when_cwd_is_omitted() {
    let ws = TempDir::new().unwrap();
    let root = fs::canonicalize(ws.path()).unwrap();
    let repo = init_repo(&root.join("primary"), true);
    let startup = add_worktree(&repo, &root.join("linked-startup"));
    let sibling = add_worktree(&repo, &root.join("linked-sibling"));
    assert!(startup.join(".git").is_file());

    let client = spawn_allowed(&startup, "example/rm-mcp-repo", &[]).await;
    let target = "startup-root-target.txt";
    fs::write(repo.join(target), "primary data").unwrap();
    fs::write(startup.join(target), "linked data").unwrap();
    fs::write(sibling.join(target), "sibling data").unwrap();

    let dry = remove(&client, None, target, true, None).await;
    assert_eq!(dry["success"], true);
    assert_eq!(dry["action"], "would_remove");
    assert_eq!(dry["path"], target);
    assert!(
        repo.join(target).exists()
            && startup.join(target).exists()
            && sibling.join(target).exists()
    );
    let id = dry["request_id"].as_str().unwrap().to_owned();

    let exec = remove(&client, None, target, false, Some(&id)).await;
    assert_eq!(exec["success"], true);
    assert_eq!(exec["action"], "removed");
    assert_eq!(exec["path"], target);
    assert!(!startup.join(target).exists());
    assert_eq!(
        fs::read_to_string(repo.join(target)).unwrap(),
        "primary data"
    );
    assert_eq!(
        fs::read_to_string(sibling.join(target)).unwrap(),
        "sibling data"
    );
    close(client).await;
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// fails closed for invalid linked-worktree repository identity or metadata
// Scenario: (RMMCP-009-k) | specs/rm-mcp/spec.md#scenario-linked-checkout-origin-mismatch-fails-the-request-closed
// rejects a linked checkout whose common origin does not match
// Scenario: (RMMCP-009-l) | specs/rm-mcp/spec.md#scenario-malformed-or-unregistered-linked-worktree-metadata-fails-closed
// rejects malformed gitfiles and unregistered administrative directories
// Scenario: (RMMCP-009-m) | specs/rm-mcp/spec.md#scenario-foreign-or-repointed-linked-worktree-metadata-fails-closed
// rejects foreign, repointed, or hardlinked .git metadata outside its registered root
// Scenario: (RMMCP-009-n) | specs/rm-mcp/spec.md#scenario-symlinked-linked-worktree-metadata-fails-closed
// rejects a symlinked administrative directory path
// Proves: linked-worktree authorization rejects an origin mismatch and malformed, unregistered, foreign, repointed, hardlinked, or symlinked metadata without removing targets
// Flow: create real linked-worktree fixtures plus a hardlinked .git alias, malformed and forged metadata, start the production rm-mcp binary with the matching allow-list, issue dry runs for each invalid root, assert the specific fail-closed response and target survival, then close the server
#[tokio::test]
async fn real_rm_mcp_rejects_mismatched_and_forged_linked_worktrees() {
    let ws = TempDir::new().unwrap();
    let root = fs::canonicalize(ws.path()).unwrap();
    let repo = init_repo(&root.join("repository"), true);

    let wt = |r: &Path, name: &str| {
        let p = add_worktree(r, &root.join(name));
        fs::write(p.join("keep.txt"), "must survive").unwrap();
        p
    };
    let malformed = wt(&repo, "malformed");
    let unregistered = wt(&repo, "unregistered");
    let repointed = wt(&repo, "repointed");
    let repoint_target = wt(&repo, "repoint-target");
    let symlinked = wt(&repo, "symlinked");
    let hardlinked = root.join("hardlinked");
    fs::create_dir(&hardlinked).unwrap();
    fs::hard_link(repoint_target.join(".git"), hardlinked.join(".git")).unwrap();
    fs::write(hardlinked.join("keep.txt"), "must survive").unwrap();

    let mismatch_repo = init_repo(&root.join("mismatched-repository"), true);
    run_git(
        &mismatch_repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/other/not-allowed.git",
        ],
    );
    let mismatched = wt(&mismatch_repo, "mismatched");
    let foreign_repo = init_repo(&root.join("foreign-repository"), true);
    let foreign = wt(&foreign_repo, "foreign");

    let client = spawn_allowed(&root, "example/rm-mcp-repo", &[]).await;
    assert_worktree_rejected(
        &client,
        &mismatched,
        "does not match any --allow-repo",
        "mismatch",
    )
    .await;

    fs::write(malformed.join(".git"), "not a gitfile\n").unwrap();
    assert_worktree_rejected(
        &client,
        &malformed,
        "malformed linked-worktree .git gitfile",
        "malformed",
    )
    .await;

    let fake_admin = root.join("unregistered-admin");
    fs::create_dir(&fake_admin).unwrap();
    fs::write(
        fake_admin.join("commondir"),
        format!("{}\n", repo.join(".git").display()),
    )
    .unwrap();
    fs::write(
        fake_admin.join("gitdir"),
        format!("{}\n", unregistered.join(".git").display()),
    )
    .unwrap();
    fs::write(
        unregistered.join(".git"),
        format!("gitdir: {}\n", fake_admin.display()),
    )
    .unwrap();
    assert_worktree_rejected(
        &client,
        &unregistered,
        "not registered under the common repository",
        "unregistered",
    )
    .await;

    fs::write(
        repointed.join(".git"),
        format!("gitdir: {}\n", worktree_admin(&repoint_target).display()),
    )
    .unwrap();
    assert_worktree_rejected(
        &client,
        &repointed,
        "backlink does not identify the request root .git entry",
        "repointed",
    )
    .await;

    assert_worktree_rejected(
        &client,
        &hardlinked,
        "backlink does not identify the request root .git entry",
        "hardlinked",
    )
    .await;
    assert!(hardlinked.join(".git").exists());

    fs::write(
        repointed.join(".git"),
        format!("gitdir: {}\n", worktree_admin(&foreign).display()),
    )
    .unwrap();
    assert_worktree_rejected(
        &client,
        &repointed,
        "backlink does not identify the request root .git entry",
        "foreign",
    )
    .await;

    let alias = root.join("admin-alias");
    std::os::unix::fs::symlink(worktree_admin(&symlinked), &alias).unwrap();
    fs::write(
        symlinked.join(".git"),
        format!("gitdir: {}\n", alias.display()),
    )
    .unwrap();
    assert_worktree_rejected(
        &client,
        &symlinked,
        "failed to open linked-worktree git directory path component",
        "symlinked",
    )
    .await;
    close(client).await;
}

// Requirement: (RMMCP-001) | specs/rm-mcp/spec.md#requirement-rmmcp-001-per-request-sandbox-root-from-the-request-cwd
// accepts the request root field
// Scenario: (RMMCP-001-b) | specs/rm-mcp/spec.md#scenario-the-request-cwd-is-accepted
// accepts the request root field
// Scenario: (RMMCP-001-f) | specs/rm-mcp/spec.md#scenario-unknown-request-fields-are-rejected
// A request carrying an unknown field such as `sandbox` is rejected at deserialization rather than ignored.
// Proves: the request schema accepts cwd for rooted removal and rejects other unknown fields at the protocol boundary
// Flow: send a remove_path request carrying cwd and verify it removes from the named root; then send a request carrying the unknown `sandbox` field and verify the deserialization error identifies it as unknown
#[tokio::test]
async fn real_rm_mcp_accepts_request_cwd_field() {
    let ws = TempDir::new().unwrap();
    let startup = fs::canonicalize(ws.path()).unwrap();
    let repo = init_repo(&ws.path().join("repo"), true);
    let client = spawn_allowed(&startup, "example/rm-mcp-repo", &[]).await;
    approve_and_remove(&client, Some(&repo), &repo, "file.txt").await;

    let text = match client
        .peer()
        .call_tool(
            CallToolRequestParams::new("remove_path").with_arguments(
                json!({"path":"x.txt","recursive":false,"dry_run":true,"sandbox":"x"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
    {
        Ok(result) => single_text(&result).to_owned(),
        Err(error) => error.to_string(),
    };
    assert!(text.contains("unknown field `sandbox`"), "{text}");
    close(client).await;
}

// Requirement: (RMMCP-010) | specs/rm-mcp/spec.md#requirement-rmmcp-010-git-subprocess-environment-sanitization
// ignores inherited GIT_DIR state
// Scenario: (RMMCP-010-a) | specs/rm-mcp/spec.md#scenario-tested-git-dir-overrides-cannot-redirect-the-gate-child
// ignores inherited GIT_DIR state
// Proves: inherited GIT_DIR does not influence the per-request gate's git subprocess
// Flow: start rm-mcp with GIT_DIR pointing at a decoy bare repository; verify the server still authorizes the requested repository and removes a file; other GIT_* names are covered by the separate config-override test
#[tokio::test]
async fn real_rm_mcp_ignores_inherited_git_dir_override() {
    let ws = TempDir::new().unwrap();
    let startup = fs::canonicalize(ws.path()).unwrap();
    let repo = init_repo(&ws.path().join("repo"), true);
    let decoy = ws.path().join("decoy.git");
    run_git(
        ws.path(),
        &["init", "-q", "--bare", decoy.to_str().unwrap()],
    );
    let client = spawn_allowed(
        &startup,
        "example/rm-mcp-repo",
        &[("GIT_DIR", decoy.to_str().unwrap())],
    )
    .await;
    approve_and_remove(&client, Some(&repo), &repo, "file.txt").await;
    close(client).await;
}

// Requirement: (RMMCP-010) | specs/rm-mcp/spec.md#requirement-rmmcp-010-git-subprocess-environment-sanitization
// ignores injected Git config
// Scenario: (RMMCP-010-b) | specs/rm-mcp/spec.md#scenario-dynamic-git-config-overrides-cannot-inject-gate-configuration
// ignores injected Git config
// Proves: dynamic GIT_CONFIG overrides cannot inject gate configuration
// Flow: start rm-mcp with dynamically named config overrides injecting a decoy remote.origin.url and core.bare=true; verify the server still authorizes the real repository and removes a file; the sanitized child must not see either override
#[tokio::test]
async fn real_rm_mcp_ignores_inherited_git_config_overrides() {
    let ws = TempDir::new().unwrap();
    let startup = fs::canonicalize(ws.path()).unwrap();
    let repo = init_repo(&ws.path().join("repo"), true);
    let client = spawn_allowed(
        &startup,
        "example/rm-mcp-repo",
        &[
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "remote.origin.url"),
            ("GIT_CONFIG_VALUE_0", "https://evil.example.com/decoy.git"),
            ("GIT_CONFIG_KEY_1", "core.bare"),
            ("GIT_CONFIG_VALUE_1", "true"),
        ],
    )
    .await;
    approve_and_remove(&client, Some(&repo), &repo, "file.txt").await;
    close(client).await;
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// confines origin lookup to the repository
// Scenario: (RMMCP-009-e) | specs/rm-mcp/spec.md#scenario-global-configuration-cannot-supply-or-replace-an-origin
// confines origin lookup to the repository
// Proves: global configuration cannot supply an origin or replace the repository's own configured origin
// Flow: a request whose cwd is a repository without an origin is sent to a server started with a HOME whose global .gitconfig provides a matching origin and must fail with no configured URL; a request whose cwd has a local origin is sent to a server started with a global .gitconfig providing a different origin and must still authorize and succeed
#[tokio::test]
async fn real_rm_mcp_global_config_cannot_supply_or_replace_origin() {
    let ws = TempDir::new().unwrap();
    let startup = fs::canonicalize(ws.path()).unwrap();

    let make_home = |name: &str, url: &str| {
        let home = ws.path().join(name);
        fs::create_dir_all(home.join(".config")).unwrap();
        fs::write(
            home.join(".gitconfig"),
            format!("[remote \"origin\"]\n\turl = {url}\n"),
        )
        .unwrap();
        home
    };

    let supply_repo = init_repo(&ws.path().join("supply-repo"), false);
    let supply_home = make_home("supply-home", ORIGIN);
    let client = spawn_allowed_with_home(&startup, "example/rm-mcp-repo", &supply_home).await;
    fs::write(supply_repo.join("file.txt"), "data").unwrap();
    assert_gate_fails(
        &remove(&client, Some(&supply_repo), "file.txt", true, None).await,
        "no configured URL",
        "global supply",
    );
    assert!(supply_repo.join("file.txt").exists());
    close(client).await;

    let replace_repo = init_repo(&ws.path().join("replace-repo"), true);
    let replace_home = make_home("replace-home", "https://evil.example.com/decoy.git");
    let client = spawn_allowed_with_home(&startup, "example/rm-mcp-repo", &replace_home).await;
    approve_and_remove(&client, Some(&replace_repo), &replace_repo, "file.txt").await;
    close(client).await;
}

// Requirement: (RMMCP-009) | specs/rm-mcp/spec.md#requirement-rmmcp-009-allow-repo-request-time-gate
// rejects origins supplied through includes
// Scenario: (RMMCP-009-h) | specs/rm-mcp/spec.md#scenario-include-expanded-origins-do-not-authorize
// rejects origins supplied through includes
// Proves: origins supplied only through include expansion do not authorize
// Flow: a repository without an origin has its local config include an external file via both plain include.path and includeIf.gitdir matched by its own gitdir; plain git resolves the origin through include, but a request whose cwd is that repository must fail with no configured URL in both scenarios
#[tokio::test]
async fn real_rm_mcp_ignores_local_config_include_expansion_for_origin() {
    let ws = TempDir::new().unwrap();
    let startup = fs::canonicalize(ws.path()).unwrap();
    let included = ws.path().join("shared-gitconfig");
    fs::write(
        &included,
        format!("[remote \"origin\"]\n\turl = {ORIGIN}\n"),
    )
    .unwrap();

    let include_repo = init_repo(&ws.path().join("include-repo"), false);
    run_git(
        &include_repo,
        &[
            "config",
            "--local",
            "include.path",
            included.to_str().unwrap(),
        ],
    );

    let include_if_repo = init_repo(&ws.path().join("includeif-repo"), false);
    let cfg_path = include_if_repo.join(".git/config");
    let mut local_cfg = fs::read_to_string(&cfg_path).unwrap();
    local_cfg.push_str(&format!(
        "[includeIf \"gitdir:{}/\"]\n\tpath = {}\n",
        include_if_repo.display(),
        included.display()
    ));
    fs::write(&cfg_path, local_cfg).unwrap();

    let home = ws.path().join("isolated-home");
    fs::create_dir_all(home.join(".config")).unwrap();
    let xdg = home.join(".config");
    let client = spawn_allowed_with_home(&startup, "example/rm-mcp-repo", &home).await;

    for repo in [&include_repo, &include_if_repo] {
        let out = tokio::process::Command::new("git")
            .args(["config", "--get-all", "remote.origin.url"])
            .current_dir(repo)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &xdg)
            .output()
            .await
            .unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), ORIGIN);
        assert_gate_fails(
            &remove(&client, Some(repo), "file.txt", true, None).await,
            "no configured URL",
            "include",
        );
    }
    close(client).await;
}
