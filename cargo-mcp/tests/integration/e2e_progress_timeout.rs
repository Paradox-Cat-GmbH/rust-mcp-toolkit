use cmd_mcp::CmdResult;
use rmcp::{
    handler::client::ClientHandler,
    model::{
        CallToolRequest, CallToolRequestParams, ClientRequest, ProgressNotificationParam,
        ServerResult,
    },
    service::{NotificationContext, RoleClient},
};
use std::future::Future;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use test_support::{mcp, process, responses};
use tokio::sync::mpsc;

const LONG_HARNESS_TIMEOUT: Duration = Duration::from_secs(30);
const SHORT_HARNESS_TIMEOUT: Duration = Duration::from_secs(10);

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

fn fixture_request(target_dir: &TempDir) -> CallToolRequestParams {
    let manifest = format!(
        "{}/tests/fixtures/progress-fixture/Cargo.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    CallToolRequestParams::new("cargo_command").with_arguments(
        serde_json::json!({
            "command": "test",
            "args": ["--manifest-path", manifest, "--target-dir", target_dir.path(), "--offline", "--", "--nocapture"],
        })
        .as_object()
        .unwrap()
        .clone(),
    )
}

fn is_meaningful(n: &ProgressNotificationParam) -> bool {
    n.progress > 0.0 && n.message.as_deref().is_some_and(|m| !m.trim().is_empty())
}

#[cfg(unix)]
fn native_cargo_path() -> Option<PathBuf> {
    std::env::var_os("CARGO")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|dir| dir.join("cargo"))
                .find(|candidate| candidate.is_file())
        })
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
    let target_dir = TempDir::new().unwrap();
    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp"));
    command
        .args(["--timeout-seconds", "20"])
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    let mut client = mcp::spawn_stdio_with_handler(command, RecordingClient { progress_tx })
        .await
        .unwrap();

    let started = Instant::now();
    let handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(fixture_request(&target_dir))),
            Default::default(),
        )
        .await
        .unwrap();
    let token = handle.progress_token.clone();
    let mut response = Box::pin(handle.await_response());

    let first = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            res = &mut response => panic!("completed before in-flight progress: {res:?}"),
            progress = progress_rx.recv() => progress,
        }
    })
    .await
    .unwrap()
    .expect("progress message");
    assert_eq!(first.progress_token, token);
    assert!(is_meaningful(&first), "{first:?}");

    let server_response = tokio::time::timeout(LONG_HARNESS_TIMEOUT, &mut response)
        .await
        .unwrap()
        .unwrap();
    assert!(started.elapsed() > Duration::from_secs(1));
    let ServerResult::CallToolResult(result) = server_response else {
        panic!("unexpected MCP response");
    };
    let decoded: CmdResult =
        responses::decode_command_text(responses::single_text(&result)).unwrap();
    assert!(
        decoded.is_success() && decoded.error.is_none(),
        "{decoded:?}"
    );

    let mut notifications = vec![first];
    while let Ok(n) = progress_rx.try_recv() {
        notifications.push(n);
    }
    assert!(notifications.len() >= 2);
    assert!(
        notifications
            .iter()
            .all(|n| n.progress_token == token && n.progress > 0.0)
    );
    assert!(notifications.iter().any(is_meaningful));
    assert!(
        notifications
            .windows(2)
            .all(|p| p[1].progress > p[0].progress)
    );
    client.close().await.unwrap();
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
    let target_dir = TempDir::new().unwrap();
    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp"));
    command
        .args(["--timeout-seconds", "1"])
        .current_dir(env!("CARGO_MANIFEST_DIR"));

    #[cfg(unix)]
    let pid_marker = {
        let fake_bin = target_dir.path().join("fake-bin");
        let pid_marker = target_dir.path().join("cargo-child-pid.txt");
        let real_cargo = native_cargo_path().expect("native cargo");
        process::write_executable_script(
            &fake_bin.join("cargo"),
            "#!/bin/sh\nprintf '%s\\n' \"$$\" > \"$CARGO_MCP_PID_FILE\"\nexec \"$CARGO_MCP_REAL_CARGO\" \"$@\"\n",
        );
        command
            .env(
                "PATH",
                process::prepend_path(&fake_bin, std::env::var_os("PATH")),
            )
            .env("CARGO_MCP_PID_FILE", &pid_marker)
            .env("CARGO_MCP_REAL_CARGO", &real_cargo);
        pid_marker
    };

    let mut client = mcp::spawn_stdio_with_handler(command, RecordingClient { progress_tx })
        .await
        .unwrap();
    let started = Instant::now();
    let handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(fixture_request(&target_dir))),
            Default::default(),
        )
        .await
        .unwrap();
    let token = handle.progress_token.clone();
    let server_response = tokio::time::timeout(SHORT_HARNESS_TIMEOUT, handle.await_response())
        .await
        .unwrap()
        .unwrap();
    assert!(started.elapsed() < SHORT_HARNESS_TIMEOUT);

    let ServerResult::CallToolResult(result) = server_response else {
        panic!("unexpected MCP response");
    };
    let decoded: CmdResult =
        responses::decode_command_text(responses::single_text(&result)).unwrap();
    assert!(!decoded.is_success() && decoded.status.as_deref() == Some("timed_out"));
    assert!(
        decoded
            .error
            .as_deref()
            .unwrap()
            .contains("timed out after 1 seconds")
    );
    while let Ok(n) = progress_rx.try_recv() {
        assert_eq!(n.progress_token, token);
    }

    #[cfg(unix)]
    {
        let pid: u32 = std::fs::read_to_string(&pid_marker)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let alive = tokio::process::Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .output()
            .await
            .unwrap();
        assert!(
            !alive.status.success(),
            "timed-out direct child {pid} must be reaped"
        );
    }
    client.close().await.unwrap();
}
