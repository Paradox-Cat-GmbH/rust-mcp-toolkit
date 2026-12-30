use crate::common::{call_cargo, start_with_recording_fake};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use test_support::git::LinkedWorktree;

fn read_trimmed(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap().trim().to_owned()
}

fn canonical_pwd(path: &Path) -> PathBuf {
    let raw = read_trimmed(path);
    Path::new(&raw)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(raw))
}

// Requirement: (CARGO-001) | specs/cargo/spec.md#requirement-cargo-001-cargo-command-execution
// cargo execution with optional canonicalized cwd
// Scenario: (CARGO-001-f) | specs/cargo/spec.md#scenario-valid-cwd-is-canonicalized-and-used-as-child-working-directory
// Valid directories, including an actual linked checkout, are canonicalized and used as the child working directory.
// Requirement: (CARGO-001) | specs/cargo/spec.md#requirement-cargo-001-cargo-command-execution
// cargo execution with optional canonicalized cwd
// Scenario: (CARGO-001-g) | specs/cargo/spec.md#scenario-omitted-cwd-retains-server-working-directory
// Omitted and explicit-null cwd retain the server working directory.
// Requirement: (CARGO-001) | specs/cargo/spec.md#requirement-cargo-001-cargo-command-execution
// cargo execution with optional canonicalized cwd
// Scenario: (CARGO-001-h) | specs/cargo/spec.md#scenario-invalid-cwd-returns-an-error-without-spawning
// invalid cwd returns error without spawning
// Requirement: (CARGO-002) | specs/cargo/spec.md#requirement-cargo-002-blocked-cargo-commands
// blocked cargo commands are rejected before spawn
// Scenario: (CARGO-002-d) | specs/cargo/spec.md#scenario-blocked-command-precedes-cwd-validation
// Blocked publish is rejected before its nonexistent cwd can be validated.
// Requirement: (CMD-002) | specs/cmd/spec.md#requirement-cmd-002-canonical-cwd-resolution
// Shared cwd resolution is observable through the Cargo MCP process boundary.
// Scenario: (CMD-002-a) | specs/cmd/spec.md#scenario-missing-cwd-maps-to-none
// Omitting cwd retains the server's working directory.
// Scenario: (CMD-002-b) | specs/cmd/spec.md#scenario-relative-cwd-resolves-to-an-absolute-path
// A relative cwd resolves to the canonical absolute target.
// Scenario: (CMD-002-c) | specs/cmd/spec.md#scenario-invalid-cwd-is-rejected-before-execution
// A nonexistent cwd returns the shared error without changing child records.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The production server communicates through stdio.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The client starts the server without an HTTP bind.
// Proves: valid absolute, relative, and registered linked-worktree cwds route the cargo child, omitted and explicit-null cwd retain the server cwd, invalid cwd returns Invalid cwd without spawning, and blocked-command precedence remains before cwd validation
// Flow: create an isolated workspace, initialize a local Git repository with a deterministic commit and registered linked checkout, install a fake cargo first on PATH that records its working directory, launch the real cargo-mcp stdio server with the workspace as its process cwd, call cargo_command with absolute and relative valid directories plus the linked checkout and assert each canonical child pwd, call with a nonexistent cwd and assert the truncated error begins with `Invalid cwd <input>:` and the prior record remains unchanged, then call with omitted and explicit-null cwd and assert each recorded pwd equals the server cwd, plus verify publish with invalid cwd still reports the blocked dangerous command error
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_cwd_routes_child_and_rejects_invalid() {
    let workspace = TempDir::new().unwrap();
    let linked = LinkedWorktree::create_at(
        &workspace.path().join("main-checkout"),
        &workspace.path().join("linked-checkout"),
    );
    let valid_cwd = workspace.path().join("valid-cwd");
    let rel_dir = workspace.path().join("rel-cwd");
    std::fs::create_dir(&valid_cwd).unwrap();
    std::fs::create_dir(&rel_dir).unwrap();
    let canonical_valid = valid_cwd.canonicalize().unwrap();
    let canonical_rel = rel_dir.canonicalize().unwrap();
    let server_cwd = workspace.path().canonicalize().unwrap();
    let pwd_path = workspace.path().join("cargo-pwd.txt");

    let script = "#!/bin/sh\npwd > \"$FAKE_CARGO_PWD\"\n{\n  printf 'argc=%s\\n' \"$#\"\n  for arg in \"$@\"; do printf 'arg=%s\\n' \"$arg\"; done\n} > \"$FAKE_CARGO_RECORD\"\nprintf 'fake-cargo-output\\n'\n";
    let (mut client, record_path) =
        start_with_recording_fake(&workspace, script, &[("FAKE_CARGO_PWD", &pwd_path)]).await;

    assert!(
        linked.main_checkout().join(".git").is_dir()
            && linked.linked_checkout().join(".git").is_file()
    );
    for (cwd_val, args, expected_pwd) in [
        (
            Some(json!(canonical_valid)),
            &["--release"][..],
            canonical_valid.as_path(),
        ),
        (
            Some(json!(linked.linked_checkout())),
            &[][..],
            linked.linked_checkout(),
        ),
        (Some(json!("rel-cwd")), &[][..], canonical_rel.as_path()),
    ] {
        let res = call_cargo(&client, "build", args, cwd_val).await;
        assert!(res.is_success(), "{res:?}");
        assert_eq!(canonical_pwd(&pwd_path), expected_pwd.to_path_buf());
    }

    let prior_pwd = read_trimmed(&pwd_path);
    let prior_record = std::fs::read_to_string(&record_path).unwrap();
    let invalid_str = workspace
        .path()
        .join("no-such-dir-xyz-12345")
        .to_string_lossy()
        .into_owned();
    let invalid = call_cargo(&client, "build", &[], Some(json!(invalid_str))).await;
    assert!(!invalid.is_success());
    assert!(
        invalid
            .error
            .as_deref()
            .unwrap()
            .starts_with(&format!("Invalid cwd {invalid_str}:"))
    );
    assert_eq!(read_trimmed(&pwd_path), prior_pwd);
    assert_eq!(std::fs::read_to_string(&record_path).unwrap(), prior_record);

    for cwd_val in [None, Some(Value::Null)] {
        let res = call_cargo(&client, "build", &[], cwd_val).await;
        assert!(res.is_success(), "{res:?}");
        assert_eq!(canonical_pwd(&pwd_path), server_cwd);
    }

    let prior_record = std::fs::read_to_string(&record_path).unwrap();
    let blocked = call_cargo(&client, "publish", &[], Some(json!(invalid_str))).await;
    assert!(!blocked.is_success());
    assert_eq!(
        blocked.error.as_deref(),
        Some("Blocked dangerous cargo command: publish")
    );
    assert_eq!(canonical_pwd(&pwd_path), server_cwd);
    assert_eq!(std::fs::read_to_string(&record_path).unwrap(), prior_record);

    client.close().await.unwrap();
}
