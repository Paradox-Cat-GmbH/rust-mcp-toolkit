#![cfg(unix)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

#[path = "../../cmd-mcp/tests/support/complete_stdio.rs"]
mod support;

// Requirement: (CMD-003) | specs/cmd/spec.md#requirement-cmd-003-cmdresult-envelope-and-concurrent-capture
// Successful commands return their exit code and complete stdout and stderr streams.
// Scenario: (CMD-003-a) | specs/cmd/spec.md#scenario-successful-command-returns-full-envelope
// The controlled child exits zero and the Git MCP client receives its exact complete streams.
// Requirement: (CMD-004) | specs/cmd/spec.md#requirement-cmd-004-complete-public-tool-surface
// Product tools return complete output directly.
// Scenario: (CMD-004-a) | specs/cmd/spec.md#scenario-product-tools-return-complete-output-directly
// Git exposes no inspection tools or preview parameters and executes once.
// Requirement: (CMD-013) | specs/cmd/spec.md#requirement-cmd-013-readable-command-responses
// Command logs are plain text with physical newlines and no arrays.
// Scenario: (CMD-013-a) | specs/cmd/spec.md#scenario-plain-command-metadata-with-unchanged-streams
// Real command output is readable without changing stdout or stderr.
// Proves: the Git production MCP boundary returns complete long stdout and stderr as raw multiline text.
// Flow: discover tools, reject removed tools, execute a controlled child once, compare exact streams, close.
#[tokio::test]
async fn complete_output() {
    support::verify(
        env!("CARGO_BIN_EXE_git-mcp"),
        "git",
        "git_command",
        serde_json::json!({"command":"status"}),
        false,
    )
    .await;
}
