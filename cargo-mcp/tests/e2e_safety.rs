//! Black-box E2E coverage for cargo-mcp safety and startup parsing.

#[cfg(unix)]
#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;
use std::error::Error;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

#[cfg(unix)]
use std::path::{Path, PathBuf};

#[cfg(unix)]
use cmd_mcp::CmdResult;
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
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

async fn run_invalid_timeout(value: &str) -> Result<(ExitStatus, String), Box<dyn Error>> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-mcp"));
    command
        .arg("--timeout-seconds")
        .arg(value)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .kill_on_drop(true);
    let mut child = command.spawn()?;

    let status = match tokio::time::timeout(STARTUP_TIMEOUT, child.wait()).await {
        Ok(status) => status?,
        Err(error) => {
            child.kill().await?;
            tokio::time::timeout(CLEANUP_TIMEOUT, child.wait()).await??;
            return Err(format!("cargo-mcp startup timed out: {error}").into());
        }
    };

    let mut stderr = child
        .stderr
        .take()
        .ok_or("cargo-mcp startup stderr was not piped")?;
    let mut stderr_bytes = Vec::new();
    tokio::time::timeout(STARTUP_TIMEOUT, stderr.read_to_end(&mut stderr_bytes)).await??;

    Ok((status, String::from_utf8_lossy(&stderr_bytes).into_owned()))
}

// Requirement: (CARGO-001) | specs/cargo/spec.md#requirement-cargo-001-cargo-command-execution
// rejects invalid timeout configuration before serving
// Scenario: (CARGO-001-d) | specs/cargo/spec.md#scenario-invalid-timeout-values-fail-startup
// rejects invalid timeout configuration before serving
// Requirement: (CMD-001) | specs/cmd/spec.md#requirement-cmd-001-bounded-timeout-parser
// rejects timeout values outside the supported range
// Scenario: (CMD-001-b) | specs/cmd/spec.md#scenario-out-of-range-values-are-rejected
// rejects timeout values outside the supported range
// Scenario: (CMD-001-c) | specs/cmd/spec.md#scenario-non-numeric-values-are-rejected
// rejects non-numeric timeout input
// Proves: startup parser rejects invalid timeout values before the server starts
// Flow: launch the production binary as an external child for timeout values 0, 1801, the decimal u64::MAX value, and not-a-number, wait for each process under a bounded deadline, and assert the non-zero status plus the shared parser error in stderr
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_rejects_invalid_timeout_values_at_startup() {
    let cases = [
        ("0", "timeout seconds must be between 1 and 1800"),
        ("1801", "timeout seconds must be between 1 and 1800"),
        (
            "18446744073709551615",
            "timeout seconds must be between 1 and 1800",
        ),
        ("not-a-number", "invalid timeout seconds: not-a-number"),
    ];

    for (value, expected_error) in cases {
        let (status, stderr) = run_invalid_timeout(value)
            .await
            .unwrap_or_else(|error| panic!("invalid timeout case {value:?} failed: {error}"));
        assert!(!status.success(), "timeout value {value:?} was accepted");
        assert!(
            stderr.contains("error: invalid value") && stderr.contains(expected_error),
            "timeout value {value:?} did not report the shared parser error: {stderr}"
        );
    }
}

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
async fn call_cargo_command(
    client: &RunningService<RoleClient, TestClient>,
    command: &str,
    args: &[&str],
) -> Result<CmdResult, Box<dyn Error>> {
    let arguments = serde_json::json!({
        "command": command,
        "args": args,
    })
    .as_object()
    .ok_or("cargo command arguments should be a JSON object")?
    .clone();
    let request = CallToolRequestParams::new("cargo_command").with_arguments(arguments);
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
fn read_record(path: &Path) -> String {
    std::fs::read_to_string(path).expect("fake cargo must record its invocation")
}

#[cfg(unix)]
fn assert_record(path: &Path, expected: &[String]) -> String {
    let record = read_record(path);
    let recorded: Vec<String> = record.lines().map(str::to_owned).collect();
    assert_eq!(recorded, expected, "fake cargo received unexpected argv");
    record
}

#[cfg(unix)]
fn assert_error_only(result: &CmdResult, expected_error: &str) {
    assert_eq!(result.error.as_deref(), Some(expected_error));
    assert_eq!(result.exit_code, None);
    assert_eq!(result.status, None);
    assert!(result.output.is_empty());
    assert!(result.stderr.is_empty());
}

#[cfg(unix)]
async fn start_cargo_mcp_with_recording_fake(
    workspace: &TempDir,
) -> Result<(RunningService<RoleClient, TestClient>, PathBuf), Box<dyn Error>> {
    let fake_bin = workspace.path().join("bin");
    std::fs::create_dir(&fake_bin)?;
    let record_path = workspace.path().join("cargo-record.txt");
    install_executable(
        &fake_bin.join("cargo"),
        r#"#!/bin/sh
{
  printf 'argc=%s\n' "$#"
  for arg in "$@"; do
    printf 'arg=%s\n' "$arg"
  done
} > "$FAKE_CARGO_RECORD"
printf 'fake-cargo-output\n'
"#,
    )?;

    let path_with_fake = path_with_fake(&fake_bin);
    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp")).configure(|command| {
            command
                .arg("--timeout-seconds")
                .arg("10")
                .env("PATH", path_with_fake)
                .env("FAKE_CARGO_RECORD", &record_path)
                .current_dir(workspace.path());
        });
    let transport = TokioChildProcess::new(server_command)?;
    let client = tokio::time::timeout(REQUEST_TIMEOUT, TestClient.serve(transport)).await??;
    Ok((client, record_path))
}

// Requirement: (CARGO-001) | specs/cargo/spec.md#requirement-cargo-001-cargo-command-execution
// preserves the fake cargo argv
// Scenario: (CARGO-001-a) | specs/cargo/spec.md#scenario-subcommand-and-arguments-are-forwarded-directly
// preserves the fake cargo argv
// Scenario: (CARGO-001-b) | specs/cargo/spec.md#scenario-shell-metacharacters-stay-literal
// keeps shell payloads literal
// Requirement: (CARGO-002) | specs/cargo/spec.md#requirement-cargo-002-blocked-cargo-commands
// rejects dangerous commands before spawn
// Scenario: (CARGO-002-a) | specs/cargo/spec.md#scenario-blocked-command-returns-an-error-without-spawning
// rejects dangerous commands before spawn
// Scenario: (CARGO-002-b) | specs/cargo/spec.md#scenario-aliases-of-blocked-commands-are-blocked
// rejects blocked command aliases
// Scenario: (CARGO-002-c) | specs/cargo/spec.md#scenario-allowed-commands-pass-the-safety-check
// runs safe commands through cargo
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The production server communicates through stdio.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The client starts the server without an HTTP bind.
// Proves: allowed cargo subcommands and arguments are forwarded literally while dangerous commands are rejected before spawn over the stdio boundary
// Flow: create an isolated temporary workspace with an executable fake cargo first on PATH, call build with ordinary arguments and one shell-metacharacter payload, assert its exact recorded argv and literal marker behavior, then call clippy and assert it reaches the fake; finally call publish, rm, and remove, asserting each exact safety error and an unchanged invocation record
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_forwards_literal_arguments_and_blocks_dangerous_commands() {
    let workspace = TempDir::new().expect("create temporary cargo workspace");
    let marker = workspace.path().join("shell-marker");
    let payload = format!("literal ; && $(touch {}) with space", marker.display());
    let (mut client, record_path) = start_cargo_mcp_with_recording_fake(&workspace)
        .await
        .expect("start cargo-mcp with recording fake");

    let build_args = ["--release", "--package", "my-crate", payload.as_str()];
    let build = call_cargo_command(&client, "build", &build_args)
        .await
        .expect("call cargo_command build");
    assert!(build.is_success(), "fake cargo build failed: {build:?}");
    assert_eq!(build.output, vec!["fake-cargo-output\n"]);
    assert!(build.error.is_none());
    assert!(!marker.exists(), "the payload must not be shell-evaluated");

    let build_record = assert_record(
        &record_path,
        &[
            "argc=5".to_string(),
            "arg=build".to_string(),
            "arg=--release".to_string(),
            "arg=--package".to_string(),
            "arg=my-crate".to_string(),
            format!("arg={payload}"),
        ],
    );

    let clippy = call_cargo_command(&client, "clippy", &["--all-targets"])
        .await
        .expect("call cargo_command clippy");
    assert!(clippy.is_success(), "fake cargo clippy failed: {clippy:?}");
    assert_eq!(clippy.output, vec!["fake-cargo-output\n"]);
    assert!(clippy.error.is_none());
    let allowed_record = assert_record(
        &record_path,
        &[
            "argc=2".to_string(),
            "arg=clippy".to_string(),
            "arg=--all-targets".to_string(),
        ],
    );
    assert_ne!(allowed_record, build_record);

    for (command, args, expected_error) in [
        (
            "publish",
            &["--allow-dirty"][..],
            "Blocked dangerous cargo command: publish",
        ),
        ("rm", &[][..], "Blocked dangerous cargo command: rm"),
        ("remove", &[][..], "Blocked dangerous cargo command: remove"),
    ] {
        let blocked = call_cargo_command(&client, command, args)
            .await
            .unwrap_or_else(|error| panic!("call blocked cargo_command {command}: {error}"));
        assert!(
            !blocked.is_success(),
            "{command} must be blocked: {blocked:?}"
        );
        assert_error_only(&blocked, expected_error);
        assert_eq!(read_record(&record_path), allowed_record);
    }

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .expect("timed out closing cargo-mcp client")
        .expect("cargo-mcp client close failed");
}

#[expect(
    clippy::too_many_lines,
    reason = "one production-MCP E2E covers the related command-safety scenarios"
)]
// Requirement: (CARGO-002) | specs/cargo/spec.md#requirement-cargo-002-blocked-cargo-commands
// Cargo command names are restricted to the fixed approved set.
// Scenario: (CARGO-002-e) | specs/cargo/spec.md#scenario-unapproved-command-names-fail-before-execution
// Leading-option, empty, custom plugin, alias, and unapproved help-target names fail before spawn.
// Requirement: (CARGO-002) | specs/cargo/spec.md#requirement-cargo-002-blocked-cargo-commands
// Caller-supplied Cargo configuration overrides are rejected.
// Scenario: (CARGO-002-f) | specs/cargo/spec.md#scenario-cargo-configuration-overrides-fail-before-execution
// Pre-separator runner and alias --config overrides fail without invoking Cargo.
// Requirement: (CARGO-002) | specs/cargo/spec.md#requirement-cargo-002-blocked-cargo-commands
// Arguments following the Cargo option terminator remain literal.
// Scenario: (CARGO-002-g) | specs/cargo/spec.md#scenario-post-separator-arguments-remain-literal
// A post-separator --config-like test argument is passed unchanged and not evaluated.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The production server communicates through stdio.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The client starts the server without an HTTP bind.
// Proves: the production stdio tool rejects global-option command names, empty and unapproved commands/help targets, and caller Cargo configuration overrides without spawning; approved audit/deny plugins and root help discovery remain available; post-separator arguments are forwarded literally.
// Flow: launch the production cargo-mcp binary with a fake cargo recorder, call unapproved command and help-target cases plus runner and alias --config overrides and assert their exact error-only responses with no recorder file or sentinel, then call audit, deny, help discovery, and test with a --config-like argument after `--`, assert exact argv for each allowed call, and verify the sentinel remains untouched.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_enforces_command_allowlist_and_config_boundary() {
    let workspace = TempDir::new().expect("create temporary cargo workspace");
    let sentinel = workspace.path().join("cargo-config-sentinel");
    let (mut client, record_path) = start_cargo_mcp_with_recording_fake(&workspace)
        .await
        .expect("start cargo-mcp with recording fake");

    for (command, args, expected_error) in [
        ("--config", &[][..], "Unapproved cargo command: --config"),
        ("", &[][..], "Unapproved cargo command: <empty>"),
        (
            "custom-alias",
            &[][..],
            "Unapproved cargo command: custom-alias",
        ),
        (
            "custom-plugin",
            &[][..],
            "Unapproved cargo command: custom-plugin",
        ),
        (
            "help",
            &["custom-plugin"][..],
            "Unapproved cargo help target: custom-plugin",
        ),
    ] {
        let rejected = call_cargo_command(&client, command, args)
            .await
            .unwrap_or_else(|error| panic!("call unapproved cargo command {command:?}: {error}"));
        assert_error_only(&rejected, expected_error);
        assert!(
            !record_path.exists(),
            "unapproved command {command:?} must not spawn fake cargo"
        );
    }

    let runner_override = format!(
        "target.x86_64-unknown-linux-gnu.runner='touch {}'",
        sentinel.display()
    );
    let runner = call_cargo_command(&client, "build", &["--config", &runner_override])
        .await
        .expect("call cargo_command with runner config override");
    assert_error_only(&runner, "Cargo --config overrides are blocked");
    assert!(
        !record_path.exists(),
        "runner override must not spawn cargo"
    );
    assert!(
        !sentinel.exists(),
        "runner override must not touch the sentinel"
    );

    let alias_override = format!("--config=alias.sentinel='!touch {}'", sentinel.display());
    let alias = call_cargo_command(&client, "build", &[alias_override.as_str()])
        .await
        .expect("call cargo_command with alias config override");
    assert_error_only(&alias, "Cargo --config overrides are blocked");
    assert!(!record_path.exists(), "alias override must not spawn cargo");
    assert!(
        !sentinel.exists(),
        "alias override must not touch the sentinel"
    );

    for (command, args) in [
        ("audit", &[][..]),
        ("deny", &[][..]),
        ("help", &[][..]),
        ("help", &["--help"][..]),
        ("help", &["-h"][..]),
        ("help", &["build"][..]),
    ] {
        let allowed = call_cargo_command(&client, command, args)
            .await
            .unwrap_or_else(|error| panic!("call approved cargo command {command:?}: {error}"));
        assert!(allowed.is_success(), "approved command failed: {allowed:?}");
        assert_eq!(allowed.output, vec!["fake-cargo-output\n"]);
        assert!(allowed.error.is_none());
        let mut expected = vec![format!("argc={}", args.len() + 1), format!("arg={command}")];
        expected.extend(args.iter().map(|arg| format!("arg={arg}")));
        assert_record(&record_path, &expected);
    }

    let post_separator = format!("--config=alias.sentinel='!touch {}'", sentinel.display());
    let post_separator_result =
        call_cargo_command(&client, "test", &["--", post_separator.as_str()])
            .await
            .expect("call cargo test with a post-separator config-like argument");
    assert!(
        post_separator_result.is_success(),
        "post-separator argument must pass through: {post_separator_result:?}"
    );
    assert_eq!(post_separator_result.output, vec!["fake-cargo-output\n"]);
    assert!(post_separator_result.error.is_none());
    assert_record(
        &record_path,
        &[
            "argc=3".to_owned(),
            "arg=test".to_owned(),
            "arg=--".to_owned(),
            format!("arg={post_separator}"),
        ],
    );
    assert!(
        !sentinel.exists(),
        "literal argument must not touch the sentinel"
    );

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .expect("timed out closing cargo-mcp client")
        .expect("cargo-mcp client close failed");
}

// Requirement: (CMD-016) | specs/cmd/spec.md#requirement-cmd-016-sensitive-caller-arguments-in-diagnostics
// The production cargo-mcp stdio wrapper excludes caller arguments from timing diagnostics without changing native output returned over MCP.
// Scenario: (CMD-016-a) | specs/cmd/spec.md#scenario-caller-arguments-stay-out-of-stderr-diagnostics
// A blocked request containing synthetic credential/path markers does not log them, while an allowed fake cargo build returns its stdout marker.
// Proves: the real cargo-mcp binary logs timing metadata but not synthetic caller arguments to stderr and preserves an allowed native command's stdout over MCP.
// Flow: create an isolated workspace with fake cargo and a temporary stderr file, start the production binary as an SDK-managed stdio child, send a blocked publish request with synthetic credential and private-path arguments followed by an allowed build, assert the safety error, exact fake-cargo argv and unchanged stdout marker, close the client to stop the child, then inspect captured stderr for timing metadata and absence of both markers.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_does_not_log_caller_arguments() {
    const CREDENTIAL_MARKER: &str = "credential=synthetic-credential-marker";
    const PRIVATE_PATH_MARKER: &str = "/private/syntheticpath-marker/repository";

    let workspace = TempDir::new().expect("create temporary cargo workspace");
    let fake_bin = workspace.path().join("bin");
    std::fs::create_dir(&fake_bin).expect("create fake cargo directory");
    let record_path = workspace.path().join("cargo-record.txt");
    let fake_cargo = fake_bin.join("cargo");
    install_executable(
        &fake_cargo,
        r#"#!/bin/sh
{
  printf 'argc=%s\n' "$#"
  for arg in "$@"; do
    printf 'arg=%s\n' "$arg"
  done
} > "$FAKE_CARGO_RECORD"
printf 'native-cargo-stdout-marker\n'
"#,
    )
    .expect("install fake cargo");

    let stderr_path = workspace.path().join("cargo-mcp.stderr");
    let path_with_fake = path_with_fake(&fake_bin);
    let mut server_command = Command::new("/bin/sh");
    server_command
        .args([
            "-c",
            r#"exec "$CARGO_MCP_E2E_BINARY" --timeout-seconds 10 2>"$CARGO_MCP_E2E_STDERR""#,
        ])
        .env("CARGO_MCP_E2E_BINARY", env!("CARGO_BIN_EXE_cargo-mcp"))
        .env("CARGO_MCP_E2E_STDERR", &stderr_path)
        .env("PATH", &path_with_fake)
        .env("FAKE_CARGO_RECORD", &record_path)
        .current_dir(workspace.path());
    let transport = TokioChildProcess::new(server_command).expect("start cargo-mcp child");
    let mut client = tokio::time::timeout(REQUEST_TIMEOUT, TestClient.serve(transport))
        .await
        .expect("timed out connecting to cargo-mcp stdio server")
        .expect("connect to cargo-mcp stdio server");

    let blocked = call_cargo_command(
        &client,
        "publish",
        &[
            "--token",
            CREDENTIAL_MARKER,
            "--config",
            PRIVATE_PATH_MARKER,
        ],
    )
    .await
    .expect("call blocked cargo_command publish");
    assert!(
        !blocked.is_success(),
        "publish was not blocked: {blocked:?}"
    );
    assert_eq!(
        blocked.error.as_deref(),
        Some("Blocked dangerous cargo command: publish")
    );
    assert!(
        !record_path.exists(),
        "blocked publish must not spawn fake cargo"
    );

    let build = call_cargo_command(&client, "build", &[])
        .await
        .expect("call allowed cargo_command build");
    assert!(build.is_success(), "fake cargo build failed: {build:?}");
    assert_eq!(build.output, vec!["native-cargo-stdout-marker\n"]);
    assert!(build.error.is_none());
    assert_record(&record_path, &["argc=1".to_owned(), "arg=build".to_owned()]);

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .expect("timed out closing cargo-mcp client")
        .expect("cargo-mcp client close failed");

    let stderr = std::fs::read_to_string(&stderr_path).expect("read cargo-mcp stderr capture");
    assert!(
        stderr.contains("cargo_mcp: starting MCP server"),
        "{stderr}"
    );
    assert!(
        stderr.contains("cargo-mcp: tool=cargo_command starting"),
        "{stderr}"
    );
    assert!(
        stderr.contains("cargo-mcp: tool=cargo_command finished in"),
        "{stderr}"
    );
    assert!(!stderr.contains(CREDENTIAL_MARKER), "{stderr}");
    assert!(!stderr.contains(PRIVATE_PATH_MARKER), "{stderr}");
}
