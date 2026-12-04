//! End-to-end coverage for stdout from a completed failing `cargo fmt --check`.

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;
use std::error::Error;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cmd_mcp::CmdResult;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{CallToolRequest, CallToolRequestParams, ClientRequest, ServerResult};
use rmcp::service::ServiceExt;
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const HARNESS_TIMEOUT: Duration = Duration::from_secs(45);

struct FixtureCrate {
    path: PathBuf,
}

impl FixtureCrate {
    fn new() -> Result<Self, Box<dyn Error>> {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("system clock is before the Unix epoch: {error}"))?
            .as_nanos();
        let base = std::env::temp_dir();

        for attempt in 0..16 {
            let path = base.join(format!(
                "cargo-mcp-fmt-failure-{}-{timestamp}-{attempt}",
                std::process::id()
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    return Ok(Self { path });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }

        Err("could not create a unique cargo fmt fixture directory".into())
    }

    fn write_sources(&self) -> Result<(), Box<dyn Error>> {
        std::fs::create_dir(self.path.join("src"))?;
        std::fs::write(
            self.path.join("Cargo.toml"),
            "[package]\nname = \"fmt_failure_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )?;
        std::fs::write(
            self.path.join("src/main.rs"),
            "fn main(){println!(\"format me\");}\n",
        )?;
        Ok(())
    }

    fn manifest_argument(&self) -> Result<String, Box<dyn Error>> {
        Ok(self
            .path
            .join("Cargo.toml")
            .canonicalize()?
            .to_string_lossy()
            .into_owned())
    }

    async fn cleanup(self) -> Result<(), Box<dyn Error>> {
        let path = self.path;
        tokio::time::timeout(
            CLEANUP_TIMEOUT,
            tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error),
            }),
        )
        .await???;
        Ok(())
    }
}

#[derive(Clone, Default)]
struct TestClient;

impl ClientHandler for TestClient {}

async fn run_fmt_failure_case(
    fixture: &FixtureCrate,
) -> Result<(CmdResult, String, std::process::Output), Box<dyn Error>> {
    fixture.write_sources()?;
    let manifest = fixture.manifest_argument()?;

    let native_output = tokio::process::Command::new("cargo")
        .args(["fmt", "--check", "--manifest-path"])
        .arg(&manifest)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .kill_on_drop(true)
        .output()
        .await?;

    let server_command =
        tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp")).configure(|command| {
            command.current_dir(env!("CARGO_MANIFEST_DIR"));
        });
    let transport = TokioChildProcess::new(server_command)?;
    let mut client = TestClient.serve(transport).await?;

    let arguments = serde_json::json!({
        "command": "fmt",
        "args": ["--check", "--manifest-path", manifest]
    })
    .as_object()
    .ok_or_else(|| std::io::Error::other("cargo fmt arguments should be a JSON object"))?
    .clone();
    let request = CallToolRequestParams::new("cargo_command").with_arguments(arguments);

    let response_result: Result<ServerResult, Box<dyn Error>> = async {
        let request_handle = tokio::time::timeout(
            REQUEST_TIMEOUT,
            client.peer().send_cancellable_request(
                ClientRequest::CallToolRequest(CallToolRequest::new(request)),
                Default::default(),
            ),
        )
        .await??;
        Ok(tokio::time::timeout(REQUEST_TIMEOUT, request_handle.await_response()).await??)
    }
    .await;

    let close_result: Result<(), Box<dyn Error>> =
        match tokio::time::timeout(CLEANUP_TIMEOUT, client.close()).await {
            Ok(result) => result.map(|_| ()).map_err(|error| error.into()),
            Err(error) => Err(error.into()),
        };

    let response = match (response_result, close_result) {
        (Ok(response), Ok(())) => response,
        (Err(request_error), Ok(())) => return Err(request_error),
        (Ok(_), Err(close_error)) => return Err(close_error),
        (Err(request_error), Err(close_error)) => {
            return Err(format!(
                "cargo-mcp request failed: {request_error}; server close failed: {close_error}"
            )
            .into());
        }
    };

    let raw_response = match response {
        ServerResult::CallToolResult(result) => result.content[0].as_text().unwrap().text.clone(),
        other => return Err(format!("unexpected MCP response: {other:?}").into()),
    };
    let command_result = command_response::decode_text(&raw_response)?;
    Ok((command_result, raw_response, native_output))
}

fn assert_fmt_failure_result(command_result: &CmdResult) {
    assert!(
        !command_result.is_success(),
        "cargo fmt unexpectedly succeeded"
    );
    assert!(
        !command_result.output.is_empty(),
        "failed stdout was discarded"
    );
    let output = command_result.output.join("\n");
    assert!(
        output.contains("Diff in ") && output.contains("main.rs"),
        "expected rustfmt diff/file evidence in stdout, got: {output}"
    );
    assert_eq!(command_result.exit_code, Some(1));
    assert!(command_result.stderr.is_empty());
    assert_eq!(
        command_result.error.as_deref(),
        Some("cargo fmt failed (exit 1)")
    );
    assert!(
        !command_result.error.as_deref().unwrap().contains("Diff in"),
        "the short error must not contain the diff"
    );
}

fn native_fmt_failure_response(native_output: &std::process::Output) -> String {
    let exit_code = native_output
        .status
        .code()
        .expect("native cargo fmt must exit normally");
    let mut response =
        format!("exit_code: {exit_code}\nerror: cargo fmt failed (exit {exit_code})");

    let stdout = String::from_utf8_lossy(&native_output.stdout);
    if !stdout.is_empty() {
        response.push_str("\n\nstdout:\n");
        response.push_str(&stdout);
    }

    let stderr = String::from_utf8_lossy(&native_output.stderr);
    if !stderr.is_empty() {
        response.push_str("\n\nstderr:\n");
        response.push_str(&stderr);
    }

    response
}

// Requirement: (CARGO-001) | specs/cargo/spec.md#requirement-cargo-001-cargo-command-execution
// preserves rustfmt stdout on failure
// Scenario: (CARGO-001-e) | specs/cargo/spec.md#scenario-failed-fmt-check-reports-the-exact-short-error-and-preserves-output
// preserves rustfmt stdout on failure
// Requirement: (CMD-003) | specs/cmd/spec.md#requirement-cmd-003-cmdresult-envelope-and-concurrent-capture
// Failed command output remains in stdout with a short error.
// Scenario: (CMD-003-e) | specs/cmd/spec.md#scenario-failed-stdout-only-command-preserves-stdout
// The failed formatter returns its stdout diff and leaves stderr empty.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The production server communicates through stdio.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The client starts the server without an HTTP bind.
// Proves: a rustfmt stdout diff is preserved across the MCP boundary when the cargo child exits 1
// Flow: create an isolated misformatted crate, run the bounded cargo fmt --check request with its absolute manifest path, decode the CmdResult, close the server, and clean up the fixture after the timed case completes or times out
#[test]
fn real_cargo_mcp_fmt_check_preserves_failure_stdout() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("could not build Tokio runtime");
    let fixture = FixtureCrate::new().expect("could not create a cargo fmt fixture directory");
    let (case_result, cleanup_result) = runtime.block_on(async move {
        let case_result =
            tokio::time::timeout(HARNESS_TIMEOUT, run_fmt_failure_case(&fixture)).await;
        let cleanup_result = fixture.cleanup().await;
        (case_result, cleanup_result)
    });
    runtime.shutdown_timeout(CLEANUP_TIMEOUT);

    if let Err(error) = cleanup_result {
        panic!(
            "cargo-mcp fmt failure fixture cleanup failed: {error}; timed case result: {case_result:?}"
        );
    }

    let (command_result, raw_response, native_output) = match case_result {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => panic!("real cargo-mcp fmt failure regression failed: {error}"),
        Err(error) => panic!("cargo-mcp fmt failure harness timed out: {error}"),
    };

    assert_eq!(native_output.status.code(), Some(1));
    let native_stdout = String::from_utf8_lossy(&native_output.stdout).into_owned();
    let native_stderr = String::from_utf8_lossy(&native_output.stderr).into_owned();
    assert_eq!(command_result.output, vec![native_stdout]);
    let expected_stderr = if native_stderr.is_empty() {
        Vec::new()
    } else {
        vec![native_stderr]
    };
    assert_eq!(command_result.stderr, expected_stderr);
    assert_eq!(raw_response, native_fmt_failure_response(&native_output));
    assert_fmt_failure_result(&command_result);
}
