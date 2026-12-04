#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

#[path = "../../cmd-mcp/tests/support/cli_contract.rs"]
mod contract;
#[path = "support/openapi_fixture.rs"]
mod openapi_fixture;

// Requirement: (JIRA-006) | specs/jira/spec.md#requirement-jira-006-cli-frontends
// Jira exposes native commands and a thin CLI-backed MCP adapter.
// Scenario: (JIRA-006-a) | specs/jira/spec.md#scenario-cli-and-mcp-command-interfaces
// Native help, runtime-configured catalog and literal command execution share the production CLI.
// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// Runtime catalog metadata requires a configured source; help does not fetch it.
// Scenario: (JIRA-009-a) | specs/jira/spec.md#scenario-help-and-required-openapi-url
// Native and daemon help stay offline; native catalog requires a source.
// Requirement: (CMD-015) | specs/cmd/spec.md#requirement-cmd-015-cli-first-mcp-adapters
// Shared adapters preserve literal arguments and real process results.
// Scenario: (CMD-015-a) | specs/cmd/spec.md#scenario-native-cli-discovery
// Native help works without credentials and leaves the configured OpenAPI fixture untouched.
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
// Proves: Unix PATH fixtures select the first eligible companion, skip unusable candidates, exercise sibling fallback and cwd-anchored entries, pin the canonical pathname, and stop after selected-configuration failure; Jira help remains offline without extra OpenAPI requests, while the main contract covers forwarding, overrides, linked roots and missing-both startup.
// Flow: start loopback OpenAPI fixtures; run ordered/missing/unusable/relative/empty/unset PATH probes, symlink-retarget pinning, sibling fallback and selected-configuration failure; run the shared CLI/MCP contract in isolated worktrees, exercise native/daemon help with and without the source URL, then check missing-source native catalog behavior, overrides, linked-root handling, missing-both startup and unauthenticated fixture requests.
#[tokio::test]
async fn cli_first_contract() {
    let openapi = openapi_fixture::OpenApiFixture::start().await;
    let path_openapi = openapi_fixture::OpenApiFixture::start().await;
    let isolated_path = tempfile::tempdir().unwrap();
    let startup_args = ["--openapi-url", openapi.url()];
    let path_startup_args = ["--openapi-url", path_openapi.url()];
    contract::verify_with_tools_and_startup(contract::CliContract {
        cli: env!("CARGO_BIN_EXE_jira-cli"),
        mcp: env!("CARGO_BIN_EXE_jira-rest-mcp"),
        tool: "jira_command",
        overview: "catalog",
        command_help: "get",
        protected_flags: &[
            "--bind",
            "--jira-site",
            "--write",
            "--jira-ca-cert",
            "--download-root",
            "--timeout-seconds",
            "--jql-poll-seconds",
            "--openapi-url",
            "--openapi-snapshot",
        ],
        expected_tools: &["jira_command", "jira_jql_watch"],
        startup_args: &startup_args,
        path_startup_args: Some(&path_startup_args),
    })
    .await;
    let source_request_count = openapi.requests().len();
    assert_eq!(source_request_count, 2);
    for (binary, args) in [
        (env!("CARGO_BIN_EXE_jira-rest-mcp"), &["--help"][..]),
        (env!("CARGO_BIN_EXE_jira-cli"), &["--help"][..]),
        (env!("CARGO_BIN_EXE_jira-cli"), &["catalog", "--help"][..]),
    ] {
        for source_url in [None, Some(openapi.url())] {
            let mut command = tokio::process::Command::new(binary);
            if let Some(source_url) = source_url {
                command.args(["--openapi-url", source_url]);
            }
            if binary == env!("CARGO_BIN_EXE_jira-rest-mcp") {
                command.env("PATH", isolated_path.path());
            }
            let output = command
                .args(args)
                .env_remove("JIRA_API_TOKEN")
                .output()
                .await
                .unwrap();
            let requests = openapi.requests();
            assert_eq!(
                requests.len(),
                source_request_count,
                "help invocation {binary} {args:?} with source_url={source_url:?} must not fetch OpenAPI"
            );
            assert!(output.status.success());
            assert!(String::from_utf8_lossy(&output.stdout).contains("Usage:"));
        }
    }
    let missing = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
        .args(["catalog", "--search", "issue"])
        .env_remove("JIRA_API_TOKEN")
        .output()
        .await
        .unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("openapi-url"));
    for args in [
        vec!["--openapi-snapshot", "/untrusted/openapi.json"],
        vec!["--openapi-snapshot=/untrusted/openapi.json"],
    ] {
        let daemon_snapshot = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"))
            .args(args)
            .env("PATH", isolated_path.path())
            .output()
            .await
            .unwrap();
        assert!(!daemon_snapshot.status.success());
        assert!(
            String::from_utf8_lossy(&daemon_snapshot.stderr)
                .contains("reserved for the jira-cli companion")
        );
    }
    assert_eq!(openapi.requests().len(), 2);
    assert!(
        openapi
            .requests()
            .iter()
            .all(|request| request.authorization.is_none())
    );
}
