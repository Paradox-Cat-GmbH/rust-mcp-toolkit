#![cfg(unix)]
#![forbid(unsafe_code)]

use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    net::SocketAddr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, ChildStderr, Command},
    time::timeout,
};

const HTTP_PROTOCOL_VERSION: &str = "2025-11-25";
const CURL_IMAGE: &str = "curlimages/curl:8.12.1";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);
const DOCKER_TIMEOUT: Duration = Duration::from_secs(90);
const PROCESS_TIMEOUT: Duration = Duration::from_secs(8);
const NATIVE_WORKSPACE_RESULT: &str =
    r#"{"result":{"workspaces":[{"id":"docker-e2e-workspace","name":"Docker E2E Workspace"}]}}"#;

const DOCKER_SCRIPT: &str = r#"
set -eu
port=$1
endpoint="http://host.docker.internal:$port/mcp"

initialize_body='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"docker-http-e2e","version":"1"},"_meta":{"io.modelcontextprotocol/protocolVersion":"2025-11-25","io.modelcontextprotocol/clientCapabilities":{}}}}'
initialize_response=$(curl --noproxy '*' --silent --show-error --include \
  --connect-timeout 3 --max-time 10 \
  --header 'Accept: application/json, text/event-stream' \
  --header 'Content-Type: application/json' \
  --data-binary "$initialize_body" "$endpoint")
printf '<<<initialize>>>\n%s\n<<<END:initialize>>>\n' "$initialize_response"
session_id=$(printf '%s\n' "$initialize_response" | awk 'tolower($1) == "mcp-session-id:" { gsub(/\r/, "", $2); print $2; exit }')
test -n "$session_id"

post_session() {
  label=$1
  body=$2
  printf '<<<%s>>>\n' "$label"
  curl --noproxy '*' --silent --show-error --include \
    --connect-timeout 3 --max-time 10 \
    --header 'Accept: application/json, text/event-stream' \
    --header 'Content-Type: application/json' \
    --header "Mcp-Session-Id: $session_id" \
    --header 'MCP-Protocol-Version: 2025-11-25' \
    --data-binary "$body" "$endpoint"
  printf '\n<<<END:%s>>>\n' "$label"
}

post_session initialized '{"jsonrpc":"2.0","method":"notifications/initialized","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2025-11-25","io.modelcontextprotocol/clientCapabilities":{}}}}'
post_session tools-list '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2025-11-25","io.modelcontextprotocol/clientCapabilities":{}}}}'
post_session tools-call '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"herdr_command","arguments":{"args":["workspace","list"]},"_meta":{"io.modelcontextprotocol/protocolVersion":"2025-11-25","io.modelcontextprotocol/clientCapabilities":{}}}}'
"#;

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    bin: PathBuf,
    home: PathBuf,
    log: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let approved_temp = Path::new("/tmp/opencode");
        fs::create_dir_all(approved_temp).expect("create approved temporary directory");
        let temp = tempfile::tempdir_in(approved_temp).expect("create disposable fixture");
        let root = temp.path().to_owned();
        let bin = root.join("bin");
        let home = root.join("home");
        fs::create_dir_all(&bin).expect("create fake native executable directory");
        fs::create_dir_all(&home).expect("create isolated home directory");

        let fake = bin.join("herdr");
        fs::write(
            &fake,
            r##"#!/bin/sh
set -eu
printf '%s\n' '---CALL---' >> "$HERDR_TEST_LOG"
printf '%s\n' "$@" >> "$HERDR_TEST_LOG"
if [ "$#" -eq 2 ] && [ "$1" = "workspace" ] && [ "$2" = "list" ]; then
  printf '%s\n' '{"result":{"workspaces":[{"id":"docker-e2e-workspace","name":"Docker E2E Workspace"}]}}'
  exit 0
fi
printf 'unexpected fake Herdr invocation\n' >&2
exit 64
"##,
        )
        .expect("write fake native Herdr executable");
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755))
            .expect("make fake native Herdr executable");

        Self {
            _temp: temp,
            root: root.clone(),
            bin,
            home,
            log: root.join("herdr.log"),
        }
    }

    fn server_command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_herdr-mcp"));
        command
            .env_clear()
            .current_dir(&self.root)
            .env("PATH", &self.bin)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.home)
            .env("XDG_DATA_HOME", &self.home)
            .env("XDG_CACHE_HOME", &self.home)
            .env("XDG_STATE_HOME", &self.home)
            .env("TMPDIR", &self.root)
            .env("HERDR_TEST_LOG", &self.log)
            .env("NO_COLOR", "1")
            .args(["--bind", "0.0.0.0:0", "--timeout-seconds", "5"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }
}

struct RunningServer {
    child: Child,
    address: SocketAddr,
    _stderr: BufReader<ChildStderr>,
}

async fn start_server(fixture: &Fixture) -> RunningServer {
    let mut child = fixture
        .server_command()
        .spawn()
        .expect("spawn production Herdr HTTP server");
    let stderr = child.stderr.take().expect("capture server readiness");
    let mut stderr = BufReader::new(stderr);
    let mut line = String::new();
    assert_ne!(
        timeout(STARTUP_TIMEOUT, stderr.read_line(&mut line))
            .await
            .expect("HTTP server readiness timeout")
            .expect("read HTTP readiness line"),
        0,
        "HTTP server exited before readiness: {line:?}"
    );

    let address = line
        .strip_prefix("herdr_mcp: listening on http://")
        .unwrap_or_else(|| panic!("HTTP readiness log prefix; got {line:?}"))
        .trim_end()
        .strip_suffix("/mcp")
        .expect("HTTP readiness endpoint")
        .parse::<SocketAddr>()
        .expect("HTTP readiness socket address");
    assert!(
        address.ip().is_unspecified(),
        "expected wildcard bind: {address}"
    );
    assert_ne!(address.port(), 0, "server did not report an assigned port");

    RunningServer {
        child,
        address,
        _stderr: stderr,
    }
}

async fn stop_server(mut server: RunningServer) -> Result<(), String> {
    let kill_error = server.child.start_kill().err();
    match timeout(PROCESS_TIMEOUT, server.child.wait()).await {
        Err(_) => Err("timed out waiting for production HTTP server to stop".into()),
        Ok(Err(error)) => Err(format!(
            "failed waiting for production HTTP server: {error}"
        )),
        Ok(Ok(_status)) => match kill_error {
            Some(error) => Err(format!("failed to kill production HTTP server: {error}")),
            None => Ok(()),
        },
    }
}

fn docker_command() -> Command {
    let mut command = Command::new("docker");
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn run_command(
    mut command: Command,
    description: &str,
    limit: Duration,
) -> Result<Output, String> {
    let child = command
        .spawn()
        .map_err(|error| format!("{description}: could not start Docker CLI: {error}"))?;
    match timeout(limit, child.wait_with_output()).await {
        Err(_) => Err(format!("{description} timed out after {limit:?}")),
        Ok(Err(error)) => Err(format!(
            "{description}: failed waiting for Docker CLI: {error}"
        )),
        Ok(Ok(output)) => Ok(output),
    }
}

async fn run_docker_client(container_name: &str, port: u16) -> Result<Output, String> {
    let mut command = docker_command();
    let port = port.to_string();
    command.args([
        "run",
        "--rm",
        "--name",
        container_name,
        "--add-host",
        "host.docker.internal:host-gateway",
        "--entrypoint",
        "/bin/sh",
        CURL_IMAGE,
        "-eu",
        "-c",
        DOCKER_SCRIPT,
        "docker-http-e2e",
        &port,
    ]);
    run_command(command, "Docker MCP client", DOCKER_TIMEOUT).await
}

async fn cleanup_docker_container(container_name: &str) -> Vec<String> {
    let mut errors = Vec::new();
    for (operation, args) in [
        ("stop", vec!["stop", "--time", "2", container_name]),
        ("remove", vec!["rm", "--force", container_name]),
    ] {
        let mut command = docker_command();
        command.args(args);
        match run_command(
            command,
            &format!("Docker container {operation}"),
            PROCESS_TIMEOUT,
        )
        .await
        {
            Err(error) => errors.push(error),
            Ok(output) if output.status.success() => {}
            Ok(output) => {
                let diagnostic = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                let lower = diagnostic.to_ascii_lowercase();
                let already_gone = lower.contains("no such container")
                    || (operation == "stop" && lower.contains("is not running"));
                if !already_gone {
                    errors.push(format!(
                        "Docker container {operation} failed ({}): {diagnostic}",
                        output.status
                    ));
                }
            }
        }
    }
    errors
}

fn container_name() -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("herdr-docker-e2e-{}-{timestamp}", std::process::id())
}

struct HttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

fn parse_curl_response(output: &str, label: &str) -> HttpResponse {
    let start = format!("<<<{label}>>>\n");
    let end = format!("\n<<<END:{label}>>>");
    let raw = output
        .split_once(&start)
        .and_then(|(_, rest)| rest.split_once(&end).map(|(response, _)| response))
        .unwrap_or_else(|| panic!("missing {label} response in Docker output:\n{output}"));
    let (header_block, body) = raw
        .split_once("\r\n\r\n")
        .or_else(|| raw.split_once("\n\n"))
        .unwrap_or_else(|| panic!("missing HTTP header/body separator for {label}: {raw:?}"));
    let mut lines = header_block.lines();
    let status_line = lines.next().expect("HTTP status line");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .expect("HTTP numeric status")
        .parse::<u16>()
        .expect("parse HTTP status");
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    HttpResponse {
        status,
        headers,
        body: body.to_owned(),
    }
}

fn response_json(response: &HttpResponse) -> Value {
    let body = response.body.trim();
    let json = body
        .lines()
        .find_map(|line| {
            let data = line.trim_start().strip_prefix("data:")?.trim();
            (!data.is_empty()).then_some(data)
        })
        .unwrap_or(body);
    serde_json::from_str(json)
        .unwrap_or_else(|error| panic!("invalid MCP HTTP JSON response: {error}; body: {body}"))
}

fn response_text(response: &Value) -> String {
    response["result"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

// Requirement: (HERDR-003) | specs/herdr/spec.md#requirement-herdr-003-stdio-and-numeric-http
// Explicit numeric non-loopback HTTP remains read-only by default and is reachable by the trusted Docker hostname.
// Scenario: (HERDR-003-f) | specs/herdr/spec.md#scenario-docker-clients-use-host-http-directly-without-a-relay
// A containerized MCP client reaches the host HTTP endpoint directly using host.docker.internal without an intermediary relay.
// Proves: the production server's explicit wildcard bind accepts direct Streamable HTTP requests from a pinned curl container using the exact case-insensitive host.docker.internal authority while the native workspace-list command remains read-only.
// Flow: create a disposable fake Herdr executable and isolated home, start the production binary without --write, parse its assigned wildcard port, run a named curl container with the host-gateway mapping and use host.docker.internal directly in the MCP URL, initialize, list tools and call workspace list, parse and assert the HTTP/session/MCP responses and exact native argv, stop/remove the container by name, kill and wait for the server, and discard the fixture.
#[tokio::test]
#[ignore = "requires Docker daemon and curl image"]
async fn docker_client_reaches_wildcard_host_http_without_relay() {
    let fixture = Fixture::new();
    let server = start_server(&fixture).await;
    let name = container_name();
    let docker_result = run_docker_client(&name, server.address.port()).await;
    let cleanup_errors = cleanup_docker_container(&name).await;
    let server_stop = stop_server(server).await;

    let output = docker_result.unwrap_or_else(|error| {
        panic!(
            "Docker client run failed: {error}; cleanup: {cleanup_errors:?}; server shutdown: {server_stop:?}"
        )
    });
    assert!(
        server_stop.is_ok(),
        "production server shutdown failed: {server_stop:?}"
    );
    assert!(
        cleanup_errors.is_empty(),
        "Docker container cleanup failed: {cleanup_errors:?}"
    );
    assert!(
        output.status.success(),
        "Docker client exited with {}\nstdout:\n{}\nstderr:\n{}\ncleanup: {cleanup_errors:?}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let initialized = parse_curl_response(&stdout, "initialize");
    assert_eq!(initialized.status, 200);
    let session_id = initialized
        .headers
        .get("mcp-session-id")
        .expect("initialize response session header");
    assert!(
        !session_id.is_empty(),
        "initialize returned an empty session ID"
    );
    let initialized_json = response_json(&initialized);
    assert!(
        initialized_json.get("error").is_none(),
        "{initialized_json}"
    );
    assert_eq!(
        initialized_json["result"]["protocolVersion"],
        HTTP_PROTOCOL_VERSION
    );
    assert_eq!(
        initialized_json["result"]["serverInfo"]["name"],
        "herdr-mcp"
    );
    assert_eq!(
        initialized_json["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );

    let notification = parse_curl_response(&stdout, "initialized");
    assert_eq!(notification.status, 202);

    let listing = parse_curl_response(&stdout, "tools-list");
    assert_eq!(listing.status, 200);
    let listing_json = response_json(&listing);
    assert!(listing_json.get("error").is_none(), "{listing_json}");
    let tools = listing_json["result"]["tools"]
        .as_array()
        .expect("tools list result");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "herdr_command");

    let called = parse_curl_response(&stdout, "tools-call");
    assert_eq!(called.status, 200);
    let called_json = response_json(&called);
    assert!(called_json.get("error").is_none(), "{called_json}");
    assert_ne!(
        called_json.pointer("/result/isError"),
        Some(&Value::Bool(true))
    );
    let text = response_text(&called_json);
    assert!(text.contains("exit_code: 0"), "{text}");
    assert!(text.contains(NATIVE_WORKSPACE_RESULT), "{text}");

    assert_eq!(
        fs::read_to_string(&fixture.log).expect("fake Herdr argv log"),
        "---CALL---\nworkspace\nlist\n"
    );
}
