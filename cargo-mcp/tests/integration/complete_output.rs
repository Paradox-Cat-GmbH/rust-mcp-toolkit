use serde_json::json;
use std::time::Duration;
use test_support::mcp;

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
    test_support::complete_stdio::verify(
        env!("CARGO_BIN_EXE_cargo-mcp"),
        "cargo",
        "cargo_command",
        json!({"command": "check"}),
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
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("src")).unwrap();
    std::fs::write(
        root.path().join("Cargo.toml"),
        "[package]\nname = \"readable-mcp-example\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    std::fs::write(root.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cargo-mcp"));
    command.env_remove("CARGO_TARGET_DIR");
    let mut client = mcp::spawn_stdio(command).await.unwrap();
    let text = mcp::call_text(
        &client,
        "cargo_command",
        json!({"command": "check", "cwd": root.path()}),
        Duration::from_secs(30),
    )
    .await;
    assert!(text.starts_with("exit_code: 0\n\nstderr:\n"), "{text}");
    assert!(
        text.contains("Checking readable-mcp-example") && text.contains("\n    Finished"),
        "{text}"
    );
    assert!(!text.contains("\\n") && !text.contains("stdout:"));
    client.close().await.unwrap();
}
