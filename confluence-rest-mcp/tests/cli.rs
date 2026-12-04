#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

#[path = "../../cmd-mcp/tests/support/cli_contract.rs"]
mod contract;

// Requirement: (CONF-005) | specs/confluence/spec.md#requirement-conf-005-cli-frontends
// Confluence exposes native commands and a thin CLI-backed MCP adapter.
// Scenario: (CONF-005-a) | specs/confluence/spec.md#scenario-cli-and-mcp-command-interfaces
// Offline help/catalog and literal command execution share the production CLI.
// Requirement: (CMD-015) | specs/cmd/spec.md#requirement-cmd-015-cli-first-mcp-adapters
// Shared adapters preserve literal arguments and real process results.
// Scenario: (CMD-015-a) | specs/cmd/spec.md#scenario-native-cli-discovery
// Top-level and command help work without credentials or network.
// Scenario: (CMD-015-b) | specs/cmd/spec.md#scenario-literal-mcp-forwarding
// A single lean args-only tool returns actual CLI streams and exit codes.
// Scenario: (CMD-015-c) | specs/cmd/spec.md#scenario-pinned-startup-configuration
// Requests cannot override startup flags or add schema fields.
// Scenario: (CMD-015-d) | specs/cmd/spec.md#scenario-companion-executable-dependency
// The copied MCP binary fails startup when its companion is absent from both startup PATH and its sibling directory.
// Scenario: (CMD-015-g) | specs/cmd/spec.md#scenario-stable-linked-worktree-startup
// Native requests remain rooted in a genuine stable linked worktree.
// Scenario: (CMD-015-h) | specs/cmd/spec.md#scenario-changed-startup-root-fails-closed
// A moved startup pathname fails before help can retarget into replacement or sibling roots.
// Scenario: (CMD-015-i) | specs/cmd/spec.md#scenario-path-first-companion-resolution
// Ordered PATH lookup skips unusable candidates, anchors empty/relative entries at startup cwd, falls back to sibling, and pins its selection without retrying.
// Requirement: (TRANS-004) | specs/transport/spec.md#requirement-trans-004-no-shell-command-execution
// Companion commands preserve literal argument boundaries.
// Scenario: (TRANS-004-e) | specs/transport/spec.md#scenario-companion-cli-arguments-remain-literal
// A semicolon-bearing unknown command is rejected without creating an injected file.
// Proves: Unix PATH fixtures select the first eligible companion, skip unusable candidates, exercise sibling fallback and cwd-anchored entries, pin the canonical pathname, and stop after selected-configuration failure; the main contract covers real linked-worktree forwarding and missing-both startup.
// Flow: probe ordered/missing/non-directory/directory/non-executable/looping PATH entries, empty/relative/unset PATH, canonical-path pinning after symlink retargeting, sibling fallback and selected-configuration failure; then run native/MCP discovery, override, linked-root and missing-both checks.
#[tokio::test]
async fn cli_first_contract() {
    contract::verify(
        env!("CARGO_BIN_EXE_confluence-cli"),
        env!("CARGO_BIN_EXE_confluence-rest-mcp"),
        "confluence_command",
        "catalog",
        "get",
        &[
            "--bind",
            "--confluence-site",
            "--confluence-ca-cert",
            "--timeout-seconds",
        ],
    )
    .await;
}
