#![forbid(unsafe_code)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

#[path = "../../cmd-mcp/tests/support/cli_contract.rs"]
mod contract;

// Requirement: (LEARN-010) | specs/learning/spec.md#requirement-learn-010-cli-frontends
// Learning exposes native commands and a thin CLI-backed MCP adapter.
// Scenario: (LEARN-010-a) | specs/learning/spec.md#scenario-cli-and-mcp-command-interfaces
// Offline help and literal command execution share the production CLI.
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
    let outside = tempfile::tempdir().unwrap();
    let mut top_help = None;
    for args in [&["--help"][..], &["-h"], &["help"]] {
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_learning-cli"))
            .current_dir(outside.path())
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("Usage: learning-cli"), "{text}");
        assert!(
            text.lines()
                .any(|line| line.trim_start().starts_with("guide ")),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|line| line.trim_start().starts_with("help ")),
            "{text}"
        );
        if args == ["--help"] {
            top_help = Some(text);
        }
    }
    assert!(top_help.unwrap().contains("then guide for focused guides"));
    for args in [&["help", "guide"][..], &["guide", "--help"]] {
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_learning-cli"))
            .current_dir(outside.path())
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("Usage: learning-cli guide"), "{text}");
        for flag in ["--section", "--offset", "--limit"] {
            assert!(text.contains(flag), "{text}");
        }
    }
    contract::verify(
        env!("CARGO_BIN_EXE_learning-cli"),
        env!("CARGO_BIN_EXE_learning-mcp"),
        "learning_command",
        "guide",
        "list-topics",
        &["--bind", "--timeout-seconds", "--root", "--cwd"],
    )
    .await;
}
