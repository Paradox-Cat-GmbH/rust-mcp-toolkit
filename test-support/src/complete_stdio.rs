//! Shared black-box acceptance harness for production command adapters.

use crate::{mcp, process, responses};
use serde_json::{Value, json};
use std::time::Duration;

pub async fn verify(
    binary: &str,
    executable: &str,
    tool: &str,
    mut args: Value,
    missing_output: bool,
) {
    let root = tempfile::tempdir().unwrap();
    let fixture = root.path().join(executable);
    process::write_executable_script(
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
    );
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
            process::prepend_path(root.path(), std::env::var_os("PATH")),
        );
    let mut client = mcp::spawn_stdio(command).await.unwrap();
    let tools = mcp::list_tools(&client).await;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name.as_ref(), tool);
    let schema = serde_json::to_string(&tools[0].input_schema).unwrap();
    for obsolete in ["max_lines", "stderr_max_lines", "max_line_length", "run_id"] {
        assert!(!schema.contains(obsolete), "{schema}");
    }
    for removed in ["read_output", "search_output"] {
        mcp::assert_rejected(&client, removed, json!({})).await;
    }
    let text = mcp::call_text(&client, tool, args, Duration::from_secs(10)).await;
    assert!(text.starts_with("exit_code: 0"));
    assert!(text.contains("\n\nstdout:\nout-0-λ🙂\nout-1-λ🙂\n"));
    assert!(text.contains("\n\nstderr:\nerr-0-λ🙂\nerr-1-λ🙂\n"));
    let result = serde_json::to_value(responses::decode_command_text(&text).unwrap()).unwrap();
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
