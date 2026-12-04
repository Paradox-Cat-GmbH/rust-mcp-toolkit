//! Shared black-box acceptance harness for production command adapters.
#[path = "command_response.rs"]
mod command_response;
use rmcp::{ServiceExt, model::CallToolRequestParams, transport::TokioChildProcess};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

pub(crate) async fn verify(
    binary: &str,
    executable: &str,
    tool: &str,
    mut args: Value,
    missing_output: bool,
) {
    let root = tempfile::tempdir().unwrap();
    let fixture = root.path().join(executable);
    std::fs::write(
        &fixture,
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
if [ "$FIXTURE_FFMPEG" = yes ]; then
  for last do :; done
  printf created > "$last"
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.path().join("input.h264"), "fixture").unwrap();
    args["cwd"] = json!(root.path());
    if tool == "run_ffmpeg" {
        args.as_object_mut().unwrap().remove("cwd");
    }
    let counter = root.path().join("counter");
    let mut command = tokio::process::Command::new(binary);
    command
        .current_dir(root.path())
        .env("COUNTER", &counter)
        .env(
            "FIXTURE_FFMPEG",
            if tool == "run_ffmpeg" && !missing_output {
                "yes"
            } else {
                "no"
            },
        )
        .env(
            "PATH",
            format!(
                "{}:{}",
                root.path().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .kill_on_drop(true);
    let mut client = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();
    let tools = client.peer().list_tools(Default::default()).await.unwrap();
    assert_eq!(tools.tools.len(), 1);
    assert_eq!(tools.tools[0].name.as_ref(), tool);
    let schema = serde_json::to_string(&tools.tools[0].input_schema).unwrap();
    for obsolete in ["max_lines", "stderr_max_lines", "max_line_length", "run_id"] {
        assert!(!schema.contains(obsolete), "{schema}");
    }
    for removed in ["read_output", "search_output"] {
        let result = client
            .peer()
            .call_tool(CallToolRequestParams::new(removed).with_arguments(serde_json::Map::new()))
            .await;
        assert!(result.is_err() || result.unwrap().is_error == Some(true));
    }
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        client.peer().call_tool(
            CallToolRequestParams::new(tool.to_owned())
                .with_arguments(args.as_object().unwrap().clone()),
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
    if missing_output {
        assert!(
            result["error"]
                .as_str()
                .unwrap()
                .contains("ffmpeg reported success but")
        );
    } else {
        assert!(result.get("error").is_none(), "{result}");
    }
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
