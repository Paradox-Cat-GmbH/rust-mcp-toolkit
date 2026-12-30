use crate::common::start_http;
use serde_json::json;
use std::{error::Error, time::Duration};
use test_support::{
    mcp::{assert_rejected, call_json, call_text, list_tools, spawn_stdio, stop_http},
    process as companion_path,
    tool_mode::{assert_described, verify_startup},
};

const TIMEOUT: Duration = Duration::from_secs(15);
const CODEMODE_TOOLS: &[&str] = &[
    "learning_due_reviews",
    "learning_guide",
    "learning_list_subjects",
    "learning_list_topics",
    "learning_validate",
];

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: learning modes expose separate interfaces while keeping the repository pinned.
// Flow: launch each stdio mode and codemode over HTTP, inspect tools, invoke guide and subject operations, and reject traversal and repository overrides.
#[tokio::test]
async fn tool_modes_and_pinned_repository() -> Result<(), Box<dyn Error>> {
    let binary = env!("CARGO_BIN_EXE_learning-mcp");
    verify_startup(binary);
    let root = tempfile::tempdir()?;
    std::fs::create_dir(root.path().join(".git"))?;
    std::fs::write(root.path().join(".git/config"), "protected")?;
    let canonical = json!(root.path().canonicalize()?);
    for mode in [None, Some("direct"), Some("codemode")] {
        let mut command = tokio::process::Command::new(binary);
        command.current_dir(root.path()).env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_learning-cli"),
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
            assert_eq!(names, ["learning_command"]);
            let text = call_text(
                &client,
                "learning_command",
                json!({"args":["guide"]}),
                TIMEOUT,
            )
            .await;
            assert!(text.contains("schema_version:"));
        } else {
            assert_eq!(names, CODEMODE_TOOLS);
            assert_rejected(&client, "learning_command", json!({"args":["guide"]})).await;
            let value = call_json(
                &client,
                "learning_guide",
                json!({"section":"plan", "offset":0, "limit":50}),
                TIMEOUT,
            )
            .await;
            assert_eq!(value["section"], "plan");
            assert_eq!(value["repository"], canonical);
            assert_described(&tools, "learning_guide", &value);
            let value = call_json(
                &client,
                "learning_list_subjects",
                json!({"as_of":"2026-01-01"}),
                TIMEOUT,
            )
            .await;
            assert_eq!(value["data"]["subjects"], json!([]));
            assert_described(&tools, "learning_list_subjects", &value);
            let value = call_json(
                &client,
                "learning_list_topics",
                json!({"subject_id":"../escape"}),
                TIMEOUT,
            )
            .await;
            assert_eq!(value["issues"][0]["rule"], "query.subject");
            assert_eq!(value["repository"], canonical);
            assert!(value.get("output").is_none());
            assert_described(&tools, "learning_list_topics", &value);
            for name in [
                "learning_guide",
                "learning_due_reviews",
                "learning_validate",
            ] {
                let value = call_json(&client, name, json!({}), TIMEOUT).await;
                assert_described(&tools, name, &value);
            }
            for name in ["learning_due_reviews", "learning_validate"] {
                let value = call_json(&client, name, json!({"as_of":"invalid"}), TIMEOUT).await;
                assert_eq!(value["issues"][0]["rule"], "query.date");
                assert_eq!(value["repository"], canonical);
                assert!(value.get("output").is_none());
                assert_described(&tools, name, &value);
            }
            assert_rejected(&client, "learning_guide", json!({"cwd":"/"})).await;
            assert_eq!(
                std::fs::read_to_string(root.path().join(".git/config"))?,
                "protected"
            );
        }
        client.close().await?;
    }
    http_mode(root.path()).await?;
    Ok(())
}

async fn http_mode(root: &std::path::Path) -> Result<(), Box<dyn Error>> {
    let (_url, client, child) = start_http(root, &["--tool-mode", "codemode"]).await;
    let mut names: Vec<_> = list_tools(&client)
        .await
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(names, CODEMODE_TOOLS);
    assert_rejected(&client, "learning_command", json!({"args":["guide"]})).await;
    assert_rejected(&client, "learning_guide", json!({"cwd":"/"})).await;
    let value = call_json(&client, "learning_list_subjects", json!({}), TIMEOUT).await;
    assert_eq!(value["repository"], json!(root.canonicalize()?));
    assert_eq!(value["data"]["subjects"], json!([]));
    stop_http(client, child).await;
    Ok(())
}
