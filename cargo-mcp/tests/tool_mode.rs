#![cfg(unix)]
#[path = "../../git-mcp/tests/support/tool_mode.rs"]
mod support;
use rmcp::{ServiceExt, model::CallToolRequestParams, transport::StreamableHttpClientTransport};
use serde_json::json;
use std::{process::Stdio, time::Duration};

async fn verify_http() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp"))
        .args(["--bind", &address.to_string(), "--tool-mode", "codemode"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let url = format!("http://{address}/mcp");
    let mut client = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(client) = ().serve(StreamableHttpClientTransport::from_uri(url.clone())).await
            {
                break client;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("HTTP server ready");
    let tools = client.peer().list_tools(Default::default()).await.unwrap();
    let names: Vec<_> = tools.tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(names, ["cargo_command"]);
    for (command, succeeds) in [("version", true), ("publish", false)] {
        let response = tokio::time::timeout(
            Duration::from_secs(10),
            client.peer().call_tool(
                CallToolRequestParams::new("cargo_command")
                    .with_arguments(json!({"command":command}).as_object().unwrap().clone()),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        let result: cmd_mcp::CmdResult =
            serde_json::from_str(&response.content[0].as_text().unwrap().text).unwrap();
        if succeeds {
            assert_eq!(result.exit_code, Some(0));
            assert!(!result.output.is_empty());
        } else {
            assert!(
                result
                    .error
                    .unwrap()
                    .contains("Blocked dangerous cargo command: publish")
            );
        }
    }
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
// Proves: Cargo modes retain the command interface and reject dangerous commands over stdio and HTTP.
// Flow: launch each mode, inspect tools, call allowed and blocked commands, and compare responses; repeat discovery and policy checks over codemode HTTP.
#[tokio::test]
async fn tool_mode_stdio() {
    support::verify(env!("CARGO_BIN_EXE_cargo-mcp"), "cargo").await;
    verify_http().await;
}
