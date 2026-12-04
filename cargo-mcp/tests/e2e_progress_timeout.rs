//! End-to-end coverage for the real cargo-mcp stdio server.
//!
//! Both cases run by default under ordinary `cargo test -p cargo-mcp` (neither
//! is marked `#[ignore]`): the success case runs the fixture for about two
//! seconds, while the timeout case waits for a real one-second command
//! timeout.

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;
use std::future::Future;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cmd_mcp::CmdResult;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, ClientRequest, ProgressNotificationParam, ServerResult,
};
use rmcp::service::{NotificationContext, RoleClient, ServiceExt};
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use tokio::sync::mpsc;

const LONG_COMMAND_TIMEOUT_SECONDS: u64 = 20;
const LONG_HARNESS_TIMEOUT: Duration = Duration::from_secs(30);
const SHORT_COMMAND_TIMEOUT_SECONDS: u64 = 1;
const SHORT_HARNESS_TIMEOUT: Duration = Duration::from_secs(10);
const PROGRESS_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

struct FixtureTargetDir {
    path: PathBuf,
}

impl FixtureTargetDir {
    fn new(case_name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "cargo-mcp-progress-fixture-{}-{case_name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        Self { path }
    }

    fn argument(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for FixtureTargetDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[derive(Clone)]
struct RecordingClient {
    progress_tx: mpsc::UnboundedSender<ProgressNotificationParam>,
}

impl ClientHandler for RecordingClient {
    fn on_progress(
        &self,
        params: ProgressNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) -> impl Future<Output = ()> + Send + '_ {
        let _ = self.progress_tx.send(params);
        std::future::ready(())
    }
}

fn fixture_manifest() -> String {
    format!(
        "{}/tests/fixtures/progress-fixture/Cargo.toml",
        env!("CARGO_MANIFEST_DIR")
    )
}

#[cfg(unix)]
fn native_cargo_path() -> Option<PathBuf> {
    std::env::var_os("CARGO")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| {
            let path = std::env::var_os("PATH")?;
            std::env::split_paths(&path)
                .map(|directory| directory.join("cargo"))
                .find(|candidate| candidate.is_file())
        })
}

#[cfg(unix)]
fn install_executable(path: &std::path::Path, script: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(path, script)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(unix)]
async fn assert_process_reaped(pid: u32) -> Result<(), Box<dyn std::error::Error>> {
    let output = tokio::process::Command::new("/bin/kill")
        .arg("-0")
        .arg(pid.to_string())
        .output()
        .await?;
    assert!(
        !output.status.success(),
        "timed-out direct child {pid} must be killed and reaped"
    );
    Ok(())
}

fn fixture_request(fixture_manifest: &str, target_dir: &FixtureTargetDir) -> CallToolRequestParams {
    CallToolRequestParams::new("cargo_command").with_arguments(
        serde_json::json!({
            "command": "test",
            "args": [
                "--manifest-path",
                fixture_manifest,
                "--target-dir",
                target_dir.argument(),
                "--offline",
                "--",
                "--nocapture"
            ],
        })
        .as_object()
        .expect("fixture arguments should be a JSON object")
        .clone(),
    )
}

fn is_meaningful_output_progress(notification: &ProgressNotificationParam) -> bool {
    notification.progress > 0.0
        && notification
            .message
            .as_deref()
            .is_some_and(|message| !message.trim().is_empty())
}

async fn run_long_success_case() -> Result<(), Box<dyn std::error::Error>> {
    let fixture_manifest = fixture_manifest();
    let target_dir = FixtureTargetDir::new("long-success");

    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    let client_handler = RecordingClient { progress_tx };
    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp")).configure(|command| {
            command
                .arg("--timeout-seconds")
                .arg(LONG_COMMAND_TIMEOUT_SECONDS.to_string())
                .current_dir(env!("CARGO_MANIFEST_DIR"));
        });
    let transport = TokioChildProcess::new(server_command)?;
    let mut client = client_handler.serve(transport).await?;

    let request = fixture_request(&fixture_manifest, &target_dir);

    let call_started = Instant::now();
    let request_handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(request)),
            Default::default(),
        )
        .await?;
    let progress_token = request_handle.progress_token.clone();
    let mut response = Box::pin(request_handle.await_response());

    // Poll the final response and progress notification together. If the
    // response wins, the server completed before the client observed progress.
    let first_progress = tokio::time::timeout(PROGRESS_WAIT_TIMEOUT, async {
        tokio::select! {
            response = &mut response => {
                panic!("cargo-mcp completed before sending in-flight progress: {response:?}");
            }
            progress = progress_rx.recv() => progress,
        }
    })
    .await?
    .ok_or("cargo-mcp closed before sending progress")?;
    assert_eq!(first_progress.progress_token, progress_token);
    assert!(
        is_meaningful_output_progress(&first_progress),
        "first progress notification should include meaningful output content: {first_progress:?}"
    );

    let server_response = tokio::time::timeout(LONG_HARNESS_TIMEOUT, &mut response).await??;
    let elapsed = call_started.elapsed();
    assert!(
        elapsed > Duration::from_secs(SHORT_COMMAND_TIMEOUT_SECONDS),
        "fixture completed too quickly to demonstrate in-flight progress: {elapsed:?}"
    );

    let tool_result = match server_response {
        ServerResult::CallToolResult(result) => result,
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    let command_result: CmdResult =
        command_response::decode_text(&tool_result.content[0].as_text().unwrap().text)?;
    assert!(
        command_result.is_success(),
        "fixture command failed: {command_result:?}"
    );
    assert!(command_result.error.is_none());

    let mut notifications = vec![first_progress];
    while let Ok(notification) = progress_rx.try_recv() {
        notifications.push(notification);
    }
    assert!(
        notifications.len() >= 2,
        "expected multiple notifications/progress messages, got {}",
        notifications.len()
    );
    assert!(
        notifications
            .iter()
            .all(|notification| notification.progress_token == progress_token),
        "progress notifications must belong to this request: {notifications:?}"
    );
    // `message` is optional in the MCP progress contract. Cargo can therefore
    // legitimately produce a progress notification for a blank output line;
    // require a meaningful output message at least once, not on every event.
    assert!(
        notifications
            .iter()
            .all(|notification| notification.progress > 0.0),
        "progress values should be positive: {notifications:?}"
    );
    assert!(
        notifications.iter().any(is_meaningful_output_progress),
        "expected at least one meaningful output-progress notification: {notifications:?}"
    );
    assert!(
        notifications
            .windows(2)
            .all(|pair| pair[1].progress > pair[0].progress),
        "progress must increase in received order; first invalid pair: {:?}; notifications: {notifications:?}",
        notifications
            .windows(2)
            .find(|pair| pair[1].progress <= pair[0].progress)
    );

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing cargo-mcp client")??;
    Ok(())
}

// Requirement: (CMD-007) | specs/cmd/spec.md#requirement-cmd-007-nonblocking-progress-notifications
// streams output progress before completion
// Scenario: (CMD-007-a) | specs/cmd/spec.md#scenario-progress-notifications-arrive-before-the-result
// streams output progress before completion
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// exercises the default stdio boundary
// Proves: pending cargo_command call streams notifications/progress messages carrying the request's progress token before the final tool result under the configured hard deadline
// Flow: launch the real cargo-mcp binary as an rmcp stdio child with a 20-second command timeout, call cargo_command on the local fixture which emits flushed lines every 100 ms for about two seconds, and require meaningful progress with the request token before success and strictly increasing progress values
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_reports_progress_before_success() {
    tokio::time::timeout(LONG_HARNESS_TIMEOUT, run_long_success_case())
        .await
        .expect("the test harness must outlive the long-running fixture")
        .expect("real cargo-mcp progress test failed");
}

async fn run_short_timeout_case() -> Result<(), Box<dyn std::error::Error>> {
    let fixture_manifest = fixture_manifest();
    let target_dir = FixtureTargetDir::new("short-timeout");

    #[cfg(unix)]
    let pid_marker = {
        let fake_bin = target_dir.path.join("fake-bin");
        std::fs::create_dir_all(&fake_bin)?;
        let pid_marker = target_dir.path.join("cargo-child-pid.txt");
        let real_cargo = native_cargo_path().ok_or("could not resolve native cargo binary")?;
        let wrapper = "#!/bin/sh\nprintf '%s\\n' \"$$\" > \"$CARGO_MCP_PID_FILE\"\nexec \"$CARGO_MCP_REAL_CARGO\" \"$@\"\n";
        install_executable(&fake_bin.join("cargo"), wrapper)?;
        (fake_bin, pid_marker, real_cargo)
    };

    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    let client_handler = RecordingClient { progress_tx };
    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp")).configure(|command| {
            command
                .arg("--timeout-seconds")
                .arg(SHORT_COMMAND_TIMEOUT_SECONDS.to_string())
                .current_dir(env!("CARGO_MANIFEST_DIR"));
            #[cfg(unix)]
            {
                let (fake_bin, pid_marker, real_cargo) = &pid_marker;
                command
                    .env(
                        "PATH",
                        format!(
                            "{}:{}",
                            fake_bin.display(),
                            std::env::var("PATH").unwrap_or_default()
                        ),
                    )
                    .env("CARGO_MCP_PID_FILE", pid_marker)
                    .env("CARGO_MCP_REAL_CARGO", real_cargo);
            }
        });
    let transport = TokioChildProcess::new(server_command)?;
    let mut client = client_handler.serve(transport).await?;

    let request = fixture_request(&fixture_manifest, &target_dir);
    let call_started = Instant::now();
    let request_handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(request)),
            Default::default(),
        )
        .await?;
    let progress_token = request_handle.progress_token.clone();
    let server_response =
        tokio::time::timeout(SHORT_HARNESS_TIMEOUT, request_handle.await_response()).await??;
    let elapsed = call_started.elapsed();
    assert!(
        elapsed < SHORT_HARNESS_TIMEOUT,
        "configured timeout should return under the short harness bound: {elapsed:?}"
    );

    let tool_result = match server_response {
        ServerResult::CallToolResult(result) => result,
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    let command_result: CmdResult =
        command_response::decode_text(&tool_result.content[0].as_text().unwrap().text)?;
    assert!(
        !command_result.is_success(),
        "timed-out fixture unexpectedly succeeded"
    );
    assert_eq!(command_result.status.as_deref(), Some("timed_out"));
    let error = command_result
        .error
        .as_deref()
        .ok_or("timed-out fixture response did not include an error")?;
    assert!(
        error.contains(&format!(
            "timed out after {SHORT_COMMAND_TIMEOUT_SECONDS} seconds"
        )),
        "timeout response did not contain the configured timeout: {error}"
    );

    // Drain any notifications already delivered and verify their token when
    // the fixture reached its first output before the one-second deadline.
    while let Ok(notification) = progress_rx.try_recv() {
        assert_eq!(notification.progress_token, progress_token);
    }

    #[cfg(unix)]
    {
        let (_, pid_marker, _) = &pid_marker;
        let pid = std::fs::read_to_string(pid_marker)
            .expect("cargo wrapper must record its PID before exec")
            .trim()
            .parse::<u32>()?;
        assert_process_reaped(pid).await?;
    }

    tokio::time::timeout(CLEANUP_TIMEOUT, client.close())
        .await
        .map_err(|_| "timed out closing cargo-mcp client")??;
    Ok(())
}

// Requirement: (CARGO-001) | specs/cargo/spec.md#requirement-cargo-001-cargo-command-execution
// reports the configured command deadline
// Scenario: (CARGO-001-c) | specs/cargo/spec.md#scenario-long-running-commands-report-the-configured-deadline
// reports the configured command deadline
// Requirement: (CMD-008) | specs/cmd/spec.md#requirement-cmd-008-timeout-kill-and-reap
// reports timeout at the configured deadline
// Scenario: (CMD-008-a) | specs/cmd/spec.md#scenario-deadline-expiry-reports-the-configured-timeout
// reports the configured timeout after the direct child has been killed and reaped
// Requirement: (CMD-001) | specs/cmd/spec.md#requirement-cmd-001-bounded-timeout-parser
// A valid CLI timeout reaches the production command deadline.
// Scenario: (CMD-001-a) | specs/cmd/spec.md#scenario-valid-timeout-values-are-accepted
// The response names the configured one-second timeout.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// exercises the default stdio boundary
// Proves: long-running cargo_command reports the configured timeout deadline over stdio and, on Unix, the marker-recorded direct cargo child no longer exists when the result returns
// Flow: launch the real cargo-mcp binary as an rmcp stdio child with --timeout-seconds 1 and call cargo_command on the fixture emitting output every 100 ms for about two seconds; on Unix, resolve the native cargo executable behind a recording PATH wrapper that execs it, then assert the timed-out result names the deadline and the recorded PID is gone, while any progress notifications retain the request token
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_cargo_mcp_returns_configured_timeout() {
    tokio::time::timeout(SHORT_HARNESS_TIMEOUT, run_short_timeout_case())
        .await
        .expect("the short timeout harness must finish promptly")
        .expect("real cargo-mcp timeout test failed");
}
