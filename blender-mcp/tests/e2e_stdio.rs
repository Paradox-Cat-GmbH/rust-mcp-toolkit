#![cfg(unix)]
//! Production stdio tests with a deterministic installed-CLI substitute.

use serde_json::{Value, json};
use std::{ffi::OsStr, path::Path, time::Duration};
use tempfile::TempDir;
use test_support::{mcp, process};
use tokio::process::Command;

const TIMEOUT: Duration = Duration::from_secs(30);

async fn start_blender(path: &OsStr, cwd: &Path, args: &[&str]) -> mcp::Client {
    let mut command = Command::new(env!("CARGO_BIN_EXE_blender-mcp"));
    command.args(args).env("PATH", path).current_dir(cwd);
    mcp::spawn_stdio(command).await.unwrap()
}

async fn call_blender(client: &mcp::Client, arguments: Value) -> String {
    let result = mcp::call_tool(client, "blender_command", arguments, TIMEOUT).await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    result.content[0].as_text().unwrap().text.clone()
}

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-b) | specs/cmd/spec.md#scenario-native-tool-wrappers-preserve-command-interfaces-and-emit-json-in-codemode
// External native-tool wrappers keep their existing command tool interface and emit bounded JSON results in codemode.
// Proves: Blender startup modes retain the tool interface and present results appropriately.
// Flow: launch each mode with a fixture, inspect tools and compare successful and rejected calls.
#[tokio::test]
async fn tool_mode_startup_and_result_presentation() {
    let binary = env!("CARGO_BIN_EXE_blender-mcp");
    let help = String::from_utf8(
        std::process::Command::new(binary)
            .arg("--help")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    for text in ["--tool-mode", "direct", "codemode"] {
        assert!(help.contains(text), "{help}");
    }
    let invalid = std::process::Command::new(binary)
        .args(["--tool-mode", "invalid"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid"));

    let temp = TempDir::new().unwrap();
    process::write_executable_script(
        &temp.path().join("blender"),
        "#!/bin/sh\nprintf 'fixture stdout\\n'\nprintf 'fixture stderr\\n' >&2\n",
    );
    let path = process::prepend_path(temp.path(), std::env::var_os("PATH"));
    let run_mode = |mode: &'static str, flags: &'static [&'static str]| {
        let path = path.clone();
        let dir = temp.path().to_path_buf();
        async move {
            let mut client = start_blender(&path, &dir, flags).await;
            let tools = mcp::list_tools(&client).await;
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0].name.as_ref(), "blender_command");
            let listing = serde_json::to_value(&tools).unwrap();
            let success = call_blender(&client, json!({"args": []})).await;
            let error =
                call_blender(&client, json!({"args": [], "cwd": dir.join("missing")})).await;
            if mode == "codemode" {
                let success: cmd_mcp::CmdResult = serde_json::from_str(&success).unwrap();
                assert_eq!(success.exit_code, Some(0));
                assert_eq!(success.output.concat(), "fixture stdout\n");
                assert_eq!(success.stderr.concat(), "fixture stderr\n");
                let error: cmd_mcp::CmdResult = serde_json::from_str(&error).unwrap();
                assert!(error.error.unwrap().contains("Invalid cwd"));
            } else {
                assert_eq!(
                    success,
                    "exit_code: 0\n\nstdout:\nfixture stdout\n\n\nstderr:\nfixture stderr\n"
                );
                assert!(error.starts_with("error: Invalid cwd"));
            }
            client.close().await.unwrap();
            (listing, error)
        }
    };
    let (def, dir, code) = tokio::join!(
        run_mode("default", &[]),
        run_mode("direct", &["--tool-mode", "direct"]),
        run_mode("codemode", &["--tool-mode", "codemode"]),
    );
    assert_eq!(def.0, dir.0);
    assert_eq!(def.0, code.0);
    assert_eq!(def.1, dir.1);
}

// Requirement: (BLENDER-001) | specs/blender/spec.md#requirement-blender-001-blender-cli-execution
// Blender requests run the installed CLI with literal arguments and preserve results.
// Scenario: (BLENDER-001-a) | specs/blender/spec.md#scenario-literal-cli-arguments
// All supplied arguments are passed unchanged without added flags or shell interpretation.
// Scenario: (BLENDER-001-b) | specs/blender/spec.md#scenario-request-working-directory
// Omitted and explicit working directories select the child working directory.
// Scenario: (BLENDER-001-c) | specs/blender/spec.md#scenario-process-output-and-exit-status
// Successful and failing child output and exit status reach the caller.
// Scenario: (BLENDER-001-e) | specs/blender/spec.md#scenario-tool-discovery
// Tool discovery exposes blender_command with its argument schema.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The server communicates using stdio by default.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The production binary accepts MCP requests without a bind flag.
// Proves: the child receives the exact argument vector and cwd and returns both streams and status.
// Flow: install a fake blender on PATH, start the server, inspect discovery and calls, then stop it.
#[tokio::test]
async fn literal_arguments_cwd_and_results_over_stdio() {
    let temp = TempDir::new().unwrap();
    let bin = temp.path().join("bin");
    let work = temp.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let executable = bin.join("blender");
    process::write_executable_script(
        &executable,
        "#!/bin/sh\nprintf 'cwd=%s\\n' \"$PWD\"\nprintf 'argc=%s\\n' \"$#\"\nfor arg in \"$@\"; do printf 'arg=<%s>\\n' \"$arg\"; done\nprintf 'fixture stderr\\n' >&2\ncase \"$1\" in fail) exit 23;; esac\n",
    );
    let path = process::prepend_path(&bin, std::env::var_os("PATH"));
    let mut client = start_blender(&path, temp.path(), &[]).await;
    let listed = mcp::list_tools(&client).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name.as_ref(), "blender_command");
    let schema = &listed[0].input_schema;
    assert_eq!(schema["properties"]["args"]["type"], "array");
    assert_eq!(schema["properties"]["args"]["items"]["type"], "string");
    assert!(
        schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("args"))
    );
    assert!(schema["properties"].get("cwd").is_some());

    let sentinel = temp.path().join("injected");
    let injection = format!("$(touch {})", sentinel.display());
    let result = call_blender(
        &client,
        json!({"args":["--background", "", "space here", injection, "--python-expr", "print('hello')"]}),
    )
    .await;
    for needle in [
        "exit_code: 0".to_owned(),
        format!("cwd={}", temp.path().canonicalize().unwrap().display()),
        "argc=6\narg=<--background>\narg=<>\narg=<space here>".to_owned(),
        format!("arg=<{injection}>"),
        "arg=<--python-expr>\narg=<print('hello')>".to_owned(),
        "stderr:\nfixture stderr".to_owned(),
    ] {
        assert!(result.contains(&needle), "missing {needle:?} in {result}");
    }
    assert!(!sentinel.exists());

    let result = call_blender(&client, json!({"args":["fail"],"cwd":work})).await;
    assert!(
        result.contains("exit_code: 23")
            && result.contains("argc=1\narg=<fail>")
            && result.contains("stderr:\nfixture stderr"),
        "{result}"
    );
    assert!(
        result.contains(&format!("cwd={}", work.canonicalize().unwrap().display())),
        "{result}"
    );
    for invalid in [temp.path().join("missing"), executable] {
        let result = call_blender(&client, json!({"args":[],"cwd":invalid})).await;
        assert!(result.contains("Invalid cwd"), "{result}");
    }
    client.close().await.unwrap();
}

// Requirement: (BLENDER-001) | specs/blender/spec.md#requirement-blender-001-blender-cli-execution
// Blender's headless Python interface remains available.
// Scenario: (BLENDER-001-d) | specs/blender/spec.md#scenario-headless-python
// A caller can execute Python in a real Blender process in background mode.
// Proves: real Blender accepts the forwarded background Python invocation.
// Flow: when Blender is installed, call it through the production stdio server, inspect output, and stop it.
#[tokio::test]
async fn real_blender_headless_python_when_installed() {
    match std::process::Command::new("blender")
        .arg("--version")
        .output()
    {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => panic!("failed to probe installed Blender: {error}"),
        Ok(output) => assert!(
            output.status.success(),
            "Blender version probe failed: {output:?}"
        ),
    }
    let temp = TempDir::new().unwrap();
    let mut client = start_blender(
        &std::env::var_os("PATH").unwrap_or_default(),
        temp.path(),
        &[],
    )
    .await;
    let result = call_blender(
        &client,
        json!({"args":["--background","--factory-startup","--python-expr","print('BLENDER_MCP_SMOKE_OK')"]}),
    )
    .await;
    assert!(
        result.contains("exit_code: 0") && result.contains("BLENDER_MCP_SMOKE_OK"),
        "{result}"
    );
    client.close().await.unwrap();
}

// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// Always-loopback servers reject non-loopback HTTP binds.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// Blender refuses a wildcard HTTP bind at startup.
// Proves: the production server refuses a non-loopback address.
// Flow: start the production binary with a wildcard bind and inspect its failure.
#[tokio::test]
async fn rejects_non_loopback_bind() {
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        Command::new(env!("CARGO_BIN_EXE_blender-mcp"))
            .args(["--bind", "0.0.0.0:8080"])
            .output(),
    )
    .await
    .expect("non-loopback bind did not fail")
    .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .to_lowercase()
            .contains("loopback"),
        "{output:?}"
    );
}
