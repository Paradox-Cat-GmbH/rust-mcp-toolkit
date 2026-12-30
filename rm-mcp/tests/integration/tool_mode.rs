use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use test_support::{git::git_command, mcp};

const TIMEOUT: Duration = Duration::from_secs(15);

fn assert_described(tools: &[rmcp::model::Tool], name: &str, value: &Value) {
    let desc = tools
        .iter()
        .find(|t| t.name == name)
        .unwrap()
        .description
        .as_deref()
        .unwrap();
    for key in value.as_object().unwrap().keys() {
        assert!(desc.contains(key), "{name}: {key} missing in {desc}");
    }
}

async fn assert_codemode_lifecycle(client: &mcp::Client, root: &Path, check_desc: bool) {
    let tools = mcp::list_tools(client).await;
    let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(names, ["confirm_remove", "prepare_remove"]);
    mcp::assert_rejected(client, "remove_path", json!({})).await;

    if check_desc {
        let protected = mcp::call_json(
            client,
            "prepare_remove",
            json!({"path":".git/config","recursive":false}),
            TIMEOUT,
        )
        .await;
        assert_eq!(protected["success"], false);
        assert_described(&tools, "prepare_remove", &protected);
    }

    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("file"), "outside").unwrap();
    assert_eq!(
        mcp::call_json(
            client,
            "prepare_remove",
            json!({"path":"file","recursive":false,"cwd":outside.path()}),
            TIMEOUT
        )
        .await["success"],
        false
    );
    assert_eq!(
        mcp::call_json(
            client,
            "confirm_remove",
            json!({"path":"file","recursive":false,"request_id":"bad"}),
            TIMEOUT
        )
        .await["success"],
        false
    );
    assert!(root.join("file").exists());

    let prepared = mcp::call_json(
        client,
        "prepare_remove",
        json!({"path":"file","recursive":false}),
        TIMEOUT,
    )
    .await;
    assert_eq!(prepared["success"], true);
    if check_desc {
        assert_described(&tools, "prepare_remove", &prepared);
    }
    assert!(root.join("file").exists());

    let request = json!({"path":"file","recursive":false,"request_id":prepared["request_id"]});
    let confirmed = mcp::call_json(client, "confirm_remove", request.clone(), TIMEOUT).await;
    assert_eq!(confirmed["success"], true);
    if check_desc {
        assert_described(&tools, "confirm_remove", &confirmed);
    }
    let repeated = mcp::call_json(client, "confirm_remove", request, TIMEOUT).await;
    assert_eq!(repeated["success"], false);
    if check_desc {
        assert_described(&tools, "confirm_remove", &repeated);
    }
    assert!(!root.join("file").exists());
    assert!(outside.path().join("file").exists());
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
async fn mode_isolation_and_approval() {
    let binary = env!("CARGO_BIN_EXE_rm-mcp");
    let help = std::process::Command::new(binary)
        .arg("--help")
        .output()
        .unwrap();
    assert!(
        String::from_utf8(help.stdout)
            .unwrap()
            .contains("--tool-mode")
    );
    assert!(
        !std::process::Command::new(binary)
            .args(["--tool-mode", "invalid"])
            .output()
            .unwrap()
            .status
            .success()
    );

    let root = tempfile::tempdir().unwrap();
    assert!(
        git_command(root.path())
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        git_command(root.path())
            .args([
                "remote",
                "add",
                "origin",
                "https://github.com/example/repo.git"
            ])
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(root.path().join("file"), "contents").unwrap();

    for mode in [None, Some("direct"), Some("codemode")] {
        let mut command = tokio::process::Command::new(binary);
        command
            .current_dir(root.path())
            .args(["--allow-repo", "example/repo"]);
        if let Some(mode) = mode {
            command.args(["--tool-mode", mode]);
        }
        let mut client = mcp::spawn_stdio(command).await.unwrap();
        if mode != Some("codemode") {
            assert_eq!(mcp::tool_names(&client).await, ["remove_path"]);
            let text = mcp::call_text(
                &client,
                "remove_path",
                json!({"path":"file","recursive":false,"dry_run":true}),
                TIMEOUT,
            )
            .await;
            assert!(text.starts_with("success: true"));
        } else {
            assert_codemode_lifecycle(&client, root.path(), true).await;
        }
        client.close().await.unwrap();
    }

    std::fs::write(root.path().join("file"), "contents").unwrap();
    let address = mcp::free_loopback_addr();
    let mut child = tokio::process::Command::new(binary)
        .current_dir(root.path())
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
        .spawn()
        .unwrap();
    let mut client =
        mcp::connect_http(&format!("http://{address}/mcp"), Duration::from_secs(10)).await;
    assert_codemode_lifecycle(&client, root.path(), false).await;
    client.close().await.unwrap();
    let _ = child.kill().await;
    let _ = child.wait().await;
}
