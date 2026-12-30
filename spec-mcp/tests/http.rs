use crate::stdio::{snapshot, start_http, structured_response};
use serde_json::json;
use std::{process::Stdio, time::Duration};
use test_support::mcp::{call_text, call_tool, connect_http, stop_http, tool_names};

const TIMEOUT: Duration = Duration::from_secs(10);

// Requirement: (SPEC-010) | specs/spec-mcp/spec.md#requirement-spec-010-cli-frontends
// The Spec package wires the same command adapter over independent HTTP sessions.
// Scenario: (SPEC-010-c) | specs/spec-mcp/spec.md#scenario-http-command-adapter-and-bind-policy
// Actual HTTP startup exposes the adapter and refuses non-loopback binds.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// HTTP clients retain private protocol session lifetimes.
// Scenario: (TRANS-002-a) | specs/transport/spec.md#scenario-clients-connect-to-mcp-and-get-private-sessions
// Closing one Spec client does not prevent the other's commands.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// Spec exposes repository access only on numeric loopback binds.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// Public IPv4/IPv6 and nonnumeric Spec bind values fail before serving or writes.
// Proves: the production Spec HTTP endpoint exposes exactly the CLI-backed command adapter, keeps sessions independent, supports persistent setup, and rejects unsafe startup binds without changing files.
// Flow: start production HTTP in a disposable directory, connect two clients, inspect inventory and execute help/setup, close one and query through the other, stop the server, reject unsafe bind startups and compare full directory paths/kinds/bytes/permissions plus marker bytes, clean fixtures.
#[tokio::test]
async fn http_adapter_sessions_and_bind_rejections() {
    let root = tempfile::tempdir().unwrap();
    let (url, mut a, child) = start_http(root.path(), &[]).await;
    let b = connect_http(&url, TIMEOUT).await;
    for client in [&a, &b] {
        assert_eq!(tool_names(client).await, ["spec_command"]);
        let text = call_text(client, "spec_command", json!({"args":["--help"]}), TIMEOUT).await;
        assert!(text.starts_with("exit_code: 0") && text.contains("spec-auth"));
    }
    let text = call_text(&a, "spec_command", json!({"args":["setup"]}), TIMEOUT).await;
    assert!(text.starts_with("exit_code: 0"));
    let marker = std::fs::read(root.path().join("AGENTS.md")).unwrap();
    a.close().await.unwrap();
    let text = call_text(
        &b,
        "spec_command",
        json!({"args":["list-milestones"]}),
        TIMEOUT,
    )
    .await;
    assert!(text.contains("milestones: []"));
    stop_http(b, child).await;
    for bind in ["0.0.0.0:0", "[::]:0", "localhost:0"] {
        let before = snapshot(root.path());
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_spec-mcp"))
                .current_dir(root.path())
                .args(["--bind", bind])
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!output.status.success() && output.stdout.is_empty());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains("non-loopback") || diagnostic.contains("must be numeric"));
        assert_eq!(
            std::fs::read(root.path().join("AGENTS.md")).unwrap(),
            marker
        );
        assert_eq!(snapshot(root.path()), before);
    }
}

#[cfg(unix)]
// Requirement: (SPEC-011) | specs/spec-mcp/spec.md#requirement-spec-011-safe-repository-filesystem-io
// Capability-rooted no-follow reads remain effective through the HTTP command adapter.
// Scenario: (SPEC-011-a) | specs/spec-mcp/spec.md#scenario-symlinked-paths-are-rejected-without-following
// HTTP validation rejects a symlinked capability parent without reading or changing its target.
// Proves: the production HTTP transport routes validation through the same confined repository IO as stdio and CLI.
// Flow: create a selected repository with a symlinked capability directory and external sentinel, start the HTTP daemon, issue validate with explicit cwd, assert a structured error and unchanged target/generated overview, close the session, and stop the process.
#[tokio::test]
async fn http_rejects_symlinked_capability_directory() {
    let root = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    let marker = "This repository uses the `spec-mcp` specification workflow. For repository-changing work, use `spec-mcp` to discover and follow the applicable specification workflow.\n";
    let external_spec = external.path().join("demo/spec.md");
    std::fs::create_dir_all(root.path().join("specs")).unwrap();
    std::fs::create_dir_all(root.path().join("demo/tests")).unwrap();
    std::fs::create_dir_all(external.path().join("demo")).unwrap();
    std::fs::write(root.path().join("AGENTS.md"), marker).unwrap();
    std::fs::write(root.path().join("specs/README.md"), "# stale overview\n").unwrap();
    std::fs::write(
        &external_spec,
        "# demo Specification\n\n## Purpose\n\nReady.\n\n<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->\n\n## Capability overview\n\n<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->\n\n## Requirements\n\n### Requirement: DEMO-001 Readiness\n\nThe service SHALL report readiness.\n\n#### Scenario: (DEMO-001-a) Ready response\n- **WHEN** a client requests readiness\n- **THEN** the service returns ready\n- **Implementation:** none\n- **Tests:** none\n",
    )
    .unwrap();
    let target_directory = external.path().join("demo");
    std::os::unix::fs::symlink(&target_directory, root.path().join("specs/demo")).unwrap();
    let overview_before = std::fs::read(root.path().join("specs/README.md")).unwrap();

    let (_url, client, child) = start_http(root.path(), &[]).await;
    let arguments = structured_response::arguments(
        "spec_command",
        json!({ "args": ["validate", "--cwd", root.path().to_str().unwrap()] }),
    );
    let response = call_tool(&client, "spec_command", arguments, TIMEOUT).await;
    let result = structured_response::decode(&response).unwrap();
    assert_eq!(result["valid"], false, "{result}");
    assert_eq!(result["repaired"], false, "{result}");
    assert!(!result["issues"].as_array().unwrap().is_empty());
    assert_eq!(
        std::fs::read(external_spec).unwrap(),
        b"# demo Specification\n\n## Purpose\n\nReady.\n\n<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->\n\n## Capability overview\n\n<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->\n\n## Requirements\n\n### Requirement: DEMO-001 Readiness\n\nThe service SHALL report readiness.\n\n#### Scenario: (DEMO-001-a) Ready response\n- **WHEN** a client requests readiness\n- **THEN** the service returns ready\n- **Implementation:** none\n- **Tests:** none\n"
    );
    assert_eq!(
        std::fs::read(root.path().join("specs/README.md")).unwrap(),
        overview_before
    );
    stop_http(client, child).await;
}
