#![cfg(unix)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

#[path = "../../cmd-mcp/tests/support/complete_stdio.rs"]
mod support;

use std::future::Future;
use std::path::Path;
use std::time::Duration;

use rmcp::handler::client::ClientHandler;
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, ClientRequest, ProgressNotificationParam, ServerResult,
};
use rmcp::service::{NotificationContext, RoleClient, RunningService, ServiceExt};
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use tempfile::TempDir;

const INVALID_OUTPUT_E2E_TIMEOUT: Duration = Duration::from_secs(30);
const INVALID_OUTPUT_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Default)]
struct TestClient;

impl ClientHandler for TestClient {
    fn on_progress(
        &self,
        _params: ProgressNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) -> impl Future<Output = ()> + Send + '_ {
        std::future::ready(())
    }
}

fn install_executable(path: &Path, script: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(path, script)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

async fn call_run_ffmpeg(
    client: &RunningService<RoleClient, TestClient>,
    args: &[&str],
) -> Result<String, Box<dyn std::error::Error>> {
    let args: Vec<String> = args.iter().map(|value| value.to_string()).collect();
    let request = CallToolRequestParams::new("run_ffmpeg").with_arguments(
        serde_json::json!({ "args": args })
            .as_object()
            .expect("run_ffmpeg arguments should be a JSON object")
            .clone(),
    );
    let request_handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(request)),
            Default::default(),
        )
        .await?;
    let response =
        tokio::time::timeout(INVALID_OUTPUT_E2E_TIMEOUT, request_handle.await_response()).await??;
    let tool_result = match response {
        ServerResult::CallToolResult(result) => result,
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    Ok(tool_result.content[0].as_text().unwrap().text.clone())
}

// Requirement: (CMD-004) | specs/cmd/spec.md#requirement-cmd-004-complete-public-tool-surface
// Product tools return complete output directly.
// Scenario: (CMD-004-a) | specs/cmd/spec.md#scenario-product-tools-return-complete-output-directly
// ffmpeg exposes no inspection tools or preview parameters and executes once.
// Requirement: (CMD-013) | specs/cmd/spec.md#requirement-cmd-013-readable-command-responses
// Command logs are plain text with physical newlines and no arrays.
// Scenario: (CMD-013-a) | specs/cmd/spec.md#scenario-plain-command-metadata-with-unchanged-streams
// Real command output is readable without changing stdout or stderr.
// Proves: the ffmpeg production MCP boundary returns complete long stdout and stderr as raw multiline text.
// Flow: discover tools, reject removed tools, execute a controlled child and validate its output file, compare exact streams, close.
#[tokio::test]
async fn complete_output() {
    support::verify(
        env!("CARGO_BIN_EXE_ffmpeg-mcp"),
        "ffmpeg",
        "run_ffmpeg",
        serde_json::json!({"args":["-i","input.h264","output.mp4"]}),
        false,
    )
    .await;
}

// Requirement: (FFMPEG-008) | specs/ffmpeg/spec.md#requirement-ffmpeg-008-post-run-output-validation
// A zero exit cannot override the required output-file postcondition.
// Scenario: (FFMPEG-008-b) | specs/ffmpeg/spec.md#scenario-reported-success-without-a-valid-output-fails
// A child producing no file fails without discarding either diagnostic stream.
// Requirement: (CMD-013) | specs/cmd/spec.md#requirement-cmd-013-readable-command-responses
// Failed postconditions retain readable command metadata and raw streams.
// Scenario: (CMD-013-a) | specs/cmd/spec.md#scenario-plain-command-metadata-with-unchanged-streams
// Failure does not wrap or escape the multiline diagnostics.
// Proves: postcondition failure preserves readable complete output and an honest zero process exit.
// Flow: start the production MCP with a controlled child that omits its output file, assert failure plus exact streams and one execution, close.
#[tokio::test]
async fn missing_output_preserves_diagnostics() {
    support::verify(
        env!("CARGO_BIN_EXE_ffmpeg-mcp"),
        "ffmpeg",
        "run_ffmpeg",
        serde_json::json!({"args":["-i","input.h264","output.mp4"]}),
        true,
    )
    .await;
}

// Requirement: (FFMPEG-008) | specs/ffmpeg/spec.md#requirement-ffmpeg-008-post-run-output-validation
// rejects every invalid output shape after a zero native-child exit
// Scenario: (FFMPEG-008-b) | specs/ffmpeg/spec.md#scenario-reported-success-without-a-valid-output-fails
// missing, empty, non-regular, and outside-sandbox outputs all fail postconditions
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// exercises the default stdio boundary
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// post-run output validation is exercised through the production stdio tool
// Proves: the production ffmpeg-mcp rejects zero-exit child reports that leave the output missing, empty, a directory, or outside the sandbox, while preserving the child's exit code and streams
// Flow: create a sandbox and an outside sentinel, launch the production server over stdio with a controlled ffmpeg child that reports success and produces each invalid output shape, assert each structured command result is unsuccessful with exit code zero and intact diagnostics, verify the outside sentinel is unchanged, and close
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reported_success_requires_a_valid_output() {
    let workspace = TempDir::new().expect("create ffmpeg postcondition workspace");
    let startup_dir = std::fs::canonicalize(workspace.path()).expect("canonicalize workspace");
    let sandbox = startup_dir.join("sandbox");
    std::fs::create_dir(&sandbox).expect("create output sandbox");
    let sandbox = std::fs::canonicalize(sandbox).expect("canonicalize output sandbox");
    std::fs::write(sandbox.join("input.h264"), b"controlled input")
        .expect("create controlled H264 input");

    let outside_output = startup_dir.join("outside.mp4");
    std::fs::write(&outside_output, b"outside sentinel").expect("create outside-sandbox sentinel");
    let record_path = startup_dir.join("ffmpeg-record.txt");
    let fake_bin = startup_dir.join("fake-bin");
    std::fs::create_dir(&fake_bin).expect("create controlled ffmpeg directory");
    let ffmpeg_fixture = "#!/bin/sh\n\
for last do :; done
printf '%s\\n' \"$last\" >> \"$FFMPEG_MCP_RECORD\"
printf 'fixture stdout\\n'
printf 'fixture stderr\\n' >&2
case \"$last\" in
  */missing.mp4) ;;
  */empty.mp4) : > \"$last\" ;;
  */directory.mp4) mkdir \"$last\" ;;
  */outside.mp4) ln -s \"$FFMPEG_MCP_OUTSIDE_FILE\" \"$last\" ;;
  *) exit 91 ;;
esac
exit 0
";
    install_executable(&fake_bin.join("ffmpeg"), ffmpeg_fixture)
        .expect("install controlled ffmpeg child");
    let child_path = format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_ffmpeg-mcp")).configure(|command| {
            command
                .current_dir(&sandbox)
                .env("PATH", &child_path)
                .env("FFMPEG_MCP_RECORD", &record_path)
                .env("FFMPEG_MCP_OUTSIDE_FILE", &outside_output);
        });
    let transport = TokioChildProcess::new(server_command).expect("start ffmpeg-mcp child");
    let mut client = TestClient
        .serve(transport)
        .await
        .expect("connect to ffmpeg-mcp stdio server");

    for (name, expected_error) in [
        (
            "missing.mp4",
            "ffmpeg reported success but did not create the output",
        ),
        (
            "empty.mp4",
            "ffmpeg reported success but created an empty output file",
        ),
        (
            "directory.mp4",
            "ffmpeg reported success but the output is not a regular file",
        ),
        (
            "outside.mp4",
            "resolves outside the server startup directory",
        ),
    ] {
        let result = call_run_ffmpeg(&client, &["-i", "input.h264", name])
            .await
            .unwrap_or_else(|error| panic!("run controlled ffmpeg for {name}: {error}"));
        assert!(
            result.starts_with("exit_code: 0"),
            "zero-exit child status must remain visible for {name}: {result}"
        );
        assert!(
            result.contains(expected_error),
            "zero-exit child with invalid {name} must fail with its postcondition: {result}"
        );
        assert!(
            result.contains("error: ffmpeg reported success but"),
            "invalid {name} diagnostic must identify ffmpeg's reported success: {result}"
        );
        assert!(
            !result.contains("status:"),
            "successful child must not gain abnormal status metadata: {result}"
        );
        assert!(result.contains("\n\nstdout:\nfixture stdout\n"), "{result}");
        assert!(result.contains("\n\nstderr:\nfixture stderr\n"), "{result}");
    }

    assert!(!sandbox.join("missing.mp4").exists());
    assert_eq!(std::fs::read(sandbox.join("empty.mp4")).unwrap(), b"");
    assert!(sandbox.join("directory.mp4").is_dir());
    let outside_link = sandbox.join("outside.mp4");
    assert!(
        std::fs::symlink_metadata(&outside_link)
            .expect("outside output path must be a symlink")
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::canonicalize(&outside_link).expect("resolve outside link"),
        outside_output
    );
    assert_eq!(
        std::fs::read(&outside_output).expect("outside sentinel must survive"),
        b"outside sentinel"
    );
    assert_eq!(
        std::fs::read_to_string(&record_path).expect("read child invocation records"),
        format!(
            "{}\n{}\n{}\n{}\n",
            sandbox.join("missing.mp4").display(),
            sandbox.join("empty.mp4").display(),
            sandbox.join("directory.mp4").display(),
            sandbox.join("outside.mp4").display(),
        )
    );

    tokio::time::timeout(INVALID_OUTPUT_CLEANUP_TIMEOUT, client.close())
        .await
        .expect("timed out closing ffmpeg-mcp client")
        .expect("ffmpeg-mcp client close failed");
}
