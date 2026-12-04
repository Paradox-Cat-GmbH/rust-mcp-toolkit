//! Bounded black-box E2E coverage for cargo-mcp request-level cwd.
//!
//! Exercises the real cargo-mcp stdio boundary with a fake `cargo` executable
//! to prove valid cwd routing and invalid cwd rejection without spawn.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
#![cfg(unix)]

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;
#[cfg(unix)]
#[path = "../../cmd-mcp/tests/support/linked_worktree.rs"]
mod linked_worktree;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(unix)]
use cmd_mcp::CmdResult;
#[cfg(unix)]
use linked_worktree::LinkedWorktree;
#[cfg(unix)]
use rmcp::handler::client::ClientHandler;
#[cfg(unix)]
use rmcp::model::{CallToolRequest, CallToolRequestParams, ClientRequest, ServerResult};
#[cfg(unix)]
use rmcp::service::{RoleClient, RunningService, ServiceExt};
#[cfg(unix)]
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
#[cfg(unix)]
use tempfile::TempDir;

#[cfg(unix)]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg(unix)]
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(unix)]
#[derive(Clone, Default)]
struct TestClient;

#[cfg(unix)]
impl ClientHandler for TestClient {}

#[cfg(unix)]
fn install_executable(path: &Path, script: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, script)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(unix)]
fn path_with_fake(fake_bin: &Path) -> String {
    format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

#[cfg(unix)]
async fn call_cargo_command_with_cwd(
    client: &RunningService<RoleClient, TestClient>,
    command: &str,
    args: &[&str],
    cwd: Option<&str>,
) -> Result<CmdResult, Box<dyn Error>> {
    let cwd = cwd.map(|cwd| serde_json::Value::String(cwd.to_string()));
    call_cargo_command_with_cwd_value(client, command, args, cwd).await
}

#[cfg(unix)]
async fn call_cargo_command_with_cwd_value(
    client: &RunningService<RoleClient, TestClient>,
    command: &str,
    args: &[&str],
    cwd: Option<serde_json::Value>,
) -> Result<CmdResult, Box<dyn Error>> {
    let mut map = serde_json::Map::new();
    map.insert(
        "command".to_string(),
        serde_json::Value::String(command.to_string()),
    );
    map.insert(
        "args".to_string(),
        serde_json::Value::Array(
            args.iter()
                .map(|a| serde_json::Value::String((*a).to_string()))
                .collect(),
        ),
    );
    if let Some(cwd) = cwd {
        map.insert("cwd".to_string(), cwd);
    }
    let request = CallToolRequestParams::new("cargo_command").with_arguments(map);
    let request_handle = tokio::time::timeout(
        REQUEST_TIMEOUT,
        client.peer().send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(request)),
            Default::default(),
        ),
    )
    .await??;
    let response = tokio::time::timeout(REQUEST_TIMEOUT, request_handle.await_response()).await??;
    let tool_result = match response {
        ServerResult::CallToolResult(result) => result,
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    command_response::decode_text(&tool_result.content[0].as_text().unwrap().text)
}

#[cfg(unix)]
async fn call_cargo_command_omitted_cwd(
    client: &RunningService<RoleClient, TestClient>,
    command: &str,
    args: &[&str],
) -> Result<CmdResult, Box<dyn Error>> {
    call_cargo_command_with_cwd(client, command, args, None).await
}

#[cfg(unix)]
fn read_trimmed(path: &Path) -> String {
    std::fs::read_to_string(path)
        .expect("fake cargo must record its invocation")
        .trim()
        .to_string()
}

#[cfg(unix)]
fn canonical_pwd_record(pwd_path: &Path) -> PathBuf {
    let raw = read_trimmed(pwd_path);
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
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_cwd_routes_child_and_rejects_invalid() {
    let workspace = TempDir::new().expect("create temporary cargo workspace");
    let main_checkout = workspace.path().join("main-checkout");
    let linked_checkout = workspace.path().join("linked-checkout");
    let linked = LinkedWorktree::create_at(&main_checkout, &linked_checkout);
    let fake_bin = workspace.path().join("bin");
    std::fs::create_dir(&fake_bin).expect("create fake cargo directory");

    let valid_cwd = workspace.path().join("valid-cwd");
    std::fs::create_dir(&valid_cwd).expect("create valid cwd directory");
    let canonical_valid_cwd = valid_cwd.canonicalize().expect("canonicalize valid cwd");

    let rel_dir = workspace.path().join("rel-cwd");
    std::fs::create_dir(&rel_dir).expect("create rel cwd directory");
    let canonical_rel = rel_dir.canonicalize().expect("canonicalize rel cwd");

    let record_path = workspace.path().join("cargo-record.txt");
    let pwd_path = workspace.path().join("cargo-pwd.txt");
    let fake_cargo = fake_bin.join("cargo");
    install_executable(
        &fake_cargo,
        r#"#!/bin/sh
pwd > "$FAKE_CARGO_PWD"
{
  printf 'argc=%s\n' "$#"
  for arg in "$@"; do
    printf 'arg=%s\n' "$arg"
  done
} > "$FAKE_CARGO_RECORD"
printf 'fake-cargo-output\n'
"#,
    )
    .expect("install fake cargo");

    let path_with_fake = path_with_fake(&fake_bin);
    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp")).configure(|command| {
            command
                .arg("--timeout-seconds")
                .arg("10")
                .env("PATH", &path_with_fake)
                .env("FAKE_CARGO_PWD", &pwd_path)
                .env("FAKE_CARGO_RECORD", &record_path)
                .current_dir(workspace.path());
        });
    let transport = TokioChildProcess::new(server_command).expect("start cargo-mcp child");
    let mut client = tokio::time::timeout(REQUEST_TIMEOUT, TestClient.serve(transport))
        .await
        .expect("timed out connecting to cargo-mcp stdio server")
        .expect("connect to cargo-mcp stdio server");

    // Valid absolute cwd becomes child working directory.
    let absolute = canonical_valid_cwd.to_string_lossy().to_string();
    let build = call_cargo_command_with_cwd(&client, "build", &["--release"], Some(&absolute))
        .await
        .expect("call cargo_command with absolute cwd");
    assert!(
        build.is_success(),
        "fake cargo build with absolute cwd failed: {build:?}"
    );
    assert_eq!(canonical_pwd_record(&pwd_path), canonical_valid_cwd);

    // A real registered Git worktree is a valid request cwd, not just a
    // worktree-shaped directory.
    let linked_cwd = linked.linked_checkout();
    assert!(linked.main_checkout().join(".git").is_dir());
    assert!(linked_cwd.join(".git").is_file());
    let linked_cwd_string = linked_cwd.to_string_lossy().into_owned();
    let linked_success =
        call_cargo_command_with_cwd(&client, "build", &[], Some(&linked_cwd_string))
            .await
            .expect("call cargo_command with linked-worktree cwd");
    assert!(
        linked_success.is_success(),
        "fake cargo build with linked-worktree cwd failed: {linked_success:?}"
    );
    assert_eq!(canonical_pwd_record(&pwd_path), linked_cwd.to_path_buf());

    // Valid relative cwd via canonicalization.
    let rel_pwd = call_cargo_command_with_cwd(&client, "build", &[], Some("rel-cwd"))
        .await
        .expect("call cargo_command with relative cwd");
    assert!(
        rel_pwd.is_success(),
        "fake cargo build with relative cwd failed: {rel_pwd:?}"
    );
    assert_eq!(canonical_pwd_record(&pwd_path), canonical_rel);

    let prior_pwd = read_trimmed(&pwd_path);
    let prior_record = std::fs::read_to_string(&record_path).expect("record must exist");

    // Invalid/nonexistent cwd returns shared error without spawning.
    let invalid_path = workspace.path().join("no-such-dir-xyz-12345");
    let invalid_str = invalid_path.to_string_lossy().to_string();
    let invalid = call_cargo_command_with_cwd(&client, "build", &[], Some(&invalid_str))
        .await
        .expect("call cargo_command with invalid cwd");
    assert!(!invalid.is_success(), "invalid cwd must fail: {invalid:?}");
    let error = invalid
        .error
        .as_deref()
        .expect("invalid cwd must have error");
    assert!(
        error.starts_with(&format!("Invalid cwd {}:", invalid_str)),
        "invalid cwd error must begin with shared prefix, got: {error}"
    );
    // No spawn: pwd and record unchanged.
    assert_eq!(read_trimmed(&pwd_path), prior_pwd);
    assert_eq!(
        std::fs::read_to_string(&record_path).expect("record after invalid"),
        prior_record
    );

    // Omitted cwd retains server cwd.
    let server_cwd_canonical = workspace
        .path()
        .canonicalize()
        .expect("canonicalize server cwd");
    let omitted = call_cargo_command_omitted_cwd(&client, "build", &[])
        .await
        .expect("call cargo_command without cwd");
    assert!(
        omitted.is_success(),
        "fake cargo build without cwd failed: {omitted:?}"
    );
    assert_eq!(canonical_pwd_record(&pwd_path), server_cwd_canonical);

    let explicit_null =
        call_cargo_command_with_cwd_value(&client, "build", &[], Some(serde_json::Value::Null))
            .await
            .expect("call cargo_command with explicit null cwd");
    assert!(
        explicit_null.is_success(),
        "fake cargo build with null cwd failed: {explicit_null:?}"
    );
    assert_eq!(canonical_pwd_record(&pwd_path), server_cwd_canonical);

    // Safety check remains first: blocked command with invalid cwd reports blocked error, not Invalid cwd.
    let prior_record =
        std::fs::read_to_string(&record_path).expect("record before blocked publish");
    let blocked_with_invalid =
        call_cargo_command_with_cwd(&client, "publish", &[], Some(&invalid_str))
            .await
            .expect("call blocked cargo with invalid cwd");
    assert!(
        !blocked_with_invalid.is_success(),
        "blocked command must fail"
    );
    assert_eq!(
        blocked_with_invalid.error.as_deref(),
        Some("Blocked dangerous cargo command: publish")
    );
    // Still no spawn from the blocked case.
    assert_eq!(canonical_pwd_record(&pwd_path), server_cwd_canonical);
    assert_eq!(std::fs::read_to_string(&record_path).unwrap(), prior_record);

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .expect("timed out closing cargo-mcp client")
        .expect("cargo-mcp client close failed");
}
