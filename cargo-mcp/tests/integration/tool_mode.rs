use serde_json::json;
use std::{process::Stdio, time::Duration};
use test_support::mcp;

async fn verify_http() {
    let address = mcp::free_loopback_addr();
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp"))
        .args(["--bind", &address.to_string(), "--tool-mode", "codemode"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut client =
        mcp::connect_http(&format!("http://{address}/mcp"), Duration::from_secs(10)).await;
    assert_eq!(mcp::tool_names(&client).await, ["cargo_command"]);
    for (command, succeeds) in [("version", true), ("publish", false)] {
        let text = mcp::call_text(
            &client,
            "cargo_command",
            json!({"command": command}),
            Duration::from_secs(10),
        )
        .await;
        let result: cmd_mcp::CmdResult = serde_json::from_str(&text).unwrap();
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
    tokio::join!(
        test_support::tool_mode::verify(env!("CARGO_BIN_EXE_cargo-mcp"), "cargo"),
        verify_http(),
    );
}
