#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

#[path = "../../cmd-mcp/tests/support/cli_contract.rs"]
mod contract;

// Requirement: (SPEC-010) | specs/spec-mcp/spec.md#requirement-spec-010-cli-frontends
// Spec exposes native commands and a thin CLI-backed MCP adapter.
// Scenario: (SPEC-010-a) | specs/spec-mcp/spec.md#scenario-cli-and-mcp-command-interfaces
// Offline authority help and literal command execution share the production CLI.
// Requirement: (SPEC-009) | specs/spec-mcp/spec.md#requirement-spec-009-server-owned-workflow-authority
// Workflow authority is discovered through help and direct commands.
// Scenario: (SPEC-009-a) | specs/spec-mcp/spec.md#scenario-authorities-and-tool-selection-are-discoverable
// Native CLI calls return complete direct authority guides offline.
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
// Proves: Unix PATH fixtures select the first eligible companion, skip unusable candidates, exercise sibling fallback and cwd-anchored entries, pin the canonical pathname, and stop after selected-configuration failure; the main contract covers authority help, forwarding, linked roots and missing-both startup.
// Flow: discover and invoke native authority commands and reject unknown commands; probe ordered/missing/non-directory/directory/non-executable/looping PATH entries, empty/relative/unset PATH, canonical-path pinning after symlink retargeting, sibling fallback and selected-configuration failure; then run MCP discovery, override, linked-root and missing-both checks.
#[tokio::test]
async fn cli_first_contract() {
    let temp = tempfile::tempdir().unwrap();
    for (command, description) in [
        (
            "spec-auth",
            "Complete specification authoring, evidence, and validation guide",
        ),
        (
            "task-auth",
            "Complete optional roadmap authoring and task-blocker guide",
        ),
        (
            "reconcile",
            "On-demand marker-aware audit procedure, only when requested by the user (does not inspect Git or mutate files)",
        ),
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_spec-cli"))
            .current_dir(temp.path())
            .args([
                "--allow-repo",
                "example/other",
                "--cwd",
                "/nonexistent/spec-mcp-test",
                command,
            ])
            .output()
            .unwrap();
        assert!(output.status.success());
        let guide: serde_yaml_ng::Value = serde_yaml_ng::from_slice(&output.stdout).unwrap();
        assert_eq!(guide["version"].as_str(), Some("1"));
        assert!(guide["instruction"].as_str().unwrap().len() > 2000);
        for help in ["--help", "-h", "help"] {
            let output = std::process::Command::new(env!("CARGO_BIN_EXE_spec-cli"))
                .arg(help)
                .output()
                .unwrap();
            assert!(output.status.success());
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(
                text.contains(command)
                    && text.contains(description)
                    && text.contains("reconcile only when explicitly requested by the user"),
                "{text}"
            );
        }
    }
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_spec-cli"))
        .arg("unknown-command")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unrecognized subcommand"));
    contract::verify(
        env!("CARGO_BIN_EXE_spec-cli"),
        env!("CARGO_BIN_EXE_spec-mcp"),
        "spec_command",
        "spec-auth",
        "list-requirements",
        &["--bind", "--allow-repo", "--timeout-seconds"],
    )
    .await;
}
