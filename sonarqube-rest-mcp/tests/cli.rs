#![expect(clippy::too_many_lines, reason = "shared black-box contract")]

#[path = "../../cmd-mcp/tests/support/cli_contract.rs"]
mod contract;

// Requirement: (SONAR-003) | specs/sonarqube/spec.md#requirement-sonar-003-cli-and-transports
// Native and MCP frontends share the CLI contract.
// Scenario: (SONAR-003-a) | specs/sonarqube/spec.md#scenario-offline-cli-and-mcp-contract
// Offline discovery and pinned startup settings are exercised at process boundaries.
// Requirement: (TRANS-004) | specs/transport/spec.md#requirement-trans-004-no-shell-command-execution
// Companion commands preserve literal argument boundaries.
// Scenario: (TRANS-004-e) | specs/transport/spec.md#scenario-companion-cli-arguments-remain-literal
// A shell-metacharacter-bearing unknown command is rejected without creating a file.
// Proves: the real CLI and stdio adapter support offline discovery and reject startup overrides.
// Flow: run the shared process contract against the production binaries and inspect results.
#[tokio::test]
async fn cli_first_contract() {
    contract::verify(
        env!("CARGO_BIN_EXE_sonarqube-cli"),
        env!("CARGO_BIN_EXE_sonarqube-rest-mcp"),
        "sonarqube_command",
        "catalog",
        "get",
        &[
            "--bind",
            "--sonarqube-site",
            "--sonarqube-ca-cert",
            "--timeout-seconds",
            "--openapi-url",
        ],
    )
    .await;
}
