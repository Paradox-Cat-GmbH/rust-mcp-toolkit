#![cfg(unix)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

#[path = "../../cmd-mcp/tests/support/complete_stdio.rs"]
mod support;

// Requirement: (CMD-004) | specs/cmd/spec.md#requirement-cmd-004-complete-public-tool-surface
// Product tools return complete output directly.
// Scenario: (CMD-004-a) | specs/cmd/spec.md#scenario-product-tools-return-complete-output-directly
// Cargo exposes no inspection tools or preview parameters and executes once.
// Requirement: (CMD-013) | specs/cmd/spec.md#requirement-cmd-013-readable-command-responses
// Command logs are plain text with physical newlines and no arrays.
// Scenario: (CMD-013-a) | specs/cmd/spec.md#scenario-plain-command-metadata-with-unchanged-streams
// Real command output is readable without changing stdout or stderr.
// Proves: the Cargo production MCP boundary returns complete long stdout and stderr as raw multiline text.
// Flow: discover tools, reject removed tools, execute a controlled child once, assert plain metadata and labeled physical lines, compare exact streams, close.
#[tokio::test]
async fn complete_output() {
    support::verify(
        env!("CARGO_BIN_EXE_cargo-mcp"),
        "cargo",
        "cargo_command",
        serde_json::json!({"command":"check"}),
        false,
    )
    .await;
}

// Requirement: (CMD-013) | specs/cmd/spec.md#requirement-cmd-013-readable-command-responses
// Actual Cargo build progress is presented as raw multiline MCP text.
// Scenario: (CMD-013-a) | specs/cmd/spec.md#scenario-plain-command-metadata-with-unchanged-streams
// Metadata precedes readable real Cargo stderr without escaped strings or arrays.
// Proves: a real Cargo check through the rebuilt production MCP returns physical build-log lines directly.
// Flow: create a minimal dependency-free Rust project, start the production Cargo MCP, request cargo check, inspect and print the returned metadata and log lines, close and remove the temporary project.
#[tokio::test]
async fn real_cargo_readable_preview() {
    use rmcp::{ServiceExt, model::CallToolRequestParams, transport::TokioChildProcess};
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("src")).unwrap();
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname = \"readable-mcp-example\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    std::fs::write(root.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp"));
    command.env_remove("CARGO_TARGET_DIR").kill_on_drop(true);
    let mut client = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        client.peer().call_tool(
            CallToolRequestParams::new("cargo_command").with_arguments(
                serde_json::json!({"command":"check","cwd":root.path()})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response.content.len(), 1);
    let text = &response.content[0].as_text().unwrap().text;
    assert!(text.starts_with("exit_code: 0\n\nstderr:\n"), "{text}");
    assert!(text.contains("Checking readable-mcp-example"), "{text}");
    assert!(text.contains("\n    Finished"), "{text}");
    assert!(!text.contains("\\n") && !text.contains("stdout:"));
    println!("Rebuilt Cargo MCP response:\n{text}");
    client.close().await.unwrap();
}
