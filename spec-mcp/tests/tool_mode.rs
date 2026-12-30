#![expect(
    clippy::too_many_lines,
    reason = "end-to-end mode and authorization lifecycle"
)]
use crate::stdio::{companion_path, start_http};
use serde_json::json;
use std::{error::Error, time::Duration};
use test_support::{
    mcp::{assert_rejected, call_json, call_text, list_tools, spawn_stdio, stop_http},
    tool_mode::{assert_described, verify_startup},
};

const TIMEOUT: Duration = Duration::from_secs(15);
const CODEMODE_TOOLS: &[&str] = &[
    "list_capabilities",
    "list_milestones",
    "list_requirements",
    "list_scenarios",
    "list_tasks",
    "next_task",
    "reconcile",
    "setup",
    "spec_auth",
    "task_auth",
    "validate",
];

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: specification modes expose separate interfaces and enforce the repository gate.
// Flow: launch each stdio mode and codemode over HTTP, inspect tools, invoke guides and discovery, and reject an outside repository.
#[tokio::test]
async fn tool_modes_and_repository_gate() -> Result<(), Box<dyn Error>> {
    let binary = env!("CARGO_BIN_EXE_spec-mcp");
    verify_startup(binary);
    let root = tempfile::tempdir()?;
    for args in [
        &["init", "-q"][..],
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/repo.git",
        ][..],
    ] {
        assert!(
            std::process::Command::new("git")
                .current_dir(root.path())
                .args(args)
                .status()?
                .success()
        );
    }
    std::fs::create_dir_all(root.path().join("specs/demo"))?;
    std::fs::write(
        root.path().join("specs/demo/spec.md"),
        "# demo Specification\n\n## Purpose\n\nDemonstrate discovery.\n\n<!-- SPEC-MCP:CAPABILITY-OVERVIEW:START -->\n\n## Capability overview\n\n<!-- SPEC-MCP:CAPABILITY-OVERVIEW:END -->\n\n## Requirements\n\n### Requirement: DEMO-001 Readiness\n\nThe service SHALL report readiness.\n\n#### Scenario: (DEMO-001-a) Ready response\n- **WHEN** readiness is requested\n- **THEN** ready is returned\n- **Implementation:** none\n- **Tests:** none\n",
    )?;
    std::fs::write(
        root.path().join("specs/roadmap.md"),
        "# Roadmap\n\n<!-- SPEC-MCP:ROADMAP-TABLE:START -->\n\n<a id=\"milestone-001-first\"></a>\n## MILESTONE-001 — First\n\n<a id=\"task-milestone-001-task-001\"></a>\n- [ ] **TASK-001 — Next**\n  - Implement readiness.\n  - Implements: [Readiness](demo/spec.md#requirement-demo-001-readiness)\n  - Blocked-by: None\n\n<!-- SPEC-MCP:ROADMAP-TABLE:END -->\n",
    )?;
    for mode in [None, Some("direct"), Some("codemode")] {
        let mut command = tokio::process::Command::new(binary);
        command
            .current_dir(root.path())
            .args(["--allow-repo", "example/repo"])
            .env(
                "PATH",
                companion_path::path_with_companion(
                    env!("CARGO_BIN_EXE_spec-cli"),
                    std::env::var_os("PATH"),
                ),
            );
        if let Some(mode) = mode {
            command.args(["--tool-mode", mode]);
        }
        let mut client = spawn_stdio(command).await?;
        let tools = list_tools(&client).await;
        let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
        names.sort();
        if mode != Some("codemode") {
            assert_eq!(names, ["spec_command"]);
            let text = call_text(
                &client,
                "spec_command",
                json!({"args":["spec-auth"]}),
                TIMEOUT,
            )
            .await;
            assert!(text.contains("instruction: |"));
        } else {
            assert_eq!(names, CODEMODE_TOOLS);
            assert_rejected(&client, "spec_command", json!({"args":["--help"]})).await;
            let value = call_json(&client, "spec_auth", json!({}), TIMEOUT).await;
            assert_eq!(value["version"], "1");
            assert_described(&tools, "spec_auth", &value);
            let value = call_json(
                &client,
                "list_requirements",
                json!({"capability_code":"demo","cwd":root.path()}),
                TIMEOUT,
            )
            .await;
            assert_eq!(value["requirements"][0]["id"], "DEMO-001", "{value}");
            assert_described(&tools, "list_requirements", &value);
            let outside = tempfile::tempdir()?;
            let value = call_json(
                &client,
                "list_capabilities",
                json!({"cwd":outside.path()}),
                TIMEOUT,
            )
            .await;
            assert!(value.get("capabilities").is_none(), "{value}");
            assert_described(&tools, "list_capabilities", &value);
            for (name, args) in [
                ("task_auth", json!({})),
                ("reconcile", json!({})),
                ("list_capabilities", json!({})),
                ("list_scenarios", json!({"requirement_code":"DEMO-001"})),
                ("list_milestones", json!({})),
                ("list_tasks", json!({"milestone_id":"MILESTONE-001"})),
                ("next_task", json!({})),
                ("setup", json!({})),
                ("validate", json!({})),
            ] {
                let value = call_json(&client, name, args, TIMEOUT).await;
                assert_described(&tools, name, &value);
                if name == "list_milestones" {
                    assert_eq!(value["milestones"][0]["milestone_id"], "MILESTONE-001");
                    let description = tools
                        .iter()
                        .find(|t| t.name == name)
                        .unwrap()
                        .description
                        .as_deref()
                        .unwrap();
                    for key in value["milestones"][0].as_object().unwrap().keys() {
                        assert!(description.contains(key), "milestone key {key} missing");
                    }
                }
                if name == "setup" {
                    assert!(value.get("valid").is_none());
                }
            }
            let description = tools
                .iter()
                .find(|t| t.name == "list_milestones")
                .unwrap()
                .description
                .as_deref()
                .unwrap();
            assert!(description.contains("milestone_id"));
        }
        client.close().await?;
    }
    http_mode(root.path()).await?;
    Ok(())
}

async fn http_mode(root: &std::path::Path) -> Result<(), Box<dyn Error>> {
    let (_url, client, child) = start_http(
        root,
        &["--tool-mode", "codemode", "--allow-repo", "example/repo"],
    )
    .await;
    let mut names: Vec<_> = list_tools(&client)
        .await
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(names, CODEMODE_TOOLS);
    assert_rejected(&client, "spec_command", json!({"args":["--help"]})).await;
    let outside = tempfile::tempdir()?;
    for (cwd, permitted) in [(root, true), (outside.path(), false)] {
        let value = call_json(&client, "list_milestones", json!({"cwd":cwd}), TIMEOUT).await;
        assert_eq!(value.get("milestones").is_some(), permitted, "{value}");
        if !permitted {
            assert!(value["issues"].is_array(), "{value}");
        }
    }
    stop_http(client, child).await;
    Ok(())
}
