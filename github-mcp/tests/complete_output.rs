#![cfg(unix)]

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;
use rmcp::model::CallToolRequestParams;
use rmcp::service::ServiceExt;
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;
use tempfile::TempDir;

// Requirement: (CMD-004) | specs/cmd/spec.md#requirement-cmd-004-complete-public-tool-surface
// Product tools return complete output directly.
// Scenario: (CMD-004-a) | specs/cmd/spec.md#scenario-product-tools-return-complete-output-directly
// gh_command returns complete streams directly; the separate watch tool adds no output previews.
// Requirement: (CMD-013) | specs/cmd/spec.md#requirement-cmd-013-readable-command-responses
// Command logs are plain text with physical newlines and no arrays.
// Scenario: (CMD-013-a) | specs/cmd/spec.md#scenario-plain-command-metadata-with-unchanged-streams
// Real command output is readable without changing stdout or stderr.
// Requirement: (GHMCP-001) | specs/github-mcp/spec.md#requirement-ghmcp-001-read-only-issue-and-pr-listing
// Read-only listings require no write mode or repository allow-list.
// Scenario: (GHMCP-001-c) | specs/github-mcp/spec.md#scenario-listing-works-without-write-mode
// Issue listing succeeds without write mode or an allow-list.
// Requirement: (CMD-003) | specs/cmd/spec.md#requirement-cmd-003-cmdresult-envelope-and-concurrent-capture
// Successful commands preserve status and both complete output streams.
// Scenario: (CMD-003-a) | specs/cmd/spec.md#scenario-successful-command-returns-full-envelope
// The success envelope contains the exit status and exact complete stdout and stderr.
// Requirement: (CMD-006) | specs/cmd/spec.md#requirement-cmd-006-unmodified-text-output
// Long Unicode output remains unmodified below the safety ceiling.
// Scenario: (CMD-006-a) | specs/cmd/spec.md#scenario-long-unicode-and-escaped-lines-remain-complete
// Long Unicode UTF-8 content survives transport exactly.
// Proves: the GitHub production MCP boundary returns complete long stdout and stderr as raw multiline text using an isolated fake gh process.
// Flow: create local fake gh and isolated HOME/XDG directories, start the production stdio binary with a scrubbed environment, discover tools, execute once, compare exact streams and close.
#[tokio::test]
async fn complete_output() {
    let root = TempDir::new().unwrap();
    for directory in [
        "home",
        "xdg-config",
        "xdg-cache",
        "xdg-data",
        "xdg-state",
        "gh-config",
    ] {
        std::fs::create_dir(root.path().join(directory)).unwrap();
    }
    let gh = root.path().join("gh");
    std::fs::write(
        &gh,
        r#"#!/bin/sh
printf 'called\n' >> "$COUNTER"
i=0
while [ "$i" -lt 100 ]; do
  printf 'out-%s-λ🙂\n' "$i"
  printf 'err-%s-λ🙂\n' "$i" >&2
  i=$((i+1))
done
i=0
while [ "$i" -lt 2000 ]; do printf 'λ🙂'; i=$((i+1)); done
printf 'FINAL-STDOUT'
printf 'FINAL-STDERR' >&2
"#,
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let counter = root.path().join("counter");
    let command = tokio::process::Command::new(env!("CARGO_BIN_EXE_github-mcp")).configure(|cmd| {
        cmd.env_clear()
            .current_dir(root.path())
            .env("PATH", root.path())
            .env("HOME", root.path().join("home"))
            .env("XDG_CONFIG_HOME", root.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", root.path().join("xdg-cache"))
            .env("XDG_DATA_HOME", root.path().join("xdg-data"))
            .env("XDG_STATE_HOME", root.path().join("xdg-state"))
            .env("GH_CONFIG_DIR", root.path().join("gh-config"))
            .env("TMPDIR", root.path())
            .env("COUNTER", &counter);
    });
    let mut client = tokio::time::timeout(
        Duration::from_secs(10),
        ().serve(TokioChildProcess::new(command).unwrap()),
    )
    .await
    .unwrap()
    .unwrap();
    let tools = client.peer().list_tools(Default::default()).await.unwrap();
    let names: Vec<_> = tools.tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(names, ["gh_command", "pr_merge_watch"]);
    let gh_command = tools
        .tools
        .iter()
        .find(|tool| tool.name == "gh_command")
        .unwrap();
    let schema = serde_json::to_string(&gh_command.input_schema).unwrap();
    for obsolete in ["max_lines", "stderr_max_lines", "max_line_length", "run_id"] {
        assert!(!schema.contains(obsolete), "{schema}");
    }
    for removed in ["read_output", "search_output"] {
        let result = client
            .peer()
            .call_tool(CallToolRequestParams::new(removed).with_arguments(Default::default()))
            .await;
        assert!(result.is_err() || result.unwrap().is_error == Some(true));
    }
    let arguments = json!({"command":"issue", "args":["list"], "repo":"owner/repo"});
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        client.peer().call_tool(
            CallToolRequestParams::new("gh_command")
                .with_arguments(arguments.as_object().unwrap().clone()),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let text = result.content[0].as_text().unwrap().text.as_str();
    assert!(text.starts_with("exit_code: 0"));
    assert!(text.contains("\n\nstdout:\nout-0-λ🙂\nout-1-λ🙂\n"));
    assert!(text.contains("\n\nstderr:\nerr-0-λ🙂\nerr-1-λ🙂\n"));
    let result = serde_json::to_value(command_response::decode_text(text).unwrap()).unwrap();
    assert!(result.get("error").is_none(), "{result}");
    assert_eq!(result["exit_code"], 0);
    assert!(result.get("run_id").is_none() && result.get("omitted").is_none());
    let stdout = result["output"][0].as_str().unwrap();
    let stderr = result["stderr"][0].as_str().unwrap();
    let expected: String = (0..100).map(|i| format!("out-{i}-λ🙂\n")).collect();
    assert_eq!(
        stdout,
        format!("{expected}{}FINAL-STDOUT", "λ🙂".repeat(2000))
    );
    let expected: String = (0..100).map(|i| format!("err-{i}-λ🙂\n")).collect();
    assert_eq!(stderr, format!("{expected}FINAL-STDERR"));
    assert_eq!(std::fs::read_to_string(counter).unwrap(), "called\n");
    client.close().await.unwrap();
}
