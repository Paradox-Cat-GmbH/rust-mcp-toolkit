#![cfg(unix)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
//! Black-box checks through the production MCP stdio binary and controlled fake native process boundary.

#[path = "support/native_opencode.rs"]
mod native_opencode;

use rmcp as mcp_sdk;
#[path = "../../cmd-mcp/tests/support/mcp_sdk.rs"]
mod mcp_client;
use native_opencode::{Harness, NativeCall};
use rmcp::service::ServiceError;
use rmcp::{
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
};

type Client = RunningService<RoleClient, ()>;

const MCP_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MCP_FRAME_LIMIT: usize = 16 * 1024 * 1024;

struct RawStdioClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl RawStdioClient {
    async fn start(mut command: Command) -> Self {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().expect("spawn production MCP stdio binary");
        let stdin = child.stdin.take().expect("production MCP stdin");
        let stdout = child.stdout.take().expect("production MCP stdout");
        let mut client = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        };
        let initialized = client
            .request(
                "initialize",
                json!({
                    "protocolVersion":"2025-11-25",
                    "capabilities":{},
                    "clientInfo":{"name":"opencode-mcp-raw-e2e","version":"1"}
                }),
                MCP_REQUEST_TIMEOUT,
            )
            .await;
        assert!(initialized.get("error").is_none(), "{initialized}");
        assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
        client.notify_initialized().await;
        client
    }

    async fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Value {
        // Exercise envelope accounting beyond the usual short numeric client IDs.
        let id = format!("{}:{}", self.next_id, "request-id-".repeat(1024));
        self.next_id += 1;
        self.send_message(json!({
            "jsonrpc":"2.0",
            "id":id,
            "method":method,
            "params":params
        }))
        .await;

        let line = tokio::time::timeout(timeout, self.read_frame())
            .await
            .expect("raw MCP response timeout");
        let response: Value = serde_json::from_slice(&line)
            .unwrap_or_else(|error| panic!("invalid raw MCP response: {error}"));
        assert_eq!(response["id"], id);
        response
    }

    async fn read_frame(&mut self) -> Vec<u8> {
        let mut frame = Vec::new();
        loop {
            let bytes = self.stdout.fill_buf().await.expect("read MCP stdout");
            assert!(!bytes.is_empty(), "MCP stdio closed before responding");
            let boundary = bytes.iter().position(|&byte| byte == b'\n');
            let consumed = boundary.map_or(bytes.len(), |index| index + 1);
            assert!(
                frame.len() + consumed < MCP_FRAME_LIMIT,
                "MCP server wrote 16 MiB to stdout without a safe message boundary"
            );
            frame.extend_from_slice(&bytes[..consumed]);
            self.stdout.consume(consumed);
            if boundary.is_some() {
                return frame;
            }
        }
    }

    async fn notify_initialized(&mut self) {
        self.send_message(json!({
            "jsonrpc":"2.0",
            "method":"notifications/initialized"
        }))
        .await;
    }

    async fn send_message(&mut self, message: Value) {
        let message = serde_json::to_vec(&message).expect("serialize MCP JSON-RPC message");
        self.stdin
            .write_all(&message)
            .await
            .expect("write MCP JSON-RPC message");
        self.stdin
            .write_all(b"\n")
            .await
            .expect("terminate MCP JSON-RPC message");
        self.stdin
            .flush()
            .await
            .expect("flush MCP JSON-RPC message");
    }

    async fn close(mut self) {
        self.child
            .start_kill()
            .expect("stop production MCP stdio binary");
        self.child
            .wait()
            .await
            .expect("wait for production MCP binary");
    }
}

async fn serve_stdio(mut command: Command) -> Client {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    tokio::time::timeout(MCP_REQUEST_TIMEOUT, mcp_client::stdio(command, ()))
        .await
        .expect("MCP initialization timeout")
        .expect("start SDK client for production OpenCode server")
}

async fn start_mcp(
    harness: &Harness,
    timeout_seconds: Option<u64>,
    native_environment: &[(&str, &str)],
) -> Client {
    let mut command = harness.mcp_command(timeout_seconds);
    for (name, value) in native_environment {
        command.env(name, value);
    }
    serve_stdio(command).await
}

fn response_value<T: Serialize>(result: Result<T, ServiceError>) -> Value {
    match result {
        Ok(result) => json!({"result": serde_json::to_value(result).unwrap()}),
        Err(ServiceError::McpError(error)) => {
            json!({"error": serde_json::to_value(error).unwrap()})
        }
        Err(error) => panic!("MCP transport failed: {error}"),
    }
}

async fn list_tools(client: &Client) -> Value {
    let result = tokio::time::timeout(
        MCP_REQUEST_TIMEOUT,
        client.peer().list_tools(Default::default()),
    )
    .await
    .expect("MCP request response timeout");
    response_value(result)
}

async fn call_tool(client: &Client, name: &str, arguments: Value) -> Value {
    let result = tokio::time::timeout(
        MCP_REQUEST_TIMEOUT,
        client.peer().call_tool(
            CallToolRequestParams::new(name.to_owned()).with_arguments(
                arguments
                    .as_object()
                    .expect("MCP tool arguments are an object")
                    .clone(),
            ),
        ),
    )
    .await
    .expect("MCP request response timeout");
    response_value(result)
}

async fn call_arguments(client: &Client, arguments: Value) -> Value {
    call_tool(client, "opencode_command", arguments).await
}

async fn call_command(client: &Client, args: &[&str], cwd: Option<&Path>) -> Value {
    let mut arguments = json!({"args":args});
    if let Some(cwd) = cwd {
        arguments["cwd"] = json!(cwd.to_string_lossy());
    }
    call_arguments(client, arguments).await
}

fn is_tool_error(response: &Value) -> bool {
    response.get("error").is_some()
        || response.pointer("/result/isError") == Some(&Value::Bool(true))
}

fn tool_text(response: &Value) -> String {
    response["result"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_tool_success(response: &Value) -> String {
    assert!(!is_tool_error(response), "tool call failed: {response}");
    tool_text(response)
}

fn assert_tool_error(response: &Value, message: &str) -> String {
    assert!(
        is_tool_error(response),
        "tool call unexpectedly succeeded: {response}"
    );
    let text = tool_text(response);
    assert!(text.contains(message), "expected {message:?} in {text:?}");
    text
}

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: OpenCode direct mode preserves opencode_command while codemode exposes typed read-only session tools and JSON CmdResult responses.
// Flow: launch each mode with a fixture, inspect tools, compare direct and codemode calls, and reject out-of-mode tools.
#[tokio::test]
async fn tool_mode_startup_and_result_presentation() {
    let harness = Harness::new(true);
    let help = harness.run_mcp_cli(&["--help"]);
    let help = String::from_utf8(help.stdout).unwrap();
    for text in ["--tool-mode", "direct", "codemode"] {
        assert!(help.contains(text), "{help}");
    }
    let invalid = harness.run_mcp_cli(&["--tool-mode", "invalid"]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid"));
    let mut baseline = None;
    let mut direct_error = None;
    for (mode, flags) in [
        ("default", vec![]),
        ("direct", vec!["--tool-mode", "direct"]),
        ("codemode", vec!["--tool-mode", "codemode"]),
    ] {
        let mut command = harness.mcp_command(None);
        command.args(flags);
        let mut client = serve_stdio(command).await;
        let tools = list_tools(&client).await["result"]["tools"].clone();
        if mode == "codemode" {
            let names: Vec<_> = tools
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap())
                .collect();
            assert_eq!(names, ["opencode_session_list", "opencode_session_export"]);
            assert_eq!(
                tools[0]["inputSchema"]["properties"]["format"]["enum"],
                json!(["json"])
            );
            assert_eq!(
                tools[0]["inputSchema"]["properties"]["max_count"]["type"],
                json!("integer")
            );
            assert_eq!(tools[1]["inputSchema"]["required"], json!(["id"]));
            assert_eq!(
                tools[1]["inputSchema"]["properties"]["sanitize"]["type"],
                json!("boolean")
            );

            // Out-of-mode opencode_command is unknown in codemode.
            let unknown = call_tool(
                &client,
                "opencode_command",
                json!({"args": ["session", "list"]}),
            )
            .await;
            assert_eq!(unknown["error"]["code"], -32601, "{unknown}");

            let custom_cwd = harness.working_directory().canonicalize().unwrap();
            let calls_before = harness.native_calls().len();
            let listed = call_tool(
                &client,
                "opencode_session_list",
                json!({
                    "format": "json",
                    "max_count": 5,
                    "cwd": custom_cwd.to_string_lossy()
                }),
            )
            .await;
            assert!(!is_tool_error(&listed), "{listed}");
            let listed_res: cmd_mcp::CmdResult = serde_json::from_str(&tool_text(&listed)).unwrap();
            assert_eq!(listed_res.exit_code, Some(0));
            assert_eq!(listed_res.output.concat(), "fake native stdout\n");

            let exported = call_tool(
                &client,
                "opencode_session_export",
                json!({
                    "id": "sess-1",
                    "sanitize": true,
                    "cwd": custom_cwd.to_string_lossy()
                }),
            )
            .await;
            assert!(!is_tool_error(&exported), "{exported}");
            let exported_res: cmd_mcp::CmdResult =
                serde_json::from_str(&tool_text(&exported)).unwrap();
            assert_eq!(exported_res.exit_code, Some(0));

            // Option-like IDs including "--help" must be rejected, never treated as offline help.
            for bad_id in ["--bad", "--help"] {
                let bad =
                    call_tool(&client, "opencode_session_export", json!({"id": bad_id})).await;
                assert!(is_tool_error(&bad), "{bad_id}: {bad}");
                let bad_res: cmd_mcp::CmdResult = serde_json::from_str(&tool_text(&bad)).unwrap();
                assert!(bad_res.error.is_some(), "{bad_id}: {bad_res:?}");
            }

            let new_calls = &harness.native_calls()[calls_before..];
            assert_native_calls(
                new_calls,
                &[
                    &["session", "list", "--format", "json", "--max-count", "5"],
                    &["session", "export", "sess-1", "--sanitize"],
                ],
            );
            assert_eq!(new_calls[0].cwd, custom_cwd.to_string_lossy());
            assert_eq!(new_calls[0].pwd, custom_cwd.to_string_lossy());
            assert_eq!(new_calls[1].cwd, custom_cwd.to_string_lossy());
            assert_eq!(new_calls[1].pwd, custom_cwd.to_string_lossy());
        } else {
            assert_eq!(tools.as_array().unwrap().len(), 1);
            assert_eq!(tools[0]["name"], "opencode_command");
            if let Some(expected) = &baseline {
                assert_eq!(&tools, expected);
            } else {
                baseline = Some(tools);
            }
            let unknown = call_tool(&client, "opencode_session_list", json!({})).await;
            assert_eq!(unknown["error"]["code"], -32601, "{unknown}");

            let success = call_command(&client, &["session", "list"], None).await;
            let error = call_command(&client, &["run"], None).await;
            let help = call_command(&client, &["--help"], None).await;
            assert!(!is_tool_error(&success));
            assert!(is_tool_error(&error));
            let success = tool_text(&success);
            let error = tool_text(&error);
            let help = tool_text(&help);
            assert_eq!(success, "exit_code: 0\n\nstdout:\nfake native stdout\n");
            assert!(error.contains("Unsupported OpenCode command"));
            assert!(help.contains("session list"));
            if let Some(expected) = &direct_error {
                assert_eq!(&error, expected);
            } else {
                direct_error = Some(error);
            }
        }
        client.close().await.unwrap();
    }
}

fn assert_help_surface(help: &str) {
    for allowed in [
        "--help",
        "session list",
        "session export ID",
        "--max-count",
        "--sanitize",
        "worktree create",
        "omit --path",
        "pane opencode --pane ROOT_PANE_ID",
        "--prompt TASK",
        "--launcher LAUNCHER",
        "default `opencode`",
        "opencode-` plus a nonempty ASCII suffix",
        "--agent NAME",
        "[A-Za-z0-9_-]+",
        "name restriction is not executable trust",
        "target host pane's PATH executable",
        "--agent=-NAME",
        "returns immediately",
        "returned worktree directory",
        "complete bounded command result",
    ] {
        assert!(help.contains(allowed), "help omitted {allowed:?}: {help}");
    }
    for retired in [
        "active-sessions",
        "session-tail",
        "create-session",
        "send-prompt",
        "--session",
        "--continue",
        "--fork",
        "--worktree",
    ] {
        assert!(!help.contains(retired), "help still advertises {retired:?}");
    }
    assert_worktree_precedes_worker_launch(help);
    assert_read_only_surface(help);
}

fn assert_worktree_precedes_worker_launch(text: &str) {
    let worktree = text
        .find("worktree create")
        .unwrap_or_else(|| panic!("help omits Herdr worktree creation guidance: {text}"));
    let worker = text
        .find("pane opencode")
        .unwrap_or_else(|| panic!("help omits Herdr worker launch guidance: {text}"));
    assert!(
        worktree < worker,
        "Herdr guidance must present worktree creation before worker launch: {text}"
    );
}

fn assert_read_only_surface(text: &str) {
    assert!(
        !text.contains("--write"),
        "surface still advertises --write: {text}"
    );
    assert!(
        !mentions_word(text, "run"),
        "surface still mentions run: {text}"
    );
}

fn mentions_word(text: &str, word: &str) -> bool {
    text.split(|character: char| !(character.is_ascii_alphanumeric() || character == '-'))
        .any(|token| token == word)
}

fn assert_native_calls(calls: &[NativeCall], expected_args: &[&[&str]]) {
    assert_eq!(
        calls.len(),
        expected_args.len(),
        "unexpected native invocations: {calls:?}"
    );
    for (call, expected) in calls.iter().zip(expected_args) {
        assert_eq!(
            call.args,
            expected
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>()
        );
        assert_eq!(call.marker, "inherited-from-mcp");
        assert_eq!(call.password, "native-environment-secret");
    }
}

fn synthetic_history_export() -> String {
    let mut export = String::from("BEGIN_EXPORT\nall native session data\n");
    let history_record = "λ conversation turn ".repeat(256);
    for _ in 0..256 {
        export.push_str("history-entry: ");
        export.push_str(&history_record);
        export.push('\n');
    }
    export.push_str("END_EXPORT\n");
    assert!(
        export.len() > 1024 * 1024,
        "export should span session history"
    );
    assert!(export.len() < cmd_mcp::OUTPUT_LIMIT);
    export
}

fn command_stdout(text: &str) -> &str {
    text.strip_prefix("exit_code: 0\n\nstdout:\n")
        .expect("successful command result has a plain stdout section")
}

// Requirement: (DISPATCH-001) | specs/opencode-mcp/spec.md#requirement-dispatch-001-controller-driven-mcp-boundary
// MCP starts without launching native work and exposes one fixed command tool.
// Scenario: (DISPATCH-001-c) | specs/opencode-mcp/spec.md#scenario-mcp-publishes-one-native-command-tool-in-direct-mode
// Tool listing exposes only the args/cwd schema and the actual native command grammar.
// Scenario: (DISPATCH-001-d) | specs/opencode-mcp/spec.md#scenario-tool-guidance-delegates-worktree-and-worker-launch-to-herdr
// Tool and offline help guide callers to Herdr worktree/worker commands, returned-directory cwd, safe launcher forms, PATH trust, and agent syntax.
// Requirement: (DISPATCH-008) | specs/opencode-mcp/spec.md#requirement-dispatch-008-no-client-orchestration-or-custom-persistence
// Startup does not create background work or dispatcher-owned state.
// Scenario: (DISPATCH-008-a) | specs/opencode-mcp/spec.md#scenario-autonomous-watcher-is-replaced-rather-than-paired
// No native process or watcher starts until a supported command is explicitly called.
// Scenario: (DISPATCH-008-c) | specs/opencode-mcp/spec.md#scenario-dispatcher-creates-no-persistent-state-or-controller-directory
// Startup and help leave the isolated home and data directories untouched.
// Requirement: (DISPATCH-011) | specs/opencode-mcp/spec.md#requirement-dispatch-011-closed-synchronous-native-command-boundary
// Startup has only the bounded command timeout control.
// Scenario: (DISPATCH-011-d) | specs/opencode-mcp/spec.md#scenario-startup-has-only-a-timeout-control
// Startup help describes the timeout option and has no write, server, or password configuration.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The production OpenCode MCP binary serves its default transport over standard streams.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// A client initializes and discovers the tool over stdio without any bind option.
// Proves: startup/help publish one bounded read-only tool with ordered Herdr worktree/worker handoff, returned-directory cwd, the default and safe launcher forms, an explicit PATH executable trust caveat, and agent guidance, while leaving the complete isolated fixture unchanged.
// Flow: snapshot the complete disposable fixture, run production startup help with no native executable, compare the fixture, initialize/list tools over stdio, request root and nested help, assert allowed commands, worktree-before-worker guidance, returned-directory cwd, exact/default and safe-suffix launcher syntax with the PATH trust caveat, optional agent syntax and leading-hyphen form, schema/startup options, and zero native log/state, close the server, compare the complete fixture again, and discard it.
#[tokio::test]
async fn startup_help_and_tool_schema_are_offline() {
    let harness = Harness::new(false);
    let fixture_before = harness.snapshot_fixture();
    let startup_help = harness.run_mcp_cli(&["--help"]);
    assert!(startup_help.status.success());
    let startup_help = String::from_utf8_lossy(&startup_help.stdout);
    assert_eq!(
        harness.snapshot_fixture(),
        fixture_before,
        "startup help must leave the complete isolated fixture unchanged"
    );
    assert_read_only_surface(&startup_help);
    assert!(startup_help.contains("--timeout-seconds"));
    assert!(startup_help.contains("default: 300"));
    assert!(!startup_help.contains("--server"));
    assert!(!startup_help.contains("OPENCODE_PASSWORD"));

    let mut client = serve_stdio(harness.mcp_command(None)).await;
    let peer_info = serde_json::to_value(client.peer_info()).expect("serialize MCP peer info");
    assert!(peer_info.pointer("/capabilities/tools").is_some());
    assert!(peer_info.to_string().contains("opencode-mcp"));

    let response = list_tools(&client).await;
    let tools = response["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "opencode_command");
    assert_eq!(tools[0]["inputSchema"]["required"], json!(["args"]));
    assert_eq!(tools[0]["inputSchema"]["additionalProperties"], false);
    assert_eq!(
        tools[0]["inputSchema"]["properties"]["cwd"]["type"],
        "string"
    );
    assert_eq!(
        tools[0]["inputSchema"]["properties"]["args"]["maxItems"],
        128
    );
    let cwd_schema = tools[0]["inputSchema"]["properties"]["cwd"]["description"]
        .as_str()
        .unwrap();
    assert!(cwd_schema.contains("directory returned by herdr_command"));
    assert!(cwd_schema.contains("never calculate it"));
    let description = tools[0]["description"].as_str().unwrap();
    assert!(description.split_whitespace().count() <= 100);
    assert_worktree_precedes_worker_launch(description);
    for required in [
        "--help",
        "session list",
        "--format json",
        "session export ID",
        "--max-count",
        "--sanitize",
        "herdr-mcp",
        "worktree create",
        "pane opencode",
        "--launcher LAUNCHER",
        "Launcher defaults to `opencode`",
        "`opencode-` plus a nonempty ASCII suffix",
        "[A-Za-z0-9_-]+",
        "name restriction is not executable trust",
        "trust the target host pane's PATH executable",
        "--agent NAME",
        "[A-Za-z0-9_-]+",
        "--agent=-NAME",
        "omit --path",
        "returned directory",
        "cwd",
        "never calculate it",
        "args=[\"--help\"]",
    ] {
        assert!(
            description.contains(required),
            "description omitted {required:?}"
        );
    }
    for retired in [
        "active-sessions",
        "session-tail",
        "create-session",
        "send-prompt",
    ] {
        assert!(!description.contains(retired));
    }
    assert_read_only_surface(description);

    let root = call_command(&client, &["--help"], None).await;
    let root_help = assert_tool_success(&root);
    assert_help_surface(&root_help);
    for (nested, expected) in [
        (&["session", "--help"][..], "session export ID"),
        (
            &["session", "list", "--help"][..],
            "--max-count POSITIVE_INTEGER",
        ),
        (
            &["session", "export", "--help"][..],
            "session export ID [--sanitize]",
        ),
    ] {
        let response = call_command(&client, nested, None).await;
        assert!(!is_tool_error(&response), "nested help failed: {response}");
        let nested_help = tool_text(&response);
        assert!(nested_help.contains(expected), "{nested_help}");
        assert_read_only_surface(&nested_help);
        for retired in ["active-sessions", "session-tail", "send-prompt"] {
            assert!(!nested_help.contains(retired), "{nested_help}");
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(harness.native_calls().is_empty());
    assert!(harness.private_home_is_empty());
    client.close().await.unwrap();
    assert_eq!(
        harness.snapshot_fixture(),
        fixture_before,
        "startup, discovery, and help must leave the complete isolated fixture unchanged"
    );
}

// Requirement: (DISPATCH-011) | specs/opencode-mcp/spec.md#requirement-dispatch-011-closed-synchronous-native-command-boundary
// Startup accepts only the bounded timeout control; the removed write gate is rejected as an unknown argument.
// Scenario: (DISPATCH-011-d) | specs/opencode-mcp/spec.md#scenario-startup-has-only-a-timeout-control
// Passing --write at startup fails before the stdio server starts and launches no native work.
// Proves: the production binary refuses the removed write startup flag without serving MCP, launching native work, or creating state.
// Flow: run the production binary with --write and an isolated environment containing a fake native executable, assert a usage exit with the unknown-argument diagnostic, then assert zero native calls and an empty private home.
#[tokio::test]
async fn startup_rejects_write_flag() {
    let harness = Harness::new(true);
    let output = harness.run_mcp_cli(&["--write"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unexpected argument '--write'"), "{stderr}");
    assert!(harness.native_calls().is_empty());
    assert!(harness.private_home_is_empty());
}

// Requirement: (DISPATCH-011) | specs/opencode-mcp/spec.md#requirement-dispatch-011-closed-synchronous-native-command-boundary
// Startup exposes only the timeout control with the shared default and accepted bounds.
// Scenario: (DISPATCH-011-d) | specs/opencode-mcp/spec.md#scenario-startup-has-only-a-timeout-control
// The production binary accepts timeout endpoints 1 and 1800 and rejects values outside the range or unknown startup flags before serving.
// Proves: help reports the 300-second default, both valid endpoints serve the production MCP boundary and execute one read through a controlled fake CLI, and zero, 1801, nonnumeric, and unknown startup arguments fail before native execution.
// Flow: run production help, start the actual stdio binary through the MCP SDK with timeout values 1 and 1800 and call session list, then run the production binary with 0, 1801, a nonnumeric timeout, and an unknown option; assert startup results, exactly two native calls, no calls from rejected invocations, and discard fixtures.
#[tokio::test]
async fn startup_timeout_range_and_unknown_options_are_enforced() {
    let harness = Harness::new(true);
    let help = harness.run_mcp_cli(&["--help"]);
    assert!(help.status.success());
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(help.contains("--timeout-seconds"), "{help}");
    assert!(help.contains("default: 300"), "{help}");

    for timeout in [1, 1800] {
        let mut client = start_mcp(&harness, Some(timeout), &[]).await;
        let response = call_command(&client, &["session", "list"], None).await;
        assert!(
            !is_tool_error(&response),
            "timeout {timeout}: {}",
            tool_text(&response)
        );
        assert!(tool_text(&response).contains("fake native stdout"));
        client.close().await.unwrap();
    }

    for (args, expected) in [
        (&["--timeout-seconds", "0"][..], "0"),
        (&["--timeout-seconds", "1801"][..], "1801"),
        (&["--timeout-seconds", "not-a-number"][..], "not-a-number"),
        (
            &["--unknown-startup-option"][..],
            "--unknown-startup-option",
        ),
    ] {
        let output = harness.run_mcp_cli(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {:?}", output.stdout);
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains(expected), "{args:?}: {diagnostic}");
    }
    assert_native_calls(
        &harness.native_calls(),
        &[&["session", "list"], &["session", "list"]],
    );
    assert!(harness.private_home_is_empty());
}

// Requirement: (DISPATCH-001) | specs/opencode-mcp/spec.md#requirement-dispatch-001-controller-driven-mcp-boundary
// Startup and MCP initialization do not invoke an available fake native executable.
// Scenario: (DISPATCH-001-a) | specs/opencode-mcp/spec.md#scenario-server-start-does-not-launch-work
// The exact native call list contains only the three explicit session reads.
// Requirement: (DISPATCH-005) | specs/opencode-mcp/spec.md#requirement-dispatch-005-native-session-inspection
// Native session listing and export pass through only explicitly supplied read options and full native output.
// Scenario: (DISPATCH-005-e) | specs/opencode-mcp/spec.md#scenario-read-commands-preserve-native-arguments-and-output
// The controlled fake CLI receives the literal list/export arguments without implicit defaults or filters.
// Scenario: (DISPATCH-005-f) | specs/opencode-mcp/spec.md#scenario-session-export-retains-native-full-content
// A history-sized controlled fake export is returned intact instead of being filtered into an application-generated tail.
// Requirement: (DISPATCH-011) | specs/opencode-mcp/spec.md#requirement-dispatch-011-closed-synchronous-native-command-boundary
// Request cwd is canonicalized and kept identical in the child process and PWD environment.
// Scenario: (DISPATCH-011-b) | specs/opencode-mcp/spec.md#scenario-request-cwd-and-child-pwd-match
// Fake list and export invocations use the requested canonical directory, including an actual linked checkout at a Herdr-managed path.
// Scenario: (DISPATCH-011-f) | specs/opencode-mcp/spec.md#scenario-native-reads-inherit-the-server-environment
// Supported fake-CLI reads retain the server's inherited process environment.
// Proves: startup and MCP initialization with fake `opencode` available invoke no native command; the exact call list contains only three explicit session reads, while argv order, full synthetic export, canonical request cwd and inherited environment are preserved.
// Flow: create a history-sized synthetic export within the shared response limit, start production MCP with fake `opencode` first on PATH, initialize stdio, create a deterministic local Git repository and registered linked checkout, request session list with explicit options from a nested path, session list without options, and session export with sanitize from the linked checkout, then assert the exact three native invocations, argv/PWD/environment, and complete stdout equality before closing stdio.
#[tokio::test]
async fn session_reads_forward_native_argv_and_full_export() {
    let harness = Harness::new(true);
    let synthetic_export = synthetic_history_export();
    let export_file = harness.write_native_export(&synthetic_export);
    let export_file = export_file.to_string_lossy().into_owned();
    let mut client = start_mcp(
        &harness,
        Some(5),
        &[
            (
                "FAKE_STDOUT",
                "BEGIN_EXPORT\nall native session data\nEND_EXPORT",
            ),
            ("FAKE_EXPORT_FILE", &export_file),
        ],
    )
    .await;
    let raw_cwd = harness.nested_directory().join("..");
    let expected_cwd = raw_cwd.canonicalize().unwrap();
    let worktree = harness.prepare_worktree_directory();
    let returned_directory = worktree.canonicalize().unwrap();
    assert!(worktree.ends_with(Path::new(".worktrees/repo/branchslug")));
    let git_file = std::fs::read_to_string(worktree.join(".git")).unwrap();
    assert!(
        git_file.starts_with("gitdir: "),
        "expected linked .git file: {git_file:?}"
    );

    let first = call_command(
        &client,
        &["session", "list", "--max-count", "7", "--format", "json"],
        Some(&raw_cwd),
    )
    .await;
    assert!(assert_tool_success(&first).contains("BEGIN_EXPORT"));
    let second = call_command(&client, &["session", "list"], None).await;
    assert!(assert_tool_success(&second).contains("END_EXPORT"));
    let exported = call_command(
        &client,
        &["session", "export", "ses_native_123", "--sanitize"],
        Some(&worktree),
    )
    .await;
    let export_text = assert_tool_success(&exported);
    assert!(export_text.contains("BEGIN_EXPORT"));
    assert!(export_text.contains("all native session data"));
    assert!(export_text.contains("END_EXPORT"));
    assert_eq!(command_stdout(&export_text), synthetic_export);

    let calls = harness.native_calls();
    assert_native_calls(
        &calls,
        &[
            &["session", "list", "--max-count", "7", "--format", "json"],
            &["session", "list"],
            &["session", "export", "ses_native_123", "--sanitize"],
        ],
    );
    assert_eq!(calls[0].cwd, expected_cwd.to_string_lossy());
    assert_eq!(calls[0].pwd, expected_cwd.to_string_lossy());
    let default_cwd = harness.working_directory().canonicalize().unwrap();
    assert_eq!(calls[1].cwd, default_cwd.to_string_lossy());
    assert_eq!(calls[1].pwd, default_cwd.to_string_lossy());
    assert_eq!(calls[2].cwd, returned_directory.to_string_lossy());
    assert_eq!(calls[2].pwd, returned_directory.to_string_lossy());
    client.close().await.unwrap();
}

// Requirement: (DISPATCH-005) | specs/opencode-mcp/spec.md#requirement-dispatch-005-native-session-inspection
// Native export arguments remain literal while oversized output is returned as an incomplete bounded command result.
// Scenario: (DISPATCH-005-e) | specs/opencode-mcp/spec.md#scenario-read-commands-preserve-native-arguments-and-output
// An export beyond the shared command-result limit reaches the fake CLI with only caller-supplied arguments and returns a bounded incomplete result.
// Requirement: (DISPATCH-011) | specs/opencode-mcp/spec.md#requirement-dispatch-011-closed-synchronous-native-command-boundary
// Incomplete native output fails without retrying the read.
// Scenario: (DISPATCH-011-g) | specs/opencode-mcp/spec.md#scenario-oversized-session-export-reports-incomplete-without-retry
// The output-limit cause and incomplete status remain explicit and the native export is invoked once.
// Proves: the production MCP wrapper preserves the shared capture-limit cause, also enforces the smaller wire limit in both modes, and does not retry the native command.
// Flow: create an export larger than the production capture limit, start each stdio tool mode with the fake native CLI, request one sanitized export through a 16-MiB bounded frame reader, inspect the capture and transport causes and incomplete status, issue a successful session list, verify exactly one export invocation, then close and discard fixtures.
#[tokio::test]
async fn oversized_session_export_reports_incomplete_without_retry() {
    for mode in ["direct", "codemode"] {
        let harness = Harness::new(true);
        let export_file = harness.write_large_native_export(cmd_mcp::OUTPUT_LIMIT + 4);
        assert_eq!(
            std::fs::metadata(&export_file).unwrap().len(),
            (cmd_mcp::OUTPUT_LIMIT + 4) as u64
        );
        let mut command = harness.mcp_command(Some(30));
        command
            .args(["--tool-mode", mode])
            .env("FAKE_EXPORT_FILE", &export_file);
        let mut client = RawStdioClient::start(command).await;
        let (name, arguments) = if mode == "direct" {
            (
                "opencode_command",
                json!({"args":["session", "export", "oversized-session-id", "--sanitize"]}),
            )
        } else {
            (
                "opencode_session_export",
                json!({"id":"oversized-session-id", "sanitize":true}),
            )
        };
        let response = client
            .request(
                "tools/call",
                json!({"name":name,"arguments":arguments}),
                Duration::from_secs(120),
            )
            .await;
        assert!(is_tool_error(&response), "oversized export succeeded");
        let text = tool_text(&response);
        assert!(
            text.contains("Output exceeds 64 MiB"),
            "missing capture cause"
        );
        assert!(
            text.contains("MCP response exceeds 16 MiB"),
            "missing transport cause"
        );
        assert!(
            text.contains("output_limit_exceeded"),
            "missing output status"
        );
        assert!(
            text.contains("incomplete"),
            "missing incomplete-result cause"
        );
        if mode == "codemode" {
            serde_json::from_str::<cmd_mcp::CmdResult>(&text).unwrap();
        }
        let (name, arguments) = if mode == "direct" {
            ("opencode_command", json!({"args":["session", "list"]}))
        } else {
            ("opencode_session_list", json!({}))
        };
        let subsequent = client
            .request(
                "tools/call",
                json!({"name":name,"arguments":arguments}),
                MCP_REQUEST_TIMEOUT,
            )
            .await;
        assert!(
            !is_tool_error(&subsequent),
            "connection unusable after capture overflow"
        );
        assert_native_calls(
            &harness.native_calls(),
            &[
                &["session", "export", "oversized-session-id", "--sanitize"],
                &["session", "list"],
            ],
        );
        client.close().await;
    }
}

// Requirement: (DISPATCH-011) | specs/opencode-mcp/spec.md#requirement-dispatch-011-closed-synchronous-native-command-boundary
// OpenCode responses respect the client's finite MCP framing budget without losing the connection.
// Scenario: (DISPATCH-011-h) | specs/opencode-mcp/spec.md#scenario-mcp-response-framing-limit-preserves-the-connection
// Direct and codemode oversized or escape-expanded exports fail explicitly with useful tails, while fitting exports remain complete and later calls succeed.
// Requirement: (CMD-005) | specs/cmd/spec.md#requirement-cmd-005-finite-response-limits-with-tail
// An adapter's lower transport budget includes every encoding layer without changing default capture limits.
// Scenario: (CMD-005-g) | specs/cmd/spec.md#scenario-adapter-transport-framing-limits-count-encoding-layers
// The OpenCode production boundary accounts for direct and nested JSON encoding, preserves incomplete diagnostic tails, and remains usable.
// Proves: the actual production stdio frames fit a 16-MiB client reader, count both JSON encoding layers, preserve stream identities and native exit diagnostics, and leave the session usable without retrying exports.
// Flow: start both server modes with a fake native CLI, export fitting, oversized, escape-heavy and dual-stream failing histories through a bounded frame reader, inspect decoded results and tails, perform a successful session list after each export, verify exact native invocations, then close and discard fixtures.
#[tokio::test]
async fn mcp_frame_limit_returns_incomplete_and_keeps_connection() {
    for mode in ["direct", "codemode"] {
        for case in ["fitting", "oversized", "escaped", "dual-stream"] {
            let harness = Harness::new(true);
            let output = match case {
                "fitting" => "x".repeat(15 * 1024 * 1024),
                "escaped" => "\u{1}\\\"\n🙂".repeat(10 * 1024 * 1024 / 8),
                _ => "x".repeat(17 * 1024 * 1024),
            } + "stdout-tail-🙂";
            if case == "escaped" {
                assert!(output.len() < MCP_FRAME_LIMIT);
            }
            let export_file = harness.write_native_export(&output);
            let mut command = harness.mcp_command(Some(30));
            command
                .args(["--tool-mode", mode])
                .env("FAKE_EXPORT_FILE", &export_file);
            if case == "dual-stream" {
                let stderr_file = harness.working_directory().join("native-stderr.txt");
                std::fs::write(
                    &stderr_file,
                    "e".repeat(17 * 1024 * 1024) + "stderr-tail-🙂",
                )
                .unwrap();
                command
                    .env("FAKE_EXPORT_STDERR_FILE", stderr_file)
                    .env("FAKE_EXPORT_EXIT", "23");
            }
            let mut client = RawStdioClient::start(command).await;
            let (name, arguments) = if mode == "direct" {
                (
                    "opencode_command",
                    json!({"args":["session", "export", "frame-session", "--sanitize"]}),
                )
            } else {
                (
                    "opencode_session_export",
                    json!({"id":"frame-session", "sanitize":true}),
                )
            };
            let response = client
                .request(
                    "tools/call",
                    json!({"name":name,"arguments":arguments}),
                    Duration::from_secs(120),
                )
                .await;
            let text = tool_text(&response);
            let decoded = if mode == "codemode" {
                Some(serde_json::from_str::<cmd_mcp::CmdResult>(&text).unwrap())
            } else {
                None
            };
            if case == "fitting" {
                assert!(!is_tool_error(&response), "fitting export failed");
                let stdout = decoded
                    .as_ref()
                    .map_or_else(|| command_stdout(&text), |result| result.output[0].as_str());
                assert!(stdout == output, "fitting native export was modified");
            } else {
                assert!(is_tool_error(&response), "oversized export succeeded");
                assert!(text.contains("MCP response exceeds 16 MiB"));
                assert!(text.contains("output_limit_exceeded"));
                assert!(text.contains("incomplete"));
                assert!(text.contains("stdout-tail-🙂"));
                assert!(!text.contains('\u{fffd}'), "tail split a UTF-8 scalar");
                if case == "dual-stream" {
                    assert!(text.contains("stderr-tail-🙂"));
                    if let Some(result) = &decoded {
                        assert_eq!(result.exit_code, Some(23));
                        assert!(result.stderr[0].ends_with("stderr-tail-🙂"));
                        assert!(result.output[0].ends_with("stdout-tail-🙂"));
                    } else {
                        assert!(text.contains("exit_code: 23"));
                        assert!(text.contains("\n\nstderr:\n"));
                    }
                }
            }
            let (name, arguments) = if mode == "direct" {
                ("opencode_command", json!({"args":["session", "list"]}))
            } else {
                ("opencode_session_list", json!({}))
            };
            let subsequent = client
                .request(
                    "tools/call",
                    json!({"name":name,"arguments":arguments}),
                    MCP_REQUEST_TIMEOUT,
                )
                .await;
            assert!(
                !is_tool_error(&subsequent),
                "connection unusable after export"
            );
            assert!(tool_text(&subsequent).contains("fake native stdout"));
            assert_native_calls(
                &harness.native_calls(),
                &[
                    &["session", "export", "frame-session", "--sanitize"],
                    &["session", "list"],
                ],
            );
            client.close().await;
        }
    }
}

// Requirement: (DISPATCH-011) | specs/opencode-mcp/spec.md#requirement-dispatch-011-closed-synchronous-native-command-boundary
// Only the documented command grammar is eligible for native execution.
// Scenario: (DISPATCH-011-a) | specs/opencode-mcp/spec.md#scenario-forbidden-and-malformed-commands-are-rejected-before-spawn
// Unknown commands, options, unsafe values, retired run requests, and malformed argument forms never reach the native process.
// Proves: the production MCP boundary enforces a closed argument grammar before launching the native executable, including retired run requests.
// Flow: start the production MCP server with a fake native executable, invoke empty, retired run, legacy, arbitrary, malformed, short/combined/equal-form, flag-like, NUL, oversized, and unknown-field requests, assert each returns an MCP error with the unsupported-command diagnostic for retired run, then assert the native log remains empty.
#[tokio::test]
async fn forbidden_and_malformed_commands_are_rejected_before_spawn() {
    let harness = Harness::new(true);
    let mut client = start_mcp(&harness, Some(5), &[]).await;
    let invalid: &[&[&str]] = &[
        &[],
        &["list-sessions"],
        &["active-sessions"],
        &["session-tail"],
        &["create-session"],
        &["send-prompt"],
        &["unlisted-action"],
        &["session", "create"],
        &["session", "delete", "session-id"],
        &["session", "import", "archive.json"],
        &["session", "list", "--format"],
        &["session", "list", "--format", "json", "extra"],
        &["session", "list", "-f", "json"],
        &["session", "list", "-fjson"],
        &["session", "list", "--format=json"],
        &["session", "list", "--max-count"],
        &["session", "list", "--max-count", "0"],
        &["session", "list", "--max-count", "1", "--max-count", "2"],
        &["session", "list", "--project", "project-id"],
        &["session", "list", "--max-count", "--write"],
        &["session", "export"],
        &["session", "export", "--sanitize"],
        &["session", "export", ""],
        &["session", "export", "--sanitize", "session-id", "extra"],
        &["session", "export", "-session-id"],
        &["run"],
        &["run", "--help"],
        &["run", "--format", "json"],
        &["run", "--format", "json", "approved brief"],
        &["run", "--format", "text", "prompt"],
        &["run", "--format=json", "prompt"],
        &[
            "run",
            "--session",
            "session-id",
            "--format",
            "json",
            "prompt",
        ],
        &["run", "--continue", "--format", "json", "prompt"],
        &["run", "--auto", "--format", "json", "prompt"],
        &["run", "--fork", "--format", "json", "prompt"],
        &["run", "--worktree", "--format", "json", "prompt"],
        &["run", "--file", "input", "--format", "json", "prompt"],
        &["run", "--thinking", "high", "--format", "json", "prompt"],
        &[
            "run",
            "--server",
            "https://server",
            "--format",
            "json",
            "prompt",
        ],
        &["run", "--standalone", "--format", "json", "prompt"],
        &["run", "--wizard", "--format", "json", "prompt"],
        &["run", "--completions", "--format", "json", "prompt"],
        &["run", "--format", "json", "first", "second"],
        &["run", "--format", "json", ""],
        &["run", "--format", "json", "--agent", "--write", "prompt"],
        &["run", "--format", "json", "--title", "--auto", "prompt"],
    ];
    for args in invalid {
        let response = call_command(&client, args, None).await;
        assert!(
            is_tool_error(&response),
            "invalid request {args:?} succeeded: {response}"
        );
    }
    let retired_run = call_command(
        &client,
        &[
            "run",
            "--format",
            "json",
            "--agent",
            "WORKER_AGENT",
            "--title",
            "ABC-123: task summary",
            "approved brief",
        ],
        None,
    )
    .await;
    assert_tool_error(&retired_run, "Unsupported OpenCode command");

    let nul = call_arguments(
        &client,
        json!({"args":["session", "export", "session-id\0unsafe"]}),
    )
    .await;
    assert_tool_error(&nul, "NUL");
    let unknown_field = call_arguments(
        &client,
        json!({"args":["session", "list"], "server":"https://not-allowed"}),
    )
    .await;
    assert!(is_tool_error(&unknown_field));
    let too_many = call_arguments(&client, json!({"args":vec!["x"; 129]})).await;
    assert_tool_error(&too_many, "128-argument limit");
    let oversized = call_arguments(
        &client,
        json!({"args":["session", "export", "x".repeat(16 * 1024)]}),
    )
    .await;
    assert_tool_error(&oversized, "16 KiB");

    assert!(harness.native_calls().is_empty());
    client.close().await.unwrap();
}

// Requirement: (DISPATCH-011) | specs/opencode-mcp/spec.md#requirement-dispatch-011-closed-synchronous-native-command-boundary
// Native process failures preserve the shared command result, and failed reads are not retried.
// Scenario: (DISPATCH-011-e) | specs/opencode-mcp/spec.md#scenario-execution-failures-preserve-diagnostics-without-retry
// Missing executables and invalid directories launch no child; native exit errors preserve stdout/stderr/exit code and are returned once.
// Proves: the production wrapper's generated failure labels do not echo a synthetic private session ID, while the controlled fake CLI's exit status/stdout/stderr remain visible and failures are not retried.
// Flow: invoke a missing executable, invoke with an invalid cwd, then use the controlled fake CLI to fail a session export with a synthetic private ID; assert native diagnostics, that only wrapper labels omit the ID, zero preflight calls, and exactly one native call for the explicit request.
#[tokio::test]
async fn execution_failures_preserve_diagnostics_without_retries() {
    let missing_harness = Harness::new(false);
    let mut missing_client = start_mcp(&missing_harness, Some(5), &[]).await;
    let missing = call_command(&missing_client, &["session", "list"], None).await;
    assert_tool_error(&missing, "Failed to execute opencode");
    assert!(missing_harness.native_calls().is_empty());
    missing_client.close().await.unwrap();

    let harness = Harness::new(true);
    const SYNTHETIC_PRIVATE_SESSION_ID: &str = "private-session-id-for-label-check";
    let mut client = start_mcp(
        &harness,
        Some(5),
        &[
            ("FAKE_EXIT", "23"),
            ("FAKE_STDOUT", "native stdout diagnostic"),
            ("FAKE_STDERR", "native stderr diagnostic"),
        ],
    )
    .await;
    let invalid_cwd = harness.missing_directory();
    let invalid = call_command(&client, &["session", "list"], Some(&invalid_cwd)).await;
    assert_tool_error(&invalid, "Invalid cwd");
    assert!(harness.native_calls().is_empty());

    let exported = call_command(
        &client,
        &["session", "export", SYNTHETIC_PRIVATE_SESSION_ID],
        None,
    )
    .await;
    let export_error = assert_tool_error(&exported, "exit_code: 23");
    assert!(export_error.contains("opencode command failed (exit 23)"));
    assert!(export_error.contains("native stdout diagnostic"));
    assert!(export_error.contains("native stderr diagnostic"));
    let wrapper_labels = export_error
        .split("\n\nstdout:")
        .next()
        .expect("failure result contains the preserved native stdout section");
    assert!(
        !wrapper_labels.contains(SYNTHETIC_PRIVATE_SESSION_ID),
        "wrapper-generated labels exposed the synthetic ID: {wrapper_labels}"
    );
    assert_native_calls(
        &harness.native_calls(),
        &[&["session", "export", SYNTHETIC_PRIVATE_SESSION_ID]],
    );
    client.close().await.unwrap();
}

// Requirement: (DISPATCH-011) | specs/opencode-mcp/spec.md#requirement-dispatch-011-closed-synchronous-native-command-boundary
// A timed-out native command is returned once and is never retried automatically.
// Scenario: (DISPATCH-011-e) | specs/opencode-mcp/spec.md#scenario-execution-failures-preserve-diagnostics-without-retry
// A native read that exceeds the configured timeout reports timed_out after exactly one native invocation.
// Proves: the production MCP wrapper returns one timeout response for a delayed controlled fake CLI and performs no automatic retry.
// Flow: start the production MCP binary with a one-second timeout, call session list against a fake native CLI delayed for three seconds, assert the timed_out response and exactly one argv record, then close stdio.
#[tokio::test]
async fn native_timeout_is_returned_once_without_retry() {
    let harness = Harness::new(true);
    let mut client = start_mcp(&harness, Some(1), &[("FAKE_DELAY", "3")]).await;
    let response = call_command(&client, &["session", "list"], None).await;
    assert_tool_error(&response, "timed_out");
    assert_native_calls(&harness.native_calls(), &[&["session", "list"]]);
    client.close().await.unwrap();
}
