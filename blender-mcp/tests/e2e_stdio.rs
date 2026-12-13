#![cfg(unix)]
//! Production stdio tests with a deterministic installed-CLI substitute.

use rmcp::serde_json::{self, Value, json};
use std::{os::unix::fs::PermissionsExt, path::Path, process::Stdio, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
};

struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: u64,
}

impl Client {
    async fn start(path: &str, cwd: &Path) -> Self {
        Self::start_mode(path, cwd, &[]).await
    }

    async fn start_mode(path: &str, cwd: &Path, args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_blender-mcp"))
            .args(args)
            .env("PATH", path)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut client = Self {
            child,
            input,
            output,
            id: 0,
        };
        let response = client
            .request(
                "initialize",
                json!({
                    "protocolVersion":"2025-11-25",
                    "capabilities":{},
                    "clientInfo":{"name":"blender-e2e","version":"1"}
                }),
            )
            .await;
        assert!(response.get("error").is_none(), "{response}");
        client
            .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        client
    }

    async fn send(&mut self, value: Value) {
        self.input
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
        self.input.flush().await.unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await;
        loop {
            let mut line = String::new();
            let count =
                tokio::time::timeout(Duration::from_secs(30), self.output.read_line(&mut line))
                    .await
                    .expect("MCP response timed out")
                    .unwrap();
            assert_ne!(count, 0, "server exited before responding");
            let response: Value = serde_json::from_str(&line).unwrap();
            if response["id"] == id {
                return response;
            }
        }
    }

    async fn call(&mut self, arguments: Value) -> String {
        let response = self
            .request(
                "tools/call",
                json!({
                    "name":"blender_command", "arguments":arguments
                }),
            )
            .await;
        assert!(response.get("error").is_none(), "{response}");
        assert_ne!(response["result"]["isError"], true, "{response}");
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn close(mut self) {
        self.child.kill().await.unwrap();
        self.child.wait().await.unwrap();
    }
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
    let help = std::process::Command::new(binary)
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8(help.stdout).unwrap();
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
    let fake = temp.path().join("blender");
    std::fs::write(
        &fake,
        "#!/bin/sh\nprintf 'fixture stdout\\n'\nprintf 'fixture stderr\\n' >&2\n",
    )
    .unwrap();
    std::fs::set_permissions(fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        temp.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut baseline = None;
    let mut direct_error = None;
    for (mode, flags) in [
        ("default", vec![]),
        ("direct", vec!["--tool-mode", "direct"]),
        ("codemode", vec!["--tool-mode", "codemode"]),
    ] {
        let mut client = Client::start_mode(&path, temp.path(), &flags).await;
        let tools = client.request("tools/list", json!({})).await["result"]["tools"].clone();
        assert_eq!(tools.as_array().unwrap().len(), 1);
        assert_eq!(tools[0]["name"], "blender_command");
        if let Some(expected) = &baseline {
            assert_eq!(&tools, expected);
        } else {
            baseline = Some(tools);
        }
        let success = client.call(json!({"args":[]})).await;
        let error = client
            .call(json!({"args":[], "cwd":temp.path().join("missing")}))
            .await;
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
            if let Some(expected) = &direct_error {
                assert_eq!(&error, expected);
            } else {
                direct_error = Some(error);
            }
        }
        client.close().await;
    }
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
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(&work).unwrap();
    let executable = bin.join("blender");
    std::fs::write(&executable, "#!/bin/sh\nprintf 'cwd=%s\\n' \"$PWD\"\nprintf 'argc=%s\\n' \"$#\"\nfor arg in \"$@\"; do printf 'arg=<%s>\\n' \"$arg\"; done\nprintf 'fixture stderr\\n' >&2\ncase \"$1\" in fail) exit 23;; esac\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut client = Client::start(&path, temp.path()).await;
    let tools = client.request("tools/list", json!({})).await;
    let listed = tools["result"]["tools"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "{tools}");
    assert_eq!(listed[0]["name"], "blender_command");
    let schema = &listed[0]["inputSchema"];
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
    let result = client.call(json!({"args":["--background", "", "space here", injection, "--python-expr", "print('hello')"]})).await;
    assert!(result.contains("exit_code: 0"), "{result}");
    assert!(
        result.contains(&format!(
            "cwd={}",
            temp.path().canonicalize().unwrap().display()
        )),
        "{result}"
    );
    assert!(
        result.contains("argc=6\narg=<--background>\narg=<>\narg=<space here>"),
        "{result}"
    );
    assert!(result.contains(&format!("arg=<{injection}>")), "{result}");
    assert!(
        result.contains("arg=<--python-expr>\narg=<print('hello')>"),
        "{result}"
    );
    assert!(result.contains("stderr:\nfixture stderr"), "{result}");
    assert!(!sentinel.exists());
    let result = client.call(json!({"args":["fail"],"cwd":work})).await;
    assert!(result.contains("exit_code: 23"), "{result}");
    assert!(
        result.contains(&format!("cwd={}", work.canonicalize().unwrap().display())),
        "{result}"
    );
    assert!(result.contains("argc=1\narg=<fail>"), "{result}");
    assert!(result.contains("stderr:\nfixture stderr"), "{result}");
    for invalid in [temp.path().join("missing"), executable] {
        let result = client.call(json!({"args":[],"cwd":invalid})).await;
        assert!(result.contains("Invalid cwd"), "{result}");
    }
    client.close().await;
}

// Requirement: (BLENDER-001) | specs/blender/spec.md#requirement-blender-001-blender-cli-execution
// Blender's headless Python interface remains available.
// Scenario: (BLENDER-001-d) | specs/blender/spec.md#scenario-headless-python
// A caller can execute Python in a real Blender process in background mode.
// Proves: real Blender accepts the forwarded background Python invocation.
// Flow: when Blender is installed, call it through the production stdio server, inspect output, and stop it.
#[tokio::test]
async fn real_blender_headless_python_when_installed() {
    let path = std::env::var("PATH").unwrap_or_default();
    match std::process::Command::new("blender")
        .arg("--version")
        .output()
    {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Skipping real Blender smoke: blender not found on PATH");
            return;
        }
        Err(error) => panic!("failed to probe installed Blender: {error}"),
        Ok(output) => assert!(
            output.status.success(),
            "Blender version probe failed: {output:?}"
        ),
    }
    let temp = TempDir::new().unwrap();
    let mut client = Client::start(&path, temp.path()).await;
    let result = client
        .call(json!({"args":["--background","--factory-startup","--python-expr","print('BLENDER_MCP_SMOKE_OK')"]}))
        .await;
    assert!(result.contains("exit_code: 0"), "{result}");
    assert!(result.contains("BLENDER_MCP_SMOKE_OK"), "{result}");
    client.close().await;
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
