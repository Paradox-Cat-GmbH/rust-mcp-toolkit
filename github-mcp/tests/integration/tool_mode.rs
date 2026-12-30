#![cfg(unix)]
use rmcp::{
    ServiceExt,
    model::CallToolResult,
    service::{RoleClient, RunningService},
    transport::TokioChildProcess,
};
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};

type Client = RunningService<RoleClient, ()>;

async fn call(client: &Client, tool: &str, args: Value) -> CallToolResult {
    test_support::mcp::call_tool(client, tool, args, Duration::from_secs(10)).await
}

fn text(result: &CallToolResult) -> &str {
    test_support::responses::single_text(result)
}

async fn verify_watch_errors() {
    let cases = [
        (json!({"action":"invalid"}), "action must be create"),
        (
            json!({"action":"create", "repo":"enterprise.example/owner/repo"}),
            "Enterprise host is not authorized",
        ),
        (
            json!({"action":"status", "watch_id":"00000000-0000-4000-8000-000000000000"}),
            "Unknown watch_id",
        ),
        (
            json!({"action":"cancel", "watch_id":"00000000-0000-4000-8000-000000000000"}),
            "Unknown watch_id",
        ),
        (
            json!({"action":"create", "repo":"invalid"}),
            "Invalid GitHub repository",
        ),
    ];
    let mut direct_errors = Vec::new();
    for mode in ["direct", "codemode"] {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_github-mcp"));
        command.args(["--tool-mode", mode]).kill_on_drop(true);
        let mut client = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();
        for (index, (args, expected)) in cases.iter().enumerate() {
            let result = call(&client, "pr_merge_watch", args.clone()).await;
            assert_eq!(result.is_error, Some(true), "{result:?}");
            let message = text(&result);
            assert!(message.contains(expected), "{message}");
            if mode == "direct" {
                assert!(serde_json::from_str::<Value>(message).is_err(), "{message}");
                assert!(!message.is_empty());
                direct_errors.push(message.to_owned());
            } else {
                let value: Value = serde_json::from_str(message).unwrap();
                assert_eq!(value, json!({"error": direct_errors[index]}));
            }
        }
        client.close().await.unwrap();
    }
}

async fn verify_http() {
    let address = test_support::mcp::free_loopback_addr();
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_github-mcp"))
        .args(["--bind", &address.to_string(), "--tool-mode", "codemode"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let url = format!("http://{address}/mcp");
    let mut client = test_support::mcp::connect_http(&url, Duration::from_secs(10)).await;
    let tools = client.peer().list_tools(Default::default()).await.unwrap();
    let names: Vec<_> = tools.tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(names, ["gh_command", "pr_merge_watch"]);
    let result = call(&client, "gh_command", json!({"command":"help"})).await;
    let parsed: cmd_mcp::CmdResult = serde_json::from_str(text(&result)).unwrap();
    assert_eq!(parsed.exit_code, Some(0));
    let rejected = call(
        &client,
        "gh_command",
        json!({"command":"issue", "args":["list"], "repo":"enterprise.example/owner/repo"}),
    )
    .await;
    let parsed: cmd_mcp::CmdResult = serde_json::from_str(text(&rejected)).unwrap();
    assert!(
        parsed
            .error
            .unwrap()
            .contains("Enterprise host is not authorized"),
        "{rejected:?}"
    );
    let rejected = call(
        &client,
        "pr_merge_watch",
        json!({"action":"create", "repo":"enterprise.example/owner/repo"}),
    )
    .await;
    assert_eq!(rejected.is_error, Some(true));
    let parsed: cmd_mcp::CmdResult = serde_json::from_str(text(&rejected)).unwrap();
    assert!(
        parsed
            .error
            .unwrap()
            .contains("Enterprise host is not authorized")
    );
    client.close().await.unwrap();
    server.kill().await.unwrap();
    server.wait().await.unwrap();
}

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-b) | specs/cmd/spec.md#scenario-native-tool-wrappers-preserve-command-interfaces-and-emit-json-in-codemode
// External native-tool wrappers keep their existing command tool interface and emit bounded JSON results in codemode.
// Proves: GitHub modes retain the tool interface, error status, JSON presentation, and authorization over stdio and HTTP.
// Flow: launch each mode, compare native commands, attachments and watch errors, then connect over HTTP in codemode and verify discovery and host authorization.
#[tokio::test]
async fn tool_mode_stdio() {
    test_support::tool_mode::verify(env!("CARGO_BIN_EXE_github-mcp"), "github").await;
    verify_watch_errors().await;
    verify_http().await;
}
