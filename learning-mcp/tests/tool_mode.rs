#![expect(
    clippy::too_many_lines,
    reason = "end-to-end mode and confinement lifecycle"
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
// Proves: learning modes expose separate interfaces while keeping the repository pinned.
// Flow: launch each stdio mode and codemode over HTTP, inspect tools, invoke guide and subject operations, and reject traversal and repository overrides.
#[tokio::test]
async fn tool_modes_and_pinned_repository() -> Result<(), Box<dyn Error>> {
    let binary = env!("CARGO_BIN_EXE_learning-mcp");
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
    std::fs::create_dir(root.path().join(".git"))?;
    std::fs::write(root.path().join(".git/config"), "protected")?;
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
        let mut client = ().serve(TokioChildProcess::new(command)?).await?;
        let tools = client.peer().list_all_tools().await?;
        let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
        names.sort();
        if mode != Some("codemode") {
            assert_eq!(names, ["learning_command"]);
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("learning_command")
                        .with_arguments(json!({"args":["guide"]}).as_object().unwrap().clone()),
                )
                .await?;
            assert!(
                result.content[0]
                    .as_text()
                    .unwrap()
                    .text
                    .contains("schema_version:")
            );
        } else {
            assert_eq!(
                names,
                [
                    "learning_due_reviews",
                    "learning_guide",
                    "learning_list_subjects",
                    "learning_list_topics",
                    "learning_validate"
                ]
            );
            let rejected = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("learning_command")
                        .with_arguments(json!({"args":["guide"]}).as_object().unwrap().clone()),
                )
                .await;
            assert!(rejected.is_err() || rejected.unwrap().is_error == Some(true));
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("learning_guide").with_arguments(
                        json!({"section":"plan", "offset":0, "limit":50})
                            .as_object()
                            .unwrap()
                            .clone(),
                    ),
                )
                .await?;
            let value: Value = serde_json::from_str(&result.content[0].as_text().unwrap().text)?;
            assert_eq!(value["section"], "plan");
            assert_eq!(value["repository"], json!(root.path().canonicalize()?));
            assert_described(&tools, "learning_guide", &value);
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("learning_list_subjects")
                        .with_arguments(json!({"as_of":"2026-01-01"}).as_object().unwrap().clone()),
                )
                .await?;
            let value: Value = serde_json::from_str(&result.content[0].as_text().unwrap().text)?;
            assert_eq!(value["data"]["subjects"], json!([]));
            assert_described(&tools, "learning_list_subjects", &value);
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("learning_list_topics").with_arguments(
                        json!({"subject_id":"../escape"})
                            .as_object()
                            .unwrap()
                            .clone(),
                    ),
                )
                .await?;
            let value: Value = serde_json::from_str(&result.content[0].as_text().unwrap().text)?;
            assert_eq!(value["issues"][0]["rule"], "query.subject");
            assert_eq!(value["repository"], json!(root.path().canonicalize()?));
            assert!(value.get("output").is_none());
            assert_described(&tools, "learning_list_topics", &value);
            for name in [
                "learning_guide",
                "learning_due_reviews",
                "learning_validate",
            ] {
                let result = client
                    .peer()
                    .call_tool(
                        CallToolRequestParams::new(name)
                            .with_arguments(json!({}).as_object().unwrap().clone()),
                    )
                    .await?;
                let value: Value =
                    serde_json::from_str(&result.content[0].as_text().unwrap().text)?;
                assert_described(&tools, name, &value);
            }
            for name in ["learning_due_reviews", "learning_validate"] {
                let result =
                    client
                        .peer()
                        .call_tool(CallToolRequestParams::new(name).with_arguments(
                            json!({"as_of":"invalid"}).as_object().unwrap().clone(),
                        ))
                        .await?;
                let value: Value =
                    serde_json::from_str(&result.content[0].as_text().unwrap().text)?;
                assert_eq!(value["issues"][0]["rule"], "query.date");
                assert_eq!(value["repository"], json!(root.path().canonicalize()?));
                assert!(value.get("output").is_none());
                assert_described(&tools, name, &value);
            }
            let rejected = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("learning_guide")
                        .with_arguments(json!({"cwd":"/"}).as_object().unwrap().clone()),
                )
                .await;
            assert!(rejected.is_err() || rejected.unwrap().is_error == Some(true));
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
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_learning-mcp"))
        .current_dir(root)
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_learning-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .args(["--tool-mode", "codemode", "--bind", &address.to_string()])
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
            "learning_due_reviews",
            "learning_guide",
            "learning_list_subjects",
            "learning_list_topics",
            "learning_validate"
        ]
    );
    let rejected = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("learning_command")
                .with_arguments(json!({"args":["guide"]}).as_object().unwrap().clone()),
        )
        .await;
    assert!(rejected.is_err() || rejected.unwrap().is_error == Some(true));
    let rejected = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("learning_guide")
                .with_arguments(json!({"cwd":"/"}).as_object().unwrap().clone()),
        )
        .await;
    assert!(rejected.is_err() || rejected.unwrap().is_error == Some(true));
    let result = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("learning_list_subjects")
                .with_arguments(json!({}).as_object().unwrap().clone()),
        )
        .await?;
    let value: Value = serde_json::from_str(&result.content[0].as_text().unwrap().text)?;
    assert_eq!(value["repository"], json!(root.canonicalize()?));
    assert_eq!(value["data"]["subjects"], json!([]));
    client.close().await?;
    child.kill().await?;
    child.wait().await?;
    Ok(())
}
