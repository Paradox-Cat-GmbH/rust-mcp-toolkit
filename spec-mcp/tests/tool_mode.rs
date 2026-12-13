#![expect(
    clippy::too_many_lines,
    reason = "end-to-end mode and authorization lifecycle"
)]
use rmcp::{
    model::CallToolRequestParams,
    service::ServiceExt,
    transport::{StreamableHttpClientTransport, TokioChildProcess},
};
use serde_json::{Value, json};
use std::error::Error;
#[path = "../../cmd-mcp/tests/support/companion_path.rs"]
mod companion_path;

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
    assert!(
        String::from_utf8(
            std::process::Command::new(binary)
                .arg("--help")
                .output()?
                .stdout
        )?
        .contains("--tool-mode")
    );
    assert!(
        !std::process::Command::new(binary)
            .args(["--tool-mode", "invalid"])
            .output()?
            .status
            .success()
    );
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
        let mut client = ().serve(TokioChildProcess::new(command)?).await?;
        let tools = client.peer().list_all_tools().await?;
        let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
        names.sort();
        if mode != Some("codemode") {
            assert_eq!(names, ["spec_command"]);
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("spec_command")
                        .with_arguments(json!({"args":["spec-auth"]}).as_object().unwrap().clone()),
                )
                .await?;
            assert!(
                result.content[0]
                    .as_text()
                    .unwrap()
                    .text
                    .contains("instruction: |")
            );
        } else {
            assert_eq!(
                names,
                [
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
                    "validate"
                ]
            );
            let rejected = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("spec_command")
                        .with_arguments(json!({"args":["--help"]}).as_object().unwrap().clone()),
                )
                .await;
            assert!(rejected.is_err() || rejected.unwrap().is_error == Some(true));
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("spec_auth")
                        .with_arguments(json!({}).as_object().unwrap().clone()),
                )
                .await?;
            let value: Value = serde_json::from_str(&result.content[0].as_text().unwrap().text)?;
            assert_eq!(value["version"], "1");
            assert_described(&tools, "spec_auth", &value);
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("list_requirements").with_arguments(
                        json!({"capability_code":"demo","cwd":root.path()})
                            .as_object()
                            .unwrap()
                            .clone(),
                    ),
                )
                .await?;
            let value: Value = serde_json::from_str(&result.content[0].as_text().unwrap().text)?;
            assert_eq!(value["requirements"][0]["id"], "DEMO-001", "{value}");
            assert_described(&tools, "list_requirements", &value);
            let outside = tempfile::tempdir()?;
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("list_capabilities")
                        .with_arguments(json!({"cwd":outside.path()}).as_object().unwrap().clone()),
                )
                .await?;
            let value: Value = serde_json::from_str(&result.content[0].as_text().unwrap().text)?;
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
                let result = client
                    .peer()
                    .call_tool(
                        CallToolRequestParams::new(name)
                            .with_arguments(args.as_object().unwrap().clone()),
                    )
                    .await?;
                let value: Value =
                    serde_json::from_str(&result.content[0].as_text().unwrap().text)?;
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

fn assert_described(tools: &[rmcp::model::Tool], name: &str, value: &Value) {
    let description = tools
        .iter()
        .find(|t| t.name == name)
        .unwrap()
        .description
        .as_deref()
        .unwrap();
    for key in value.as_object().unwrap().keys() {
        assert!(
            description.contains(key),
            "{name}: {key} missing in {description}"
        );
    }
}

async fn http_mode(root: &std::path::Path) -> Result<(), Box<dyn Error>> {
    use std::{process::Stdio, time::Duration};
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    drop(listener);
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_spec-mcp"))
        .current_dir(root)
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_spec-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .args([
            "--tool-mode",
            "codemode",
            "--allow-repo",
            "example/repo",
            "--bind",
            &address.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let url = format!("http://{address}/mcp");
    let mut connected = None;
    for _ in 0..100 {
        if let Ok(Ok(client)) = tokio::time::timeout(
            Duration::from_secs(2),
            ().serve(StreamableHttpClientTransport::from_uri(url.clone())),
        )
        .await
        {
            connected = Some(client);
            break;
        }
        assert!(child.try_wait()?.is_none());
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let mut client = connected.expect("HTTP startup");
    let mut names: Vec<_> = client
        .peer()
        .list_all_tools()
        .await?
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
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
            "validate"
        ]
    );
    let rejected = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("spec_command")
                .with_arguments(json!({"args":["--help"]}).as_object().unwrap().clone()),
        )
        .await;
    assert!(rejected.is_err() || rejected.unwrap().is_error == Some(true));
    let outside = tempfile::tempdir()?;
    for (cwd, permitted) in [(root, true), (outside.path(), false)] {
        let result = client
            .peer()
            .call_tool(
                CallToolRequestParams::new("list_milestones")
                    .with_arguments(json!({"cwd":cwd}).as_object().unwrap().clone()),
            )
            .await?;
        let value: Value = serde_json::from_str(&result.content[0].as_text().unwrap().text)?;
        assert_eq!(value.get("milestones").is_some(), permitted, "{value}");
        if !permitted {
            assert!(value["issues"].is_array(), "{value}");
        }
    }
    client.close().await?;
    child.kill().await?;
    child.wait().await?;
    Ok(())
}
