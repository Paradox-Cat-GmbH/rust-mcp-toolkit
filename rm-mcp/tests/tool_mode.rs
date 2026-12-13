#![cfg(unix)]
#![expect(
    clippy::too_many_lines,
    reason = "end-to-end mode and approval lifecycle"
)]
use rmcp::{
    model::CallToolRequestParams,
    service::ServiceExt,
    transport::{StreamableHttpClientTransport, TokioChildProcess},
};
use serde_json::{Value, json};
use std::{error::Error, path::Path};

type TestResult = Result<(), Box<dyn Error>>;

async fn call(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    name: &str,
    args: Value,
) -> Result<Value, Box<dyn Error>> {
    let result = client
        .peer()
        .call_tool(
            CallToolRequestParams::new(name.to_owned())
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await?;
    Ok(serde_json::from_str(
        &result.content[0].as_text().unwrap().text,
    )?)
}

fn git(root: &Path, args: &[&str]) {
    assert!(
        std::process::Command::new("git")
            .current_dir(root)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: removal modes isolate tool surfaces and preserve repository and approval gates.
// Flow: launch each stdio mode and codemode over HTTP, inspect tools, reject protected and unauthorized requests, then prepare and confirm a removal.
#[tokio::test]
async fn mode_isolation_and_approval() -> TestResult {
    let binary = env!("CARGO_BIN_EXE_rm-mcp");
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
    git(root.path(), &["init", "-q"]);
    git(
        root.path(),
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/repo.git",
        ],
    );
    std::fs::write(root.path().join("file"), "contents")?;
    for mode in [None, Some("direct"), Some("codemode")] {
        let mut command = tokio::process::Command::new(binary);
        command
            .current_dir(root.path())
            .args(["--allow-repo", "example/repo"]);
        if let Some(mode) = mode {
            command.args(["--tool-mode", mode]);
        }
        let mut client = ().serve(TokioChildProcess::new(command)?).await?;
        let tools = client.peer().list_all_tools().await?;
        let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
        names.sort();
        if mode != Some("codemode") {
            assert_eq!(names, ["remove_path"]);
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("remove_path").with_arguments(
                        json!({"path":"file","recursive":false,"dry_run":true})
                            .as_object()
                            .unwrap()
                            .clone(),
                    ),
                )
                .await?;
            assert!(
                result.content[0]
                    .as_text()
                    .unwrap()
                    .text
                    .starts_with("success: true")
            );
        } else {
            assert_eq!(names, ["confirm_remove", "prepare_remove"]);
            let rejected = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("remove_path")
                        .with_arguments(json!({}).as_object().unwrap().clone()),
                )
                .await;
            assert!(rejected.is_err() || rejected.unwrap().is_error == Some(true));
            let protected = call(
                &client,
                "prepare_remove",
                json!({"path":".git/config","recursive":false}),
            )
            .await?;
            assert_eq!(protected["success"], false);
            assert_described(&tools, "prepare_remove", &protected);
            let outside = tempfile::tempdir()?;
            std::fs::write(outside.path().join("file"), "outside")?;
            assert_eq!(
                call(
                    &client,
                    "prepare_remove",
                    json!({"path":"file","recursive":false,"cwd":outside.path()})
                )
                .await?["success"],
                false
            );
            assert_eq!(
                call(
                    &client,
                    "confirm_remove",
                    json!({"path":"file","recursive":false,"request_id":"bad"})
                )
                .await?["success"],
                false
            );
            let prepared = call(
                &client,
                "prepare_remove",
                json!({"path":"file","recursive":false}),
            )
            .await?;
            assert_eq!(prepared["success"], true);
            assert_described(&tools, "prepare_remove", &prepared);
            assert!(root.path().join("file").exists());
            let request =
                json!({"path":"file","recursive":false,"request_id":prepared["request_id"]});
            let confirmed = call(&client, "confirm_remove", request.clone()).await?;
            assert_eq!(confirmed["success"], true);
            assert_described(&tools, "confirm_remove", &confirmed);
            let repeated = call(&client, "confirm_remove", request).await?;
            assert_eq!(repeated["success"], false);
            assert_described(&tools, "confirm_remove", &repeated);
        }
        client.close().await?;
    }
    std::fs::write(root.path().join("file"), "contents")?;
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

async fn http_mode(root: &Path) -> TestResult {
    use std::{process::Stdio, time::Duration};
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    drop(listener);
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_rm-mcp"))
        .current_dir(root)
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
    assert_eq!(names, ["confirm_remove", "prepare_remove"]);
    let rejected = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("remove_path")
                .with_arguments(json!({}).as_object().unwrap().clone()),
        )
        .await;
    assert!(rejected.is_err() || rejected.unwrap().is_error == Some(true));
    let outside = tempfile::tempdir()?;
    std::fs::write(outside.path().join("file"), "outside")?;
    assert_eq!(
        call(
            &client,
            "prepare_remove",
            json!({"path":"file","recursive":false,"cwd":outside.path()})
        )
        .await?["success"],
        false
    );
    assert_eq!(
        call(
            &client,
            "confirm_remove",
            json!({"path":"file","recursive":false,"request_id":"bad"})
        )
        .await?["success"],
        false
    );
    assert!(root.join("file").exists());
    let prepared = call(
        &client,
        "prepare_remove",
        json!({"path":"file","recursive":false}),
    )
    .await?;
    assert_eq!(prepared["success"], true);
    let request = json!({"path":"file","recursive":false,"request_id":prepared["request_id"]});
    assert_eq!(
        call(&client, "confirm_remove", request.clone()).await?["success"],
        true
    );
    assert_eq!(
        call(&client, "confirm_remove", request).await?["success"],
        false
    );
    assert!(!root.join("file").exists());
    assert!(outside.path().join("file").exists());
    client.close().await?;
    child.kill().await?;
    child.wait().await?;
    Ok(())
}
