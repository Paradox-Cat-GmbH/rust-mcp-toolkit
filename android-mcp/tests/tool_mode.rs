#![cfg(unix)]
#[path = "../../git-mcp/tests/support/tool_mode.rs"]
mod support;

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-b) | specs/cmd/spec.md#scenario-native-tool-wrappers-preserve-command-interfaces-and-emit-json-in-codemode
// External native-tool wrappers keep their existing command tool interface and emit bounded JSON results in codemode.
// Proves: Android modes retain the command interface and reject startup options in calls.
// Flow: launch each mode, inspect tools, call help and a rejected option, and compare responses.
#[tokio::test]
async fn tool_mode_stdio() {
    support::verify(env!("CARGO_BIN_EXE_android-mcp"), "android").await;
}
