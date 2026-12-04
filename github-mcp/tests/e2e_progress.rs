//! Verifies progress delivery through the production github-mcp stdio server.
#![cfg(unix)]

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;
#[path = "support/mod.rs"]
mod support;

use cmd_mcp::CmdResult;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, ClientRequest, ProgressNotificationParam, ServerResult,
};
use rmcp::service::{NotificationContext, RoleClient, ServiceExt};
use rmcp::transport::TokioChildProcess;
use serde_json::json;
use std::future::Future;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

use support::environment::{IsolatedEnvironment, write_executable};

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

// Requirement: (CMD-007) | specs/cmd/spec.md#requirement-cmd-007-nonblocking-progress-notifications
// Requests carrying progress tokens retain best-effort command-output updates.
// Scenario: (CMD-007-a) | specs/cmd/spec.md#scenario-progress-notifications-arrive-before-the-result
// A delayed fake gh command reports meaningful progress before its final result.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The production binary remains compatible with its default stdio transport.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// An rmcp 3.12 client establishes stdio with the rmcp 3.12 server and completes a call.
// Requirement: (GHMCP-001) | specs/github-mcp/spec.md#requirement-ghmcp-001-read-only-issue-and-pr-listing
// Read-only listings require no write mode or repository allow-list.
// Scenario: (GHMCP-001-c) | specs/github-mcp/spec.md#scenario-listing-works-without-write-mode
// Issue listing succeeds without write mode or an allow-list.
// Proves: a legacy rmcp client’s request progress token is honored by the migrated production server, with a meaningful progress event arriving before the final gh_command result.
// Flow: create a temporary fake gh that emits delayed output, launch the production binary over stdio with a scrubbed environment, send gh_command through an rmcp 3.12 client, assert token-bound progress wins before success, then close the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_client_receives_progress_before_gh_command_result()
-> Result<(), Box<dyn std::error::Error>> {
    let root = IsolatedEnvironment::new()?;

    let gh = root.path().join("gh");
    write_executable(
        &gh,
        "#!/bin/sh\nprintf 'first output\\n'\n/bin/sleep 0.3\nprintf 'second output\\n'\n/bin/sleep 0.3\nprintf 'done\\n'\n",
    )?;

    let root_path = root.path().to_owned();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_github-mcp"));
    root.configure_command(&mut command, &root_path)
        .args(["--timeout-seconds", "5"]);
    let transport = TokioChildProcess::new(command)?;
    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    let mut client = (RecordingClient { progress_tx }).serve(transport).await?;

    let request = CallToolRequestParams::new("gh_command").with_arguments(
        json!({"command":"issue", "args":["list"], "repo":"owner/repo"})
            .as_object()
            .unwrap()
            .clone(),
    );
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

    let first_progress = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::select! {
            response = &mut response => {
                panic!("github-mcp completed before in-flight progress: {response:?}");
            }
            progress = progress_rx.recv() => progress,
        }
    })
    .await?
    .ok_or("github-mcp closed before sending progress")?;
    assert_eq!(first_progress.progress_token, progress_token);
    assert!(first_progress.progress > 0.0, "{first_progress:?}");
    assert!(
        first_progress
            .message
            .as_deref()
            .is_some_and(|message| message.contains("first output")),
        "progress should include fake gh output: {first_progress:?}"
    );

    let server_response = tokio::time::timeout(Duration::from_secs(5), &mut response).await??;
    assert!(call_started.elapsed() >= Duration::from_millis(500));
    let tool_result = match server_response {
        ServerResult::CallToolResult(result) => result,
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    let command_result: CmdResult =
        command_response::decode_text(&tool_result.content[0].as_text().unwrap().text)?;
    assert!(command_result.is_success(), "{command_result:?}");
    assert!(command_result.output.join("\n").contains("second output"));

    tokio::time::timeout(Duration::from_secs(5), client.close()).await??;
    Ok(())
}
