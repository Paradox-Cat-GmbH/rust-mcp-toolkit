#![cfg(unix)]
#![forbid(unsafe_code)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

use rmcp as mcp_sdk;
#[path = "../../cmd-mcp/tests/support/mcp_sdk.rs"]
mod mcp_client;
use serde::Serialize;
use serde_json::{Value, json};
#[path = "../../cmd-mcp/tests/support/linked_worktree.rs"]
mod linked_worktree;
use linked_worktree::LinkedWorktree;
use rmcp::{
    model::CallToolRequestParams,
    service::{RoleClient, RunningService, ServiceError},
};
use std::{
    fs,
    net::{SocketAddr, TcpListener},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    process::{Child, ChildStderr, Command},
};

const HTTP_PROTOCOL_VERSION: &str = "2025-11-25";
const MCP_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const REJECTED_LAUNCHER: &str = "reserved-launcher";
const VALID_LAUNCHERS: &[&str] = &["opencode", "opencode-Az09_-x", "opencode-_", "opencode--"];

type StdioClient = RunningService<RoleClient, ()>;

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    bin: PathBuf,
    home: PathBuf,
    log: PathBuf,
    repo_root: PathBuf,
    linked_checkout: PathBuf,
    native_cwd_log: PathBuf,
    query_mode: String,
    opencode_bin: PathBuf,
    opencode_log: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        Self::new_with_query_mode("valid")
    }

    fn new_with_query_mode(query_mode: &str) -> Self {
        let approved_temp = Path::new("/tmp/opencode");
        fs::create_dir_all(approved_temp).unwrap();
        let temp = tempfile::tempdir_in(approved_temp).unwrap();
        let root = temp.path().to_owned();
        let bin = root.join("bin");
        let home = root.join("home");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&home).unwrap();
        let repo_root = root.join("main-repo");
        let linked_checkout = root
            .join(".worktrees")
            .join("main-repo")
            .join("linked-checkout");
        let worktree = LinkedWorktree::create_at(&repo_root, &linked_checkout);
        let repo_root = worktree.main_checkout().to_path_buf();
        let linked_checkout = worktree.linked_checkout().to_path_buf();
        let log = root.join("herdr.log");
        let native_cwd_log = root.join("native-cwd.log");
        let fake = bin.join("herdr");
        fs::write(
            &fake,
            r##"#!/bin/sh
printf '%s\n' "$(pwd -P)" >> "$HERDR_TEST_CWD_LOG"
printf '%s\n' '---CALL---' >> "$HERDR_TEST_LOG"
printf '%s\n' "$@" >> "$HERDR_TEST_LOG"
if [ "$1" = "--session" ]; then shift 2; fi
if [ "$1" = "worktree" ] && [ "$2" = "list" ]; then
  if [ "$HERDR_TEST_QUERY_MODE" = "bad-info" ]; then
    printf '{"result":{"source":{"repo_root":"%s/../outside","repo_name":"main-repo"}}}\n' "$HERDR_TEST_REPO_ROOT"
    exit 0
  fi
  if [ "$HERDR_TEST_QUERY_MODE" = "missing-root" ]; then
    printf '{"result":{"source":{"repo_name":"main-repo"}}}\n'
    exit 0
  fi
  if [ "$HERDR_TEST_QUERY_MODE" = "missing-name" ]; then
    printf '{"result":{"source":{"repo_root":"%s"}}}\n' "$HERDR_TEST_REPO_ROOT"
    exit 0
  fi
  if [ "$HERDR_TEST_QUERY_MODE" = "invalid-name" ]; then
    printf '{"result":{"source":{"repo_root":"%s","repo_name":"../outside"}}}\n' "$HERDR_TEST_REPO_ROOT"
    exit 0
  fi
  printf '{"result":{"source":{"repo_root":"%s","repo_name":"main-repo"}}}\n' "$HERDR_TEST_REPO_ROOT"
  if [ "$HERDR_TEST_QUERY_MODE" = "nonzero" ]; then exit 9; fi
  exit 0
fi
if [ "$1" = "worktree" ] && [ "$2" = "create" ]; then
  shift 2
  create_path=
  while [ "$#" -gt 0 ]; do
    if [ "$1" = "--path" ]; then shift; create_path=$1; fi
    shift
  done
  printf 'native_workspace_id: child-workspace\nnative_path: %s\n' "$create_path"
fi
printf 'stdout: λ ; $() literal\n'
printf 'stderr: fixture diagnostic λ\n' >&2
if [ "$1" = "worktree" ] && [ "$2" = "remove" ]; then exit 7; fi
exit 0
"##,
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let opencode_bin = root.join("opencode-bin");
        fs::create_dir_all(&opencode_bin).unwrap();
        for launcher in VALID_LAUNCHERS.iter().copied().chain([REJECTED_LAUNCHER]) {
            let fake_opencode = opencode_bin.join(launcher);
            fs::write(
                &fake_opencode,
                r##"#!/bin/sh
printf '%s\n' '---LAUNCH---' "${0##*/}" "$@" >> "$HERDR_TEST_OPENCODE_LOG"
if [ "$1" = "mini" ]; then exit 23; fi
"##,
            )
            .unwrap();
            fs::set_permissions(&fake_opencode, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let opencode_log = root.join("opencode-argv.log");
        Self {
            _temp: temp,
            root,
            bin,
            home,
            log,
            repo_root,
            linked_checkout,
            native_cwd_log,
            query_mode: query_mode.to_owned(),
            opencode_bin,
            opencode_log,
        }
    }

    fn server_command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_herdr-mcp"));
        command
            .env_clear()
            .current_dir(&self.linked_checkout)
            .env("PATH", &self.bin)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.home)
            .env("XDG_DATA_HOME", &self.home)
            .env("XDG_CACHE_HOME", &self.home)
            .env("XDG_STATE_HOME", &self.home)
            .env("TMPDIR", &self.root)
            .env("HERDR_TEST_LOG", &self.log)
            .env("HERDR_TEST_CWD_LOG", &self.native_cwd_log)
            .env("HERDR_TEST_REPO_ROOT", &self.repo_root)
            .env("HERDR_TEST_QUERY_MODE", &self.query_mode)
            .env("NO_COLOR", "1")
            .args(args)
            .kill_on_drop(true);
        command
    }

    fn invocations(&self) -> Vec<Vec<String>> {
        let Ok(log) = fs::read_to_string(&self.log) else {
            return Vec::new();
        };
        let mut calls = Vec::new();
        let mut current = Vec::new();
        for line in log.lines() {
            if line == "---CALL---" {
                if !current.is_empty() {
                    calls.push(std::mem::take(&mut current));
                }
            } else {
                current.push(line.to_owned());
            }
        }
        if !current.is_empty() {
            calls.push(current);
        }
        calls
    }

    fn native_working_directories(&self) -> Vec<String> {
        fs::read_to_string(&self.native_cwd_log)
            .map(|log| log.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum WorktreeTreeEntry {
    Directory,
    File(Vec<u8>),
    Symlink(PathBuf),
}

fn snapshot_worktree_tree(root: &Path) -> Vec<(PathBuf, WorktreeTreeEntry)> {
    fn visit(
        directory: &Path,
        relative_directory: &Path,
        entries: &mut Vec<(PathBuf, WorktreeTreeEntry)>,
    ) {
        let mut children = fs::read_dir(directory)
            .unwrap_or_else(|error| panic!("read {}: {error}", directory.display()))
            .collect::<Result<Vec<_>, _>>()
            .unwrap_or_else(|error| panic!("read an entry under {}: {error}", directory.display()));
        children.sort_by_key(|entry| entry.file_name());

        for entry in children {
            let path = entry.path();
            let relative_path = relative_directory.join(entry.file_name());
            let file_type = entry
                .file_type()
                .unwrap_or_else(|error| panic!("inspect {}: {error}", path.display()));
            if file_type.is_dir() {
                entries.push((relative_path.clone(), WorktreeTreeEntry::Directory));
                visit(&path, &relative_path, entries);
            } else if file_type.is_file() {
                let contents = fs::read(&path)
                    .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
                entries.push((relative_path, WorktreeTreeEntry::File(contents)));
            } else if file_type.is_symlink() {
                let target = fs::read_link(&path)
                    .unwrap_or_else(|error| panic!("read link {}: {error}", path.display()));
                entries.push((relative_path, WorktreeTreeEntry::Symlink(target)));
            } else {
                panic!("unexpected special entry in .worktrees: {}", path.display());
            }
        }
    }

    let mut entries = Vec::new();
    visit(root, Path::new(""), &mut entries);
    entries.sort_by(|(left, _), (right, _)| left.cmp(right));
    entries
}

async fn start_stdio(mut command: Command) -> StdioClient {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    tokio::time::timeout(MCP_REQUEST_TIMEOUT, mcp_client::stdio(command, ()))
        .await
        .expect("MCP initialization timeout")
        .expect("start SDK client for production Herdr server")
}

fn response_value<T: Serialize>(result: Result<T, ServiceError>) -> Value {
    match result {
        Ok(result) => json!({"result": serde_json::to_value(result).unwrap()}),
        Err(ServiceError::McpError(error)) => {
            json!({"error": serde_json::to_value(error).unwrap()})
        }
        Err(error) => panic!("MCP transport failed: {error}"),
    }
}

async fn list_tools(client: &StdioClient) -> Value {
    let result = tokio::time::timeout(
        MCP_REQUEST_TIMEOUT,
        client.peer().list_tools(Default::default()),
    )
    .await
    .expect("MCP request response timeout");
    response_value(result)
}

fn with_metadata_version(mut params: Value, protocol_version: &str) -> Value {
    params.as_object_mut().unwrap().insert(
        "_meta".into(),
        json!({
            "io.modelcontextprotocol/protocolVersion": protocol_version,
            "io.modelcontextprotocol/clientCapabilities": {}
        }),
    );
    params
}

async fn call_request(
    client: &mut StdioClient,
    name: &'static str,
    arguments: Option<Value>,
) -> Value {
    let request = match arguments {
        Some(arguments) => {
            CallToolRequestParams::new(name).with_arguments(arguments.as_object().unwrap().clone())
        }
        None => CallToolRequestParams::new(name),
    };
    let result = tokio::time::timeout(MCP_REQUEST_TIMEOUT, client.peer().call_tool(request))
        .await
        .expect("MCP request response timeout");
    response_value(result)
}

async fn call(client: &mut StdioClient, args: Vec<String>) -> Value {
    call_request(client, "herdr_command", Some(json!({"args":args}))).await
}

async fn start_http_server(
    fixture: &Fixture,
    args: &[&str],
) -> (Child, SocketAddr, String, BufReader<ChildStderr>) {
    let mut command = fixture.server_command(args);
    command.stdout(Stdio::null()).stderr(Stdio::piped());
    let mut server = command.spawn().expect("spawn production HTTP server");
    let mut stderr = BufReader::new(server.stderr.take().expect("HTTP server stderr"));
    let mut line = String::new();
    assert_ne!(
        tokio::time::timeout(Duration::from_secs(5), stderr.read_line(&mut line))
            .await
            .expect("HTTP readiness timeout")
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
    assert_ne!(address.port(), 0, "{address}");
    let client_address = match address {
        SocketAddr::V4(address) if address.ip().is_unspecified() => {
            SocketAddr::new("127.0.0.1".parse().unwrap(), address.port())
        }
        SocketAddr::V6(address) if address.ip().is_unspecified() => {
            SocketAddr::new("::1".parse().unwrap(), address.port())
        }
        address => address,
    };
    (
        server,
        address,
        format!("http://{client_address}/mcp"),
        stderr,
    )
}

fn http_mcp_message(method: &str, id: Option<u64>, params: Value) -> Value {
    let mut message = json!({"jsonrpc":"2.0","method":method,"params":with_metadata_version(params, HTTP_PROTOCOL_VERSION)});
    if let Some(id) = id {
        message["id"] = json!(id);
    }
    message
}

async fn http_mcp_post(
    client: &reqwest::Client,
    endpoint: &str,
    session_id: Option<&str>,
    message: Value,
) -> reqwest::Response {
    http_mcp_post_with_headers(client, endpoint, session_id, message, None, None).await
}

async fn http_mcp_post_with_headers(
    client: &reqwest::Client,
    endpoint: &str,
    session_id: Option<&str>,
    message: Value,
    host: Option<&str>,
    origin: Option<&str>,
) -> reqwest::Response {
    let mut request = client.post(endpoint).header(
        reqwest::header::ACCEPT,
        "application/json, text/event-stream",
    );
    if let Some(session_id) = session_id {
        request = request
            .header("Mcp-Session-Id", session_id)
            .header("MCP-Protocol-Version", HTTP_PROTOCOL_VERSION);
    }
    let mut request = request
        .json(&message)
        .build()
        .expect("build Streamable HTTP MCP request");
    if let Some(host) = host {
        request.headers_mut().insert(
            reqwest::header::HOST,
            reqwest::header::HeaderValue::from_str(host).expect("valid Host header value"),
        );
    }
    if let Some(origin) = origin {
        request.headers_mut().insert(
            reqwest::header::ORIGIN,
            reqwest::header::HeaderValue::from_str(origin).expect("valid Origin header value"),
        );
    }
    client
        .execute(request)
        .await
        .expect("POST Streamable HTTP MCP request")
}

async fn http_mcp_response(response: reqwest::Response) -> Value {
    let body = response
        .text()
        .await
        .expect("read Streamable HTTP response");
    let json = body
        .lines()
        .find_map(|line| {
            line.strip_prefix("data:")
                .map(str::trim)
                .filter(|data| !data.is_empty())
        })
        .unwrap_or(&body);
    serde_json::from_str(json)
        .unwrap_or_else(|error| panic!("invalid MCP HTTP JSON response: {error}; body: {body}"))
}

async fn initialize_http_mcp(client: &reqwest::Client, endpoint: &str) -> String {
    initialize_http_mcp_with_headers(client, endpoint, None, None).await
}

async fn initialize_http_mcp_with_headers(
    client: &reqwest::Client,
    endpoint: &str,
    host: Option<&str>,
    origin: Option<&str>,
) -> String {
    let initialized = http_mcp_post_with_headers(
        client,
        endpoint,
        None,
        http_mcp_message(
            "initialize",
            Some(1),
            json!({
                "protocolVersion":HTTP_PROTOCOL_VERSION,
                "capabilities":{},
                "clientInfo":{"name":"herdr-http-e2e","version":"1"}
            }),
        ),
        host,
        origin,
    )
    .await;
    assert_eq!(initialized.status(), reqwest::StatusCode::OK);
    let session_id = initialized
        .headers()
        .get("Mcp-Session-Id")
        .expect("MCP session ID")
        .to_str()
        .expect("session ID header value")
        .to_owned();
    let initialized = http_mcp_response(initialized).await;
    assert!(initialized.get("error").is_none(), "{initialized}");
    assert_eq!(
        initialized["result"]["protocolVersion"],
        HTTP_PROTOCOL_VERSION
    );
    session_id
}

async fn raw_http_post(
    address: SocketAddr,
    session_id: Option<&str>,
    hosts: &[&str],
    message: Value,
) -> (reqwest::StatusCode, String) {
    let body = message.to_string();
    let mut request = String::from("POST /mcp HTTP/1.1\r\n");
    for host in hosts {
        request.push_str(&format!("Host: {host}\r\n"));
    }
    request.push_str("Accept: application/json, text/event-stream\r\n");
    request.push_str("Content-Type: application/json\r\n");
    if let Some(session_id) = session_id {
        request.push_str(&format!(
            "Mcp-Session-Id: {session_id}\r\nMCP-Protocol-Version: {HTTP_PROTOCOL_VERSION}\r\n"
        ));
    }
    request.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    let mut stream = TcpStream::connect(address)
        .await
        .unwrap_or_else(|error| panic!("connect to production Herdr HTTP server: {error}"));
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write raw HTTP request");
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("read raw HTTP response timeout")
        .expect("read raw HTTP response");
    let response = String::from_utf8_lossy(&response).into_owned();
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse::<u16>().ok())
        .and_then(|status| reqwest::StatusCode::from_u16(status).ok())
        .unwrap_or_else(|| panic!("invalid raw HTTP response: {response:?}"));
    (status, response)
}

fn raw_http_header<'a>(response: &'a str, name: &str) -> Option<&'a str> {
    let (headers, _) = response.split_once("\r\n\r\n")?;
    headers.lines().skip(1).find_map(|line| {
        let (header, value) = line.split_once(':')?;
        header.eq_ignore_ascii_case(name).then_some(value.trim())
    })
}

async fn http_smoke(
    fixture: &Fixture,
    args: &[&str],
    assert_read_only_mutation_gate: bool,
) -> SocketAddr {
    let (mut server, address, endpoint, _diagnostics) = start_http_server(fixture, args).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("build loopback HTTP client");
    let session_id = initialize_http_mcp(&client, &endpoint).await;
    let notification = http_mcp_post(
        &client,
        &endpoint,
        Some(&session_id),
        http_mcp_message("notifications/initialized", None, json!({})),
    )
    .await;
    assert_eq!(notification.status(), reqwest::StatusCode::ACCEPTED);
    let listing = http_mcp_post(
        &client,
        &endpoint,
        Some(&session_id),
        http_mcp_message("tools/list", Some(2), json!({})),
    )
    .await;
    assert_eq!(listing.status(), reqwest::StatusCode::OK);
    let listing = http_mcp_response(listing).await;
    assert_eq!(listing["result"]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(listing["result"]["tools"][0]["name"], "herdr_command");

    let called = http_mcp_post(
        &client,
        &endpoint,
        Some(&session_id),
        http_mcp_message(
            "tools/call",
            Some(3),
            json!({"name":"herdr_command","arguments":{"args":["workspace","list"]}}),
        ),
    )
    .await;
    assert_eq!(called.status(), reqwest::StatusCode::OK);
    let called = http_mcp_response(called).await;
    assert!(!is_tool_error(&called), "{}", response_text(&called));
    let text = response_text(&called);
    assert!(text.contains("exit_code: 0"));
    assert!(text.contains("stdout: λ ; $() literal"));
    assert!(text.contains("stderr: fixture diagnostic λ"));

    if assert_read_only_mutation_gate {
        let rejected = http_mcp_post(
            &client,
            &endpoint,
            Some(&session_id),
            http_mcp_message(
                "tools/call",
                Some(4),
                json!({
                    "name":"herdr_command",
                    "arguments":{"args":[
                        "worktree", "create", "--workspace", "workspace-one", "--branch", "feature/no-write"
                    ]}
                }),
            ),
        )
        .await;
        assert_eq!(rejected.status(), reqwest::StatusCode::OK);
        let rejected = http_mcp_response(rejected).await;
        assert!(is_tool_error(&rejected), "{}", response_text(&rejected));
        assert!(response_text(&rejected).contains("--write"));
    }

    server.start_kill().expect("stop HTTP server");
    server.wait().await.expect("wait for HTTP server");
    address
}

async fn codemode_http_smoke(fixture: &Fixture) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let bind = address.to_string();
    let (mut server, _, endpoint, _diagnostics) =
        start_http_server(fixture, &["--bind", &bind, "--tool-mode", "codemode"]).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let session = initialize_http_mcp(&client, &endpoint).await;
    let notification = http_mcp_post(
        &client,
        &endpoint,
        Some(&session),
        http_mcp_message("notifications/initialized", None, json!({})),
    )
    .await;
    assert_eq!(notification.status(), reqwest::StatusCode::ACCEPTED);
    let listing = http_mcp_response(
        http_mcp_post(
            &client,
            &endpoint,
            Some(&session),
            http_mcp_message("tools/list", Some(2), json!({})),
        )
        .await,
    )
    .await;
    let names: Vec<_> = listing["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "herdr_workspace_list",
            "herdr_worktree_list",
            "herdr_pane_list",
        ]
    );
    let success = http_mcp_response(
        http_mcp_post(
            &client,
            &endpoint,
            Some(&session),
            http_mcp_message(
                "tools/call",
                Some(3),
                json!({"name":"herdr_workspace_list", "arguments":{}}),
            ),
        )
        .await,
    )
    .await;
    assert!(!is_tool_error(&success));
    let result: cmd_mcp::CmdResult = serde_json::from_str(&response_text(&success)).unwrap();
    assert_eq!(result.exit_code, Some(0));
    assert!(result.output.concat().contains("literal"));
    let before = fixture.invocations();
    for (id, payload) in [
        (
            4,
            json!({"name":"herdr_pane_close", "arguments":{"pane":"pane-id"}}),
        ),
        (
            5,
            json!({"name":"herdr_command", "arguments":{"args":["workspace", "list"]}}),
        ),
    ] {
        let rejected = http_mcp_response(
            http_mcp_post(
                &client,
                &endpoint,
                Some(&session),
                http_mcp_message("tools/call", Some(id), payload),
            )
            .await,
        )
        .await;
        assert_eq!(rejected["error"]["code"], -32601, "{rejected}");
    }
    assert_eq!(fixture.invocations(), before);
    server.start_kill().unwrap();
    server.wait().await.unwrap();
    codemode_http_write_smoke(fixture).await;
}

async fn codemode_http_write_smoke(fixture: &Fixture) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let bind = address.to_string();
    let (mut server, _, endpoint, _diagnostics) = start_http_server(
        fixture,
        &["--bind", &bind, "--write", "--tool-mode", "codemode"],
    )
    .await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let session = initialize_http_mcp(&client, &endpoint).await;
    let notification = http_mcp_post(
        &client,
        &endpoint,
        Some(&session),
        http_mcp_message("notifications/initialized", None, json!({})),
    )
    .await;
    assert_eq!(notification.status(), reqwest::StatusCode::ACCEPTED);
    let listing = http_mcp_response(
        http_mcp_post(
            &client,
            &endpoint,
            Some(&session),
            http_mcp_message("tools/list", Some(2), json!({})),
        )
        .await,
    )
    .await;
    assert_eq!(listing["result"]["tools"].as_array().unwrap().len(), 9);
    let before = fixture.invocations().len();
    let closed = http_mcp_response(
        http_mcp_post(
            &client,
            &endpoint,
            Some(&session),
            http_mcp_message(
                "tools/call",
                Some(3),
                json!({"name":"herdr_pane_close", "arguments":{"pane":"pane-http"}}),
            ),
        )
        .await,
    )
    .await;
    assert!(!is_tool_error(&closed), "{closed}");
    let result: cmd_mcp::CmdResult = serde_json::from_str(&response_text(&closed)).unwrap();
    assert_eq!(result.exit_code, Some(0));
    let invocations = fixture.invocations();
    assert_eq!(
        invocations[before],
        owned_args(&["pane", "close", "pane-http"])
    );
    server.start_kill().unwrap();
    server.wait().await.unwrap();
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

fn is_tool_error(response: &Value) -> bool {
    response.pointer("/result/isError") == Some(&Value::Bool(true))
}

fn owned_args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: Herdr direct mode retains herdr_command while codemode exposes typed per-operation tools (with --write gating) and JSON CmdResult responses.
// Flow: launch each mode with a fixture, inspect tools and compare direct and codemode calls, then repeat discovery and the read-only gate over codemode HTTP.
#[tokio::test]
async fn tool_mode_startup_and_result_presentation() {
    let fixture = Fixture::new();
    let help = fixture.server_command(&["--help"]).output().await.unwrap();
    let help = String::from_utf8(help.stdout).unwrap();
    for text in ["--tool-mode", "direct", "codemode"] {
        assert!(help.contains(text), "{help}");
    }
    let invalid = fixture
        .server_command(&["--tool-mode", "invalid"])
        .output()
        .await
        .unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("invalid"));
    let mut baseline = None;
    let mut direct_error = None;
    for (mode, flags) in [
        ("default", vec![]),
        ("direct", vec!["--tool-mode", "direct"]),
        ("codemode", vec!["--tool-mode", "codemode"]),
    ] {
        let mut client = start_stdio(fixture.server_command(&flags)).await;
        let tools = list_tools(&client).await["result"]["tools"].clone();
        if mode == "codemode" {
            let names: Vec<_> = tools
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap())
                .collect();
            assert_eq!(
                names,
                [
                    "herdr_workspace_list",
                    "herdr_worktree_list",
                    "herdr_pane_list",
                ]
            );
            let success = call_request(&mut client, "herdr_workspace_list", Some(json!({}))).await;
            assert!(!is_tool_error(&success));
            let success: cmd_mcp::CmdResult =
                serde_json::from_str(&response_text(&success)).unwrap();
            assert_eq!(success.exit_code, Some(0));
            assert!(success.output.concat().contains("literal"));
            assert!(success.stderr.concat().contains("fixture diagnostic"));

            let unknown_cmd = call(&mut client, owned_args(&["workspace", "list"])).await;
            assert_eq!(unknown_cmd["error"]["code"], -32601, "{unknown_cmd}");
            let unknown_write = call_request(
                &mut client,
                "herdr_pane_close",
                Some(json!({"pane": "pane-id"})),
            )
            .await;
            assert_eq!(unknown_write["error"]["code"], -32601, "{unknown_write}");
        } else {
            assert_eq!(tools.as_array().unwrap().len(), 1);
            assert_eq!(tools[0]["name"], "herdr_command");
            if let Some(expected) = &baseline {
                assert_eq!(&tools, expected);
            } else {
                baseline = Some(tools);
            }
            let unknown_typed =
                call_request(&mut client, "herdr_workspace_list", Some(json!({}))).await;
            assert_eq!(unknown_typed["error"]["code"], -32601, "{unknown_typed}");
            let success = call(&mut client, owned_args(&["workspace", "list"])).await;
            let error = call(&mut client, owned_args(&["pane", "close", "pane-id"])).await;
            let help = call(&mut client, owned_args(&["--help"])).await;
            assert!(!is_tool_error(&success));
            assert!(is_tool_error(&error));
            let success = response_text(&success);
            let error = response_text(&error);
            let help = response_text(&help);
            assert_eq!(
                success,
                "exit_code: 0\n\nstdout:\nstdout: λ ; $() literal\n\n\nstderr:\nstderr: fixture diagnostic λ\n"
            );
            assert!(error.contains("--write"));
            assert!(help.contains("workspace"));
            if let Some(expected) = &direct_error {
                assert_eq!(&error, expected);
            } else {
                direct_error = Some(error);
            }
        }
        client.close().await.unwrap();
    }
    assert_write_codemode_tools(&fixture).await;
    let failure = Fixture::new_with_query_mode("nonzero");
    let mut client =
        start_stdio(failure.server_command(&["--write", "--tool-mode", "codemode"])).await;
    let response = call_request(
        &mut client,
        "herdr_worktree_create",
        Some(json!({"workspace": "parent", "branch": "feature"})),
    )
    .await;
    assert!(is_tool_error(&response));
    let result: cmd_mcp::CmdResult = serde_json::from_str(&response_text(&response)).unwrap();
    assert_eq!(result.exit_code, Some(9));
    client.close().await.unwrap();
    codemode_http_smoke(&fixture).await;
}

async fn assert_write_codemode_tools(fixture: &Fixture) {
    let mut client =
        start_stdio(fixture.server_command(&["--write", "--tool-mode", "codemode"])).await;
    let tools = list_tools(&client).await["result"]["tools"].clone();
    let names: Vec<_> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "herdr_workspace_list",
            "herdr_worktree_list",
            "herdr_pane_list",
            "herdr_worktree_create",
            "herdr_worktree_open",
            "herdr_worktree_remove",
            "herdr_pane_split",
            "herdr_pane_close",
            "herdr_pane_opencode",
        ]
    );
    let split = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "herdr_pane_split")
        .unwrap();
    assert_eq!(
        split["inputSchema"]["properties"]["direction"]["enum"],
        json!(["right", "down"])
    );
    assert_eq!(
        split["inputSchema"]["properties"]["ratio"]["type"],
        json!("number")
    );
    assert_eq!(
        split["inputSchema"]["properties"]["focus"]["type"],
        json!("boolean")
    );

    let before = fixture.invocations().len();
    let created = call_request(
        &mut client,
        "herdr_worktree_create",
        Some(json!({"workspace": "parent", "branch": "feat/demo", "focus": false})),
    )
    .await;
    assert!(!is_tool_error(&created), "{created}");
    let created_res: cmd_mcp::CmdResult = serde_json::from_str(&response_text(&created)).unwrap();
    assert_eq!(created_res.exit_code, Some(0));

    let split_res = call_request(
        &mut client,
        "herdr_pane_split",
        Some(json!({"pane": "pane-1", "direction": "right", "ratio": 0.4, "focus": true})),
    )
    .await;
    assert!(!is_tool_error(&split_res), "{split_res}");

    let launched = call_request(
        &mut client,
        "herdr_pane_opencode",
        Some(json!({"pane": "pane-1", "prompt": "check status", "agent": "-custom"})),
    )
    .await;
    assert!(!is_tool_error(&launched), "{launched}");
    let launched_res: cmd_mcp::CmdResult = serde_json::from_str(&response_text(&launched)).unwrap();
    assert_eq!(launched_res.exit_code, Some(0));

    let invocations = fixture.invocations();
    assert_eq!(invocations.len(), before + 4);
    assert_eq!(
        invocations[before],
        owned_args(&["worktree", "list", "--workspace", "parent"])
    );
    assert_eq!(
        invocations[before + 1][..2],
        owned_args(&["worktree", "create"])
    );
    assert!(
        invocations[before + 1]
            .iter()
            .any(|arg| arg.contains(".worktrees") && arg.ends_with("feat-demo")),
        "{:?}",
        invocations[before + 1]
    );
    assert!(
        invocations[before + 1]
            .iter()
            .any(|arg| arg == "--no-focus"),
        "{:?}",
        invocations[before + 1]
    );
    assert_eq!(
        invocations[before + 2],
        owned_args(&[
            "pane",
            "split",
            "--pane",
            "pane-1",
            "--direction",
            "right",
            "--ratio",
            "0.4",
            "--focus",
        ])
    );

    assert_write_codemode_rejections(&mut client, fixture, invocations.len()).await;
    client.close().await.unwrap();
}

async fn assert_write_codemode_rejections(
    client: &mut StdioClient,
    fixture: &Fixture,
    expected_invocations: usize,
) {
    let help_as_pane =
        call_request(client, "herdr_pane_close", Some(json!({"pane": "--help"}))).await;
    assert!(is_tool_error(&help_as_pane), "{help_as_pane}");
    let help_err: cmd_mcp::CmdResult = serde_json::from_str(&response_text(&help_as_pane)).unwrap();
    assert!(help_err.error.is_some());

    let bad_ratio = call_request(
        client,
        "herdr_pane_split",
        Some(json!({"pane": "pane-1", "direction": "right", "ratio": 2.0})),
    )
    .await;
    assert!(is_tool_error(&bad_ratio), "{bad_ratio}");

    let unknown_param = call_request(
        client,
        "herdr_worktree_list",
        Some(json!({"workspace": "parent", "focus": true})),
    )
    .await;
    assert_eq!(unknown_param["error"]["code"], -32602, "{unknown_param}");
    assert_eq!(fixture.invocations().len(), expected_invocations);
}

// Evaluates a typed pane command through POSIX sh, with fake launchers first on PATH.
fn evaluate_pane_command(fixture: &Fixture, command: &str) -> Vec<(String, Vec<String>)> {
    let _ = fs::remove_file(&fixture.opencode_log);
    let path = format!("{}:/usr/bin:/bin", fixture.opencode_bin.display());
    let status = std::process::Command::new("/bin/sh")
        .env_clear()
        .current_dir(&fixture.root)
        .env("PATH", path)
        .env("HERDR_TEST_OPENCODE_LOG", &fixture.opencode_log)
        .args(["-c", command])
        .status()
        .expect("evaluate pane command with POSIX sh");
    assert!(
        status.success(),
        "pane command did not continue after mini failed: {status}"
    );
    let log = fs::read_to_string(&fixture.opencode_log).expect("fake OpenCode argv log");
    let mut calls = Vec::new();
    let mut current = Vec::new();
    for line in log.lines() {
        if line == "---LAUNCH---" {
            if !current.is_empty() {
                let launcher = current.remove(0);
                calls.push((launcher, std::mem::take(&mut current)));
            }
        } else {
            current.push(line.to_owned());
        }
    }
    if !current.is_empty() {
        let launcher = current.remove(0);
        calls.push((launcher, current));
    }
    calls
}

async fn assert_default_create_preflight_blocks(query_mode: &str) {
    let fixture = Fixture::new_with_query_mode(query_mode);
    let mut client = start_stdio(fixture.server_command(&[
        "--write",
        "--session",
        "smoke",
        "--timeout-seconds",
        "5",
    ]))
    .await;
    let response = call(
        &mut client,
        vec![
            "worktree".into(),
            "create".into(),
            "--workspace".into(),
            "selected-linked-workspace".into(),
            "--branch".into(),
            "feature/task-1".into(),
        ],
    )
    .await;
    assert!(is_tool_error(&response), "{query_mode}: {response}");
    let expected: Vec<Vec<String>> = vec![vec![
        "--session".into(),
        "smoke".into(),
        "worktree".into(),
        "list".into(),
        "--workspace".into(),
        "selected-linked-workspace".into(),
    ]];
    assert_eq!(
        fixture.invocations(),
        expected,
        "{query_mode} must prevent native worktree create"
    );
    client.close().await.unwrap();
}

// Requirement: (HERDR-001) | specs/herdr/spec.md#requirement-herdr-001-fixed-native-command-boundary
// One args-only MCP tool documents the exact operation surface and forwards only supported native commands.
// Scenario: (HERDR-001-a) | specs/herdr/spec.md#scenario-offline-command-discovery
// Tool/schema descriptions and root/nested help expose the bounded surface offline without starting native Herdr.
// Scenario: (HERDR-001-b) | specs/herdr/spec.md#scenario-native-arguments-remain-literal
// Allowlisted arguments, including Unicode and shell metacharacters, reach only the fixed executable and retain process output.
// Requirement: (HERDR-002) | specs/herdr/spec.md#requirement-herdr-002-explicit-context-and-mutation-gate
// Explicit worktree context remains authoritative when the server starts inside a linked checkout.
// Scenario: (HERDR-002-b) | specs/herdr/spec.md#scenario-write-enabled-actions-use-only-the-allowlist
// A linked-checkout server forwards explicit workspace/host cwd and derives default paths from native main-repository metadata.
// Requirement: (HERDR-003) | specs/herdr/spec.md#requirement-herdr-003-stdio-and-numeric-http
// Stdio remains the default MCP boundary.
// Scenario: (HERDR-003-a) | specs/herdr/spec.md#scenario-stdio-is-the-default-transport
// A production server without --bind exposes the single command tool over stdio.
// Scenario: (HERDR-003-c) | specs/herdr/spec.md#scenario-loopback-http-serves-mcp-requests
// A loopback-bound production server serves initialization, tool discovery, and an allowed native command over Streamable HTTP.
// Scenario: (HERDR-003-g) | specs/herdr/spec.md#scenario-startup-session-prefixes-native-calls
// A configured startup session name prefixes each supported native invocation.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// Herdr serves MCP over child stdio by default when started without --bind.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// Starting the production binary without --bind serves MCP requests over stdin/stdout.
// Proves: stdio discovery is static and bounded, malformed MCP arguments retain exact parameter errors and unknown-tool lookup precedes argument validation, literal native arguments and explicit linked-checkout worktree routing are preserved, startup `--session smoke` prefixes each native invocation, no wrapper-side `.worktrees` entries are created or mutated, failed or malformed preflight metadata prevents native create, and the production HTTP smoke remains functional.
// Flow: create a local Git repository with a deterministic commit and registered linked checkout, configure the fake Herdr to return the main repository root while recording its inherited cwd, start the production binary from the linked checkout over stdio with `--session smoke`, inspect help without native invocations, submit absent/extra/non-array/non-string argument cases and an unknown-tool request over MCP while asserting exact errors, snapshot only the `.worktrees` tree before worktree calls, exercise explicit workspace and host-cwd worktree targets including `--path` without `--branch` plus other literal commands, assert exact native argv including the session prefix, linked-checkout process cwd, and an unchanged tree snapshot, then close stdio and run native-query failure/missing-invalid-metadata preflight checks and the HTTP smoke checks.
#[tokio::test]
async fn stdio_discovery_and_allowlisted_commands() {
    let fixture = Fixture::new();
    assert!(fixture.repo_root.join(".git").is_dir());
    let linked_git_file = fs::read_to_string(fixture.linked_checkout.join(".git")).unwrap();
    assert!(
        linked_git_file.starts_with("gitdir: "),
        "expected a registered linked-worktree .git file: {linked_git_file:?}"
    );
    let mut client = start_stdio(fixture.server_command(&[
        "--write",
        "--session",
        "smoke",
        "--timeout-seconds",
        "5",
    ]))
    .await;
    let listing = list_tools(&client).await;
    assert!(listing.get("error").is_none(), "{listing}");
    let tools = listing["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "herdr_command");
    let tool_description = tools[0]["description"].as_str().unwrap();
    assert!(tool_description.contains(
        "Run only `workspace list`; `worktree list/create/open/remove`; `pane list/split/close`; and `pane opencode`."
    ));
    assert!(tool_description.contains("Start with `args=[\"--help\"]`"));
    assert!(tool_description.contains("Mutations require startup `--write`"));
    assert!(tool_description.contains("explicit workspace/cwd/pane IDs"));
    assert!(tool_description.contains("No force removal, `agent start`, or raw pane input."));
    assert!(tool_description.contains("Omit `worktree create --path`"));
    assert!(tool_description.contains("managed sibling `.worktrees` layout"));
    assert!(tool_description.contains("Creation opens the root pane"));
    assert!(tool_description.contains("no extra split is needed"));
    assert!(tool_description.contains("Use returned cwd/IDs"));
    assert!(tool_description.contains(
        "`pane opencode --pane ROOT_PANE_ID [--launcher LAUNCHER] [--agent NAME] --prompt TASK`"
    ));
    assert!(
        tool_description.contains("`LAUNCHER mini [--agent NAME] --prompt TASK ; LAUNCHER -c`")
    );
    assert!(tool_description.contains("LAUNCHER defaults to `opencode`"));
    assert!(tool_description.contains("`opencode-` plus nonempty ASCII `[A-Za-z0-9_-]+`"));
    assert!(tool_description.contains("name rule is not executable trust"));
    assert!(tool_description.contains("trust the target host pane's `PATH` executable"));
    assert!(
        tool_description.split_whitespace().count() <= 130,
        "tool description should remain brief: {} words",
        tool_description.split_whitespace().count()
    );
    for unsupported in [
        "pane run",
        "send-text",
        "send-keys",
        "pane create",
        "pane remove",
        "trust-repository",
        "--env",
        "--current",
    ] {
        assert!(
            !tool_description.contains(unsupported),
            "tool description advertises unsupported command {unsupported}"
        );
    }
    assert_eq!(tools[0]["inputSchema"]["required"], json!(["args"]));
    assert_eq!(
        tools[0]["inputSchema"]["properties"]["args"]["items"]["type"],
        "string"
    );
    assert_eq!(tools[0]["inputSchema"]["additionalProperties"], false);
    let args_description = tools[0]["inputSchema"]["properties"]["args"]["description"]
        .as_str()
        .unwrap();
    assert!(args_description.contains("args=[\"--help\"]"));
    assert!(args_description.contains("static offline help"));
    assert!(args_description.contains(
        "Only `workspace list`, `worktree list/create/open/remove`, `pane list/split/close`, and `pane opencode`"
    ));
    assert!(
        args_description
            .contains("`pane opencode` requires exactly one `--pane ID` and `--prompt TASK`")
    );
    assert!(args_description.contains(
        "optional `--launcher LAUNCHER` accepts exact `opencode` (default) or `opencode-` followed by nonempty ASCII `[A-Za-z0-9_-]+`"
    ));
    assert!(args_description.contains("The name check does not establish executable trust"));
    assert!(args_description.contains("trust the target host pane's `PATH` executable"));
    assert!(
        args_description.contains("optional `--agent NAME` is nonempty ASCII `[A-Za-z0-9_-]+`")
    );
    assert!(args_description.contains("`--agent=-NAME` or `--agent -NAME`"));
    assert!(args_description.contains("the default agent is used when `--agent` is omitted"));
    assert!(
        args_description
            .contains("`LAUNCHER mini [--agent NAME] --prompt POSIX_QUOTED_TASK ; LAUNCHER -c`")
    );
    assert!(args_description.contains("the selected launcher is used for both commands"));
    assert!(args_description.contains("only the first command receives the optional agent"));
    assert!(
        args_description.contains("verified with `/bin/sh`; fish compatibility is not claimed")
    );
    assert!(args_description.contains("about 1 KB on macOS"));
    assert!(args_description.contains("exactly one `--workspace ID` or absolute `--cwd PATH`"));
    assert!(args_description.contains("exactly one absolute `--path PATH` or `--branch NAME`"));
    assert!(args_description.contains("has no force mode"));
    assert!(args_description.contains("finite `--ratio RATIO` strictly between zero and one"));
    assert!(args_description.contains("mutually exclusive `--focus` / `--no-focus`"));
    assert!(args_description.contains("mutations require startup `--write`"));
    assert!(args_description.contains("managed sibling `.worktrees` layout"));
    assert!(
        args_description
            .contains("returned directory/workspace/root-pane IDs rather than calculating a path")
    );

    const SHAPE_ERROR: &str = "Tool arguments must contain only args: string[]";
    const ARRAY_ERROR: &str = "args must be an array of strings";
    const ITEM_ERROR: &str = "each args item must be a string";
    const UNKNOWN_ERROR: &str = "Unknown Herdr tool unknown_tool";
    const TOOL: &str = "herdr_command";
    const UNKNOWN_TOOL: &str = "unknown_tool";
    let extra_arguments = json!({"args":[],"extra":true});
    for (name, arguments, code, message) in [
        (TOOL, None, -32602, SHAPE_ERROR),
        (TOOL, Some(extra_arguments.clone()), -32602, SHAPE_ERROR),
        (TOOL, Some(json!({"args":0})), -32602, ARRAY_ERROR),
        (TOOL, Some(json!({"args":[0]})), -32602, ITEM_ERROR),
        (UNKNOWN_TOOL, Some(extra_arguments), -32601, UNKNOWN_ERROR),
    ] {
        let response = call_request(&mut client, name, arguments).await;
        assert_eq!(response["error"]["code"], code);
        assert_eq!(response["error"]["message"], message);
    }

    let root_help = call(&mut client, vec!["--help".into()]).await;
    assert!(!is_tool_error(&root_help));
    let root_help = response_text(&root_help);
    assert!(root_help.contains("workspace"));
    assert!(root_help.contains("worktree"));
    assert!(root_help.contains("pane"));
    assert!(root_help.contains("Lists are read-only"));
    assert!(root_help.contains("server startup with --write"));
    let workspace_help = call(&mut client, vec!["workspace".into(), "--help".into()]).await;
    assert!(!is_tool_error(&workspace_help));
    let workspace_help = response_text(&workspace_help);
    assert!(workspace_help.contains("list"));
    assert!(workspace_help.contains("Read-only"));
    let worktree_help = call(&mut client, vec!["worktree".into(), "--help".into()]).await;
    assert!(!is_tool_error(&worktree_help));
    let worktree_help = response_text(&worktree_help);
    assert!(worktree_help.contains("list"));
    assert!(worktree_help.contains("create"));
    assert!(worktree_help.contains("open"));
    assert!(worktree_help.contains("remove"));
    let list_help = call(
        &mut client,
        vec!["worktree".into(), "list".into(), "--help".into()],
    )
    .await;
    assert!(!is_tool_error(&list_help));
    let list_help = response_text(&list_help);
    assert!(list_help.contains("--workspace <ID>"));
    assert!(list_help.contains("--cwd <PATH>"));
    assert!(list_help.contains("exactly one"));
    let focused = call(
        &mut client,
        vec!["worktree".into(), "create".into(), "--help".into()],
    )
    .await;
    assert!(!is_tool_error(&focused));
    let focused = response_text(&focused);
    assert!(focused.contains("--base"));
    assert!(focused.contains("--path"));
    assert!(focused.contains("--branch"));
    assert!(focused.contains("required unless"));
    assert!(focused.contains("managed sibling .worktrees layout"));
    assert!(focused.contains("root-pane IDs"));
    assert!(focused.contains("calculating a path"));
    assert!(focused.contains("no extra split"));
    assert!(focused.contains("--workspace <ID>"));
    assert!(focused.contains("--cwd <PATH>"));
    assert!(focused.contains("--focus"));
    assert!(focused.contains("--no-focus"));
    let open_help = call(
        &mut client,
        vec!["worktree".into(), "open".into(), "--help".into()],
    )
    .await;
    assert!(!is_tool_error(&open_help));
    let open_help = response_text(&open_help);
    assert!(open_help.contains("exactly one"));
    assert!(open_help.contains("--path <ABSOLUTE_PATH>"));
    assert!(open_help.contains("--branch <NAME>"));
    assert!(open_help.contains("--workspace <ID>"));
    assert!(open_help.contains("--cwd <PATH>"));
    let remove_help = call(
        &mut client,
        vec!["worktree".into(), "remove".into(), "--help".into()],
    )
    .await;
    assert!(!is_tool_error(&remove_help));
    let remove_help = response_text(&remove_help);
    assert!(remove_help.contains("--workspace <CHILD_ID>"));
    assert!(
        remove_help.contains("no force mode is available"),
        "{remove_help}"
    );
    assert!(!remove_help.contains("--force"));
    let pane_help = call(&mut client, vec!["pane".into(), "--help".into()]).await;
    assert!(!is_tool_error(&pane_help));
    let pane_help = response_text(&pane_help);
    assert!(pane_help.contains("list"));
    assert!(pane_help.contains("split"));
    assert!(pane_help.contains("close"));
    assert!(pane_help.contains("opencode"));
    let pane_list_help = call(
        &mut client,
        vec!["pane".into(), "list".into(), "--help".into()],
    )
    .await;
    assert!(!is_tool_error(&pane_list_help));
    let pane_list_help = response_text(&pane_list_help);
    assert!(pane_list_help.contains("--workspace <ID>"));
    assert!(pane_list_help.contains("Explicit workspace ID"));
    let pane_split_help = call(
        &mut client,
        vec!["pane".into(), "split".into(), "--help".into()],
    )
    .await;
    assert!(!is_tool_error(&pane_split_help));
    let pane_split_help = response_text(&pane_split_help);
    assert!(pane_split_help.contains("--pane <ID>"));
    assert!(pane_split_help.contains("--direction <DIRECTION>"));
    assert!(pane_split_help.contains("right or down"));
    assert!(pane_split_help.contains("--ratio <RATIO>"));
    assert!(pane_split_help.contains("strictly between zero and one"));
    assert!(pane_split_help.contains("--cwd <PATH>"));
    assert!(pane_split_help.contains("--focus"));
    assert!(pane_split_help.contains("--no-focus"));
    let pane_close_help = call(
        &mut client,
        vec!["pane".into(), "close".into(), "--help".into()],
    )
    .await;
    assert!(!is_tool_error(&pane_close_help));
    let pane_close_help = response_text(&pane_close_help);
    assert!(pane_close_help.contains("PANE_ID"));
    assert!(pane_close_help.contains("Explicit pane ID"));
    let pane_opencode_help = call(
        &mut client,
        vec!["pane".into(), "opencode".into(), "--help".into()],
    )
    .await;
    assert!(!is_tool_error(&pane_opencode_help));
    let pane_opencode_help = response_text(&pane_opencode_help);
    assert!(pane_opencode_help.contains("--pane <ID>"));
    assert!(pane_opencode_help.contains("--launcher <LAUNCHER>"));
    assert!(pane_opencode_help.contains("opencode (default) or opencode-<SUFFIX>"));
    assert!(pane_opencode_help.contains("nonempty ASCII [A-Za-z0-9_-]+"));
    assert!(pane_opencode_help.contains("name syntax is not executable trust"));
    assert!(pane_opencode_help.contains("trust the target host pane's PATH executable"));
    assert!(pane_opencode_help.contains("default: opencode"));
    assert!(pane_opencode_help.contains("--agent <NAME>"));
    assert!(pane_opencode_help.contains("[A-Za-z0-9_-]+"));
    assert!(pane_opencode_help.contains("--agent=-NAME"));
    assert!(pane_opencode_help.contains("--prompt <TASK>"));
    assert!(pane_opencode_help.contains("OpenCode mini then -c using the selected launcher"));
    assert!(pane_opencode_help.contains("semicolon continues even if mini exits nonzero"));
    assert!(pane_opencode_help.contains("Explicit pane ID"));
    assert!(
        fixture.invocations().is_empty(),
        "discovery or help spawned native Herdr"
    );

    let workspace = call(&mut client, vec!["workspace".into(), "list".into()]).await;
    assert!(!is_tool_error(&workspace));
    let text = response_text(&workspace);
    assert!(text.contains("exit_code: 0"));
    assert!(text.contains("stdout: λ ; $() literal"));
    assert!(text.contains("stderr: fixture diagnostic λ"));

    let main_root = fixture.repo_root.to_str().unwrap().to_owned();
    assert_ne!(fixture.root, fixture.repo_root);
    let branch = "feature/task-1";
    let label = "Task label $()";
    let default_path = fixture
        .repo_root
        .parent()
        .expect("main repository parent")
        .join(".worktrees")
        .join("main-repo")
        .join("feature-task-1")
        .to_str()
        .unwrap()
        .to_owned();
    // Keep command logs and the main repository's mutable Git metadata outside this snapshot.
    let worktree_tree = fixture.root.join(".worktrees");
    let worktree_tree_before = snapshot_worktree_tree(&worktree_tree);
    let automatic = call(
        &mut client,
        vec![
            "worktree".into(),
            "create".into(),
            "--workspace".into(),
            "selected-linked-workspace".into(),
            "--branch".into(),
            branch.into(),
            "--base".into(),
            "origin/main".into(),
            "--label".into(),
            label.into(),
            "--focus".into(),
        ],
    )
    .await;
    assert!(!is_tool_error(&automatic), "{}", response_text(&automatic));
    let automatic_text = response_text(&automatic);
    assert!(automatic_text.contains("native_workspace_id: child-workspace"));
    assert!(
        automatic_text.contains(&format!("native_path: {default_path}")),
        "unexpected default worktree path: {automatic_text:?}"
    );
    assert!(automatic_text.contains("stdout: λ ; $() literal"));
    assert!(fixture.linked_checkout.exists());
    assert!(
        !std::path::Path::new(&default_path).exists(),
        "the wrapper must not create the native default worktree path"
    );

    let host_root = fixture.repo_root.to_str().unwrap().to_owned();
    let worktree_path = fixture
        .root
        .join("worktree with $ and ;")
        .to_str()
        .unwrap()
        .to_owned();
    let explicit_path = fixture
        .root
        .join("explicit path with $ and ;")
        .to_str()
        .unwrap()
        .to_owned();
    let injection = format!(
        "literal λ; $(printf pwned > {}/injected)",
        fixture.root.display()
    );
    let commands = [
        vec!["worktree", "list", "--workspace", "workspace one"],
        vec![
            "worktree",
            "create",
            "--cwd",
            &host_root,
            "--branch",
            "feature/λ",
            "--base",
            "origin/main",
            "--path",
            &worktree_path,
            "--label",
            &injection,
            "--no-focus",
        ],
        vec![
            "worktree",
            "open",
            "--workspace",
            "workspace one",
            "--branch",
            "feature/open",
            "--label",
            "Open branch",
            "--focus",
        ],
        vec!["worktree", "remove", "--workspace", "child-workspace"],
        vec!["pane", "list", "--workspace", "workspace one"],
        vec![
            "pane",
            "split",
            "--pane",
            "pane-one",
            "--direction",
            "right",
            "--ratio",
            "0.4",
            "--cwd",
            &host_root,
            "--focus",
        ],
        vec!["pane", "close", "pane-one"],
        vec![
            "worktree",
            "create",
            "--workspace",
            "explicit-path-workspace",
            "--path",
            &explicit_path,
        ],
    ];
    let mut expected = vec![vec![
        "--session".into(),
        "smoke".into(),
        "workspace".into(),
        "list".into(),
    ]];
    expected.push(vec![
        "--session".into(),
        "smoke".into(),
        "worktree".into(),
        "list".into(),
        "--workspace".into(),
        "selected-linked-workspace".into(),
    ]);
    expected.push(vec![
        "--session".into(),
        "smoke".into(),
        "worktree".into(),
        "create".into(),
        "--cwd".into(),
        main_root,
        "--branch".into(),
        branch.into(),
        "--base".into(),
        "origin/main".into(),
        "--path".into(),
        default_path,
        "--label".into(),
        label.into(),
        "--focus".into(),
    ]);
    for (index, command) in commands.iter().enumerate() {
        let response = call(
            &mut client,
            command.iter().map(|value| (*value).to_owned()).collect(),
        )
        .await;
        if index == 3 {
            assert!(is_tool_error(&response));
            let text = response_text(&response);
            assert!(text.contains("exit_code: 7"));
            assert!(text.contains("stdout: λ ; $() literal"));
            assert!(text.contains("stderr: fixture diagnostic λ"));
        } else {
            assert!(!is_tool_error(&response), "{}", response_text(&response));
        }
        if index + 1 == commands.len() {
            let text = response_text(&response);
            assert!(
                text.contains(&format!("native_path: {explicit_path}")),
                "{text}"
            );
            assert!(
                !command.contains(&"--branch"),
                "explicit --path keeps --branch optional: {command:?}"
            );
        }
        let mut invocation = vec!["--session".to_owned(), "smoke".to_owned()];
        invocation.extend(command.iter().map(|value| (*value).to_owned()));
        expected.push(invocation);
    }
    assert_eq!(fixture.invocations(), expected);
    assert_eq!(
        snapshot_worktree_tree(&worktree_tree),
        worktree_tree_before,
        "Herdr must not create or mutate entries in the managed .worktrees tree"
    );
    let linked_cwd = fixture.linked_checkout.to_string_lossy().into_owned();
    let native_working_directories = fixture.native_working_directories();
    assert_eq!(native_working_directories.len(), expected.len());
    assert!(
        native_working_directories
            .iter()
            .all(|cwd| cwd == &linked_cwd),
        "fake Herdr must inherit the linked-checkout cwd: {native_working_directories:?}"
    );
    assert!(!fixture.root.join("injected").exists());
    assert!(
        !std::path::Path::new(&explicit_path).exists(),
        "the wrapper must not create the explicit native worktree path"
    );
    client.close().await.unwrap();
    assert_default_create_preflight_blocks("nonzero").await;
    assert_default_create_preflight_blocks("bad-info").await;
    assert_default_create_preflight_blocks("missing-root").await;
    assert_default_create_preflight_blocks("missing-name").await;
    assert_default_create_preflight_blocks("invalid-name").await;

    let address = http_smoke(
        &fixture,
        &["--bind", "127.0.0.1:0", "--timeout-seconds", "5"],
        true,
    )
    .await;
    assert!(address.ip().is_loopback(), "{address}");
}

// Requirement: (HERDR-003) | specs/herdr/spec.md#requirement-herdr-003-stdio-and-numeric-http
// Startup timeout defaults and bounds are enforced without changing the stdio default transport.
// Scenario: (HERDR-003-a) | specs/herdr/spec.md#scenario-stdio-is-the-default-transport
// A production server without --bind exposes the command tool over child stdio through an MCP client.
// Scenario: (HERDR-003-i) | specs/herdr/spec.md#scenario-startup-timeout-defaults-and-bounds-are-validated
// The timeout default and valid endpoints are usable; invalid values and unknown startup options fail before serving.
// Proves: production help reports the 300-second timeout default, no-bind servers with the default and both valid timeout endpoints serve MCP over stdio, and out-of-range, nonnumeric, or unknown startup arguments fail before serving.
// Flow: run the production binary's --help, initialize the default and 1/1800-second production servers through the MCP child-process SDK and call workspace list, then run the production binary with 0, 1801, a nonnumeric timeout, and an unknown option; assert startup results, exact native calls only for valid servers, and discard fixtures.
#[tokio::test]
async fn startup_timeout_defaults_and_bounds_are_validated() {
    let fixture = Fixture::new();
    let help = fixture
        .server_command(&["--help"])
        .output()
        .await
        .expect("run production Herdr startup help");
    assert!(help.status.success());
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(help.contains("--timeout-seconds"), "{help}");
    assert!(help.contains("default: 300"), "{help}");

    for timeout in [None, Some("1"), Some("1800")] {
        let args = match timeout {
            None => Vec::new(),
            Some(timeout) => vec!["--timeout-seconds", timeout],
        };
        let mut client = start_stdio(fixture.server_command(&args)).await;
        let listing = list_tools(&client).await;
        assert!(listing.get("error").is_none(), "{listing}");
        assert_eq!(listing["result"]["tools"][0]["name"], "herdr_command");
        let response = call(&mut client, owned_args(&["workspace", "list"])).await;
        assert!(!is_tool_error(&response), "{}", response_text(&response));
        assert!(response_text(&response).contains("stdout: λ ; $() literal"));
        client.close().await.unwrap();
    }

    for (args, expected) in [
        (&["--timeout-seconds", "0"][..], "0"),
        (&["--timeout-seconds", "1801"][..], "1801"),
        (&["--timeout-seconds", "not-a-number"][..], "not-a-number"),
        (
            &["--unknown-startup-option"][..],
            "--unknown-startup-option",
        ),
    ] {
        let output = fixture
            .server_command(args)
            .output()
            .await
            .unwrap_or_else(|error| panic!("run startup arguments {args:?}: {error}"));
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {:?}", output.stdout);
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains(expected), "{args:?}: {diagnostic}");
    }
    assert_eq!(
        fixture.invocations(),
        vec![
            owned_args(&["workspace", "list"]),
            owned_args(&["workspace", "list"]),
            owned_args(&["workspace", "list"]),
        ],
        "invalid startup values must fail before native execution"
    );
}

// Requirement: (HERDR-003) | specs/herdr/spec.md#requirement-herdr-003-stdio-and-numeric-http
// Bare --bind resolves to the retained loopback default address.
// Scenario: (HERDR-003-e) | specs/herdr/spec.md#scenario-bare-bind-resolves-to-the-loopback-default-address
// A production server reports 127.0.0.1:8080 when that default address is occupied.
// Proves: starting the production binary with bare --bind fails at exactly 127.0.0.1:8080 and preserves the underlying address-in-use diagnostic.
// Flow: reserve 127.0.0.1:8080 if available (or use the existing address-in-use condition), start the production binary with bare --bind, assert a nonzero exit, empty protocol stdout, and stderr naming the exact default address plus the underlying address-in-use error, then release any reservation and discard fixtures.
#[tokio::test]
async fn bare_bind_reports_loopback_default_when_occupied() {
    let reservation = match TcpListener::bind("127.0.0.1:8080") {
        Ok(listener) => Some(listener),
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => None,
        Err(error) => panic!("reserve bare --bind default address: {error}"),
    };
    let fixture = Fixture::new();
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        fixture
            .server_command(&["--bind", "--timeout-seconds", "5"])
            .output(),
    )
    .await
    .expect("bare --bind should fail on the occupied default address")
    .expect("run production server with bare --bind");
    drop(reservation);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(
        diagnostic.contains("failed to bind HTTP listener at 127.0.0.1:8080"),
        "{diagnostic}"
    );
    assert!(
        diagnostic.contains("Address already in use"),
        "underlying bind error was not retained: {diagnostic}"
    );
}

// Requirement: (HERDR-002) | specs/herdr/spec.md#requirement-herdr-002-explicit-context-and-mutation-gate
// Startup authorization continues to gate mutations when accessed over wildcard HTTP.
// Scenario: (HERDR-002-b) | specs/herdr/spec.md#scenario-write-enabled-actions-use-only-the-allowlist
// A read-only wildcard HTTP session rejects worktree creation before native execution.
// Requirement: (HERDR-003) | specs/herdr/spec.md#requirement-herdr-003-stdio-and-numeric-http
// Numeric non-loopback HTTP binding is independent of the startup write authorization mode.
// Scenario: (HERDR-003-d) | specs/herdr/spec.md#scenario-explicit-numeric-non-loopback-http-binds-serve-mcp-requests-in-either-write-mode
// A production server bound to the wildcard numeric address serves read-only MCP requests with and without --write.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// Herdr accepts numeric non-loopback addresses even though its HTTP endpoint has no authentication.
// Scenario: (TRANS-003-d) | specs/transport/spec.md#scenario-herdr-serves-numeric-non-loopback-binds-in-either-write-mode
// Wildcard HTTP startup and read-only MCP requests work in both authorization modes.
// Proves: `0.0.0.0:0` starts a production HTTP listener and supports initialize, tools/list, and workspace list in both modes; a read-only wildcard session rejects worktree creation with the --write diagnostic without invoking native Herdr.
// Flow: create a disposable home and fake Herdr executable, start the production server twice on an explicit wildcard numeric bind (once without --write and once with it), assert each readiness address remains wildcard and has an assigned port, use a loopback reqwest client to initialize/list/call workspace list in both modes, attempt worktree create only in read-only mode and assert refusal, verify exact native invocation logs, then stop both servers and discard fixtures.
#[tokio::test]
async fn explicit_wildcard_http_serves_read_only_commands_with_and_without_write() {
    let fixture = Fixture::new();
    for write_enabled in [false, true] {
        let mut args = Vec::new();
        if write_enabled {
            args.push("--write");
        }
        args.extend(["--bind", "0.0.0.0:0", "--timeout-seconds", "5"]);
        let address = http_smoke(&fixture, &args, !write_enabled).await;
        assert!(address.ip().is_unspecified(), "{address}");
        assert_ne!(address.port(), 0, "{address}");
    }
    assert_eq!(
        fixture.invocations(),
        vec![
            vec!["workspace".to_owned(), "list".to_owned()],
            vec!["workspace".to_owned(), "list".to_owned()]
        ]
    );
}

// Requirement: (HERDR-003) | specs/herdr/spec.md#requirement-herdr-003-stdio-and-numeric-http
// Herdr applies shared Host/Origin checks before dispatch without changing numeric bind or write-mode policy.
// Scenario: (HERDR-003-h) | specs/herdr/spec.md#scenario-hostile-http-headers-fail-before-native-execution
// Localhost, numeric IPs and the exact case-insensitive host.docker.internal alias work; other DNS, duplicate, malformed/missing Host, invalid ports and every Origin fail before native execution.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// Streamable HTTP validates request authority before dispatch and does not treat the endpoint as authenticated.
// Scenario: (TRANS-002-d) | specs/transport/spec.md#scenario-host-and-origin-headers-fail-before-mcp-dispatch
// Header rejection occurs before the MCP handler while localhost, numeric-IP and exact Docker-alias authorities still initialize sessions.
// Proves: the production Herdr HTTP server accepts localhost, numeric IPs and the case-insensitive host.docker.internal alias with optional ports, rejects other DNS, duplicate, malformed, missing and invalid-port Host values plus every Origin before native execution, and serves allowed commands after rejection.
// Flow: create a disposable fake Herdr executable, start the production server on a numeric loopback bind, initialize sessions using localhost, numeric IPv4, raw numeric IPv6 and each Docker-alias form, send workspace-list calls with hostile/lookalike DNS, invalid ports, malformed, duplicate, missing and Origin headers, assert 4xx responses and an empty native-call log, invoke the allowed command through each accepted session and assert exact native argv, stop the server, and discard fixtures.
#[tokio::test]
async fn http_host_and_origin_policy_rejects_before_native_execution() {
    let fixture = Fixture::new();
    let (mut server, address, endpoint, _diagnostics) = start_http_server(
        &fixture,
        &["--bind", "127.0.0.1:0", "--timeout-seconds", "5"],
    )
    .await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("build loopback HTTP client");
    let numeric_host = format!("127.0.0.1:{}", address.port());
    let docker_alias_host = "host.docker.internal".to_owned();
    let docker_alias_with_port = format!("host.docker.internal:{}", address.port());
    let uppercase_docker_alias_with_port = format!("HOST.DOCKER.INTERNAL:{}", address.port());
    let numeric_session =
        initialize_http_mcp_with_headers(&client, &endpoint, Some(&numeric_host), None).await;
    let localhost_session =
        initialize_http_mcp_with_headers(&client, &endpoint, Some("localhost"), None).await;
    let docker_alias_session =
        initialize_http_mcp_with_headers(&client, &endpoint, Some(&docker_alias_host), None).await;
    let docker_alias_with_port_session =
        initialize_http_mcp_with_headers(&client, &endpoint, Some(&docker_alias_with_port), None)
            .await;
    let uppercase_docker_alias_session = initialize_http_mcp_with_headers(
        &client,
        &endpoint,
        Some(&uppercase_docker_alias_with_port),
        None,
    )
    .await;
    assert_ne!(numeric_session, localhost_session);

    let accepted_sessions = [
        (numeric_session.as_str(), numeric_host.as_str()),
        (localhost_session.as_str(), "localhost"),
        (docker_alias_session.as_str(), docker_alias_host.as_str()),
        (
            docker_alias_with_port_session.as_str(),
            docker_alias_with_port.as_str(),
        ),
        (
            uppercase_docker_alias_session.as_str(),
            uppercase_docker_alias_with_port.as_str(),
        ),
    ];
    for (session, host) in accepted_sessions.iter().copied() {
        let initialized = http_mcp_post_with_headers(
            &client,
            &endpoint,
            Some(session),
            http_mcp_message("notifications/initialized", None, json!({})),
            Some(host),
            None,
        )
        .await;
        assert_eq!(initialized.status(), reqwest::StatusCode::ACCEPTED);
    }

    let call = |id| {
        http_mcp_message(
            "tools/call",
            Some(id),
            json!({
                "name":"herdr_command",
                "arguments":{"args":["workspace","list"]}
            }),
        )
    };
    for (host, origin) in [
        (Some("rebind.attacker.example".to_owned()), None),
        (
            Some(format!("host.docker.internal.example:{}", address.port())),
            None,
        ),
        (Some("not-host.docker.internal".to_owned()), None),
        (Some("host.docker.internal:0".to_owned()), None),
        (Some("host.docker.internal:65536".to_owned()), None),
        (Some("host.docker.internal:not-a-port".to_owned()), None),
        (Some(format!("operator@localhost:{}", address.port())), None),
        (Some("127.0.0.1:70000".to_owned()), None),
        (
            Some(docker_alias_with_port.clone()),
            Some("https://attacker.example".to_owned()),
        ),
    ] {
        let response = http_mcp_post_with_headers(
            &client,
            &endpoint,
            Some(&numeric_session),
            call(3),
            host.as_deref(),
            origin.as_deref(),
        )
        .await;
        assert!(
            response.status().is_client_error(),
            "host={host:?} origin={origin:?}: {}",
            response.status()
        );
    }

    let ipv6_host = format!("[::1]:{}", address.port());
    let (ipv6_status, ipv6_response) = raw_http_post(
        address,
        None,
        &[&ipv6_host],
        http_mcp_message(
            "initialize",
            Some(5),
            json!({
                "protocolVersion":HTTP_PROTOCOL_VERSION,
                "capabilities":{},
                "clientInfo":{"name":"herdr-http-e2e-ipv6","version":"1"}
            }),
        ),
    )
    .await;
    assert_eq!(ipv6_status, reqwest::StatusCode::OK, "{ipv6_response}");
    let ipv6_session = raw_http_header(&ipv6_response, "Mcp-Session-Id")
        .expect("raw IPv6 Host initialization returns an MCP session")
        .to_owned();
    assert_ne!(ipv6_session, numeric_session);

    let (duplicate_host, response) = raw_http_post(
        address,
        Some(&numeric_session),
        &[&numeric_host, &numeric_host],
        call(4),
    )
    .await;
    assert!(
        duplicate_host.is_client_error(),
        "duplicate Host received {}: {response}",
        duplicate_host
    );

    let (missing_host, response) =
        raw_http_post(address, Some(&numeric_session), &[], call(5)).await;
    assert!(
        missing_host.is_client_error(),
        "missing Host received {}: {response}",
        missing_host
    );
    assert!(
        fixture.invocations().is_empty(),
        "rejected HTTP requests reached native Herdr: {:?}",
        fixture.invocations()
    );

    for (id, (session, host)) in (6..).zip(accepted_sessions.iter().copied()) {
        let valid = http_mcp_post_with_headers(
            &client,
            &endpoint,
            Some(session),
            call(id),
            Some(host),
            None,
        )
        .await;
        assert_eq!(valid.status(), reqwest::StatusCode::OK);
        let valid = http_mcp_response(valid).await;
        assert!(!is_tool_error(&valid), "{}", response_text(&valid));
        assert!(response_text(&valid).contains("exit_code: 0"));
    }
    assert_eq!(
        fixture.invocations(),
        (0..accepted_sessions.len())
            .map(|_| vec!["workspace".to_owned(), "list".to_owned()])
            .collect::<Vec<_>>()
    );

    server.start_kill().expect("stop HTTP server");
    server.wait().await.expect("wait for HTTP server");
}

// Requirement: (HERDR-002) | specs/herdr/spec.md#requirement-herdr-002-explicit-context-and-mutation-gate
// Startup write authorization permits only the explicitly documented operations and targets.
// Scenario: (HERDR-002-a) | specs/herdr/spec.md#scenario-implicit-targets-and-unsafe-arguments-are-rejected
// Unsupported commands, flags, and implicit targets fail before any native process invocation.
// Scenario: (HERDR-002-b) | specs/herdr/spec.md#scenario-write-enabled-actions-use-only-the-allowlist
// Enabling writes does not expand the parser's fixed native command boundary.
// Proves: even with --write enabled, unsupported agent, pane, worktree, and global-target forms are rejected without reaching native Herdr.
// Flow: create a disposable home and fake Herdr executable, start and initialize the production stdio server with --write, submit each unsupported or implicit-target argument vector and assert MCP tool errors plus an empty native-call log, then stop the server and discard fixtures.
#[tokio::test]
async fn write_enabled_allowlist_rejects_unsupported_commands() {
    let fixture = Fixture::new();
    let mut client =
        start_stdio(fixture.server_command(&["--write", "--timeout-seconds", "5"])).await;

    let blocked = vec![
        vec!["agent", "start"],
        vec!["pane", "run", "--pane", "pane-one", "echo", "hello"],
        vec!["pane", "send-text", "--pane", "pane-one", "hello"],
        vec!["pane", "send-keys", "--pane", "pane-one", "Enter"],
        vec!["pane", "create", "--workspace", "workspace-one"],
        vec!["pane", "remove", "pane-one"],
        vec!["worktree", "remove", "--workspace", "child", "--force"],
        vec![
            "worktree",
            "remove",
            "--workspace",
            "child",
            "--trust-repository",
        ],
        vec![
            "pane",
            "split",
            "--pane",
            "pane-one",
            "--direction",
            "right",
            "--env",
            "KEY=value",
        ],
        vec![
            "pane",
            "split",
            "--pane",
            "pane-one",
            "--direction",
            "right",
            "--current",
        ],
        vec!["worktree", "list"],
        vec!["worktree", "create", "--branch", "feature/no-context"],
        vec!["worktree", "open", "--branch", "feature/no-context"],
        vec!["pane", "list"],
        vec!["pane", "split", "--direction", "right"],
        vec!["pane", "close"],
    ];
    for args in blocked {
        let response = call(
            &mut client,
            args.iter().map(|value| (*value).to_owned()).collect(),
        )
        .await;
        assert!(is_tool_error(&response), "accepted {args:?}: {response}");
    }
    assert!(
        fixture.invocations().is_empty(),
        "write-enabled unsupported or implicit-target calls reached native Herdr"
    );
    client.close().await.unwrap();
}

// Requirement: (HERDR-002) | specs/herdr/spec.md#requirement-herdr-002-explicit-context-and-mutation-gate
// Writes require startup authorization and every target is explicit rather than selected from active UI state.
// Scenario: (HERDR-002-a) | specs/herdr/spec.md#scenario-implicit-targets-and-unsafe-arguments-are-rejected
// Missing/ambiguous contexts, relative host paths, option-like values, and unsupported options fail before native execution.
// Scenario: (HERDR-002-b) | specs/herdr/spec.md#scenario-write-enabled-actions-use-only-the-allowlist
// Read-only startup rejects supported mutations, including default-path create, before any native query.
// Requirement: (HERDR-003) | specs/herdr/spec.md#requirement-herdr-003-stdio-and-numeric-http
// HTTP startup rejects hostnames and malformed socket addresses in every authorization mode.
// Scenario: (HERDR-003-b) | specs/herdr/spec.md#scenario-hostname-and-invalid-http-binds-fail
// Hostname and malformed port binds fail before the server starts serving.
// Proves: the production parser never infers an active workspace or pane, rejects unsupported or write-gated requests, and refuses hostname or malformed HTTP bind addresses before emitting protocol output.
// Flow: start a disposable read-only stdio server with only a fake Herdr executable, assert one allowed list call and a matrix of blocked/malformed calls produce no extra executions, then start a read-only hostname bind and a write-enabled malformed numeric bind and inspect their exit diagnostics.
#[tokio::test]
async fn read_only_gate_unsafe_inputs_and_bind_policy() {
    let fixture = Fixture::new();
    let mut client = start_stdio(fixture.server_command(&["--timeout-seconds", "5"])).await;

    let listed = call(&mut client, vec!["workspace".into(), "list".into()]).await;
    assert!(!is_tool_error(&listed));
    let host_root = fixture.root.to_str().unwrap().to_owned();
    let blocked = vec![
        vec!["worktree", "list"],
        vec!["worktree", "list", "--cwd", "."],
        vec!["worktree", "list", "--workspace", "ws", "--cwd", &host_root],
        vec![
            "worktree",
            "list",
            "--workspace",
            "ws",
            "--remote",
            "origin",
        ],
        vec![
            "worktree",
            "create",
            "--workspace",
            "ws",
            "--branch",
            "feature/no-write",
        ],
        vec![
            "worktree",
            "create",
            "--workspace",
            "ws",
            "--path",
            "relative",
        ],
        vec![
            "worktree",
            "open",
            "--workspace",
            "ws",
            "--branch",
            "feature",
        ],
        vec!["worktree", "remove", "--workspace", "child"],
        vec!["worktree", "remove", "--workspace", "child", "--force"],
        vec![
            "worktree",
            "create",
            "--workspace",
            "ws",
            "--branch",
            "--force",
        ],
        vec![
            "worktree",
            "create",
            "--workspace",
            "ws",
            "--focus",
            "--no-focus",
        ],
        vec!["pane", "create", "--workspace", "ws"],
        vec!["pane", "remove", "pane"],
        vec!["pane", "split", "--pane", "pane", "--direction", "down"],
        vec![
            "pane",
            "split",
            "--pane",
            "pane",
            "--direction",
            "right",
            "--ratio",
            "NaN",
        ],
        vec!["pane", "close", "--pane", "pane"],
        vec!["pane", "close", "pane"],
    ];
    for args in blocked {
        let response = call(
            &mut client,
            args.iter().map(|value| (*value).to_owned()).collect(),
        )
        .await;
        assert!(is_tool_error(&response), "accepted {args:?}: {response}");
    }
    for args in [
        vec!["workspace".to_owned(), "list\n".to_owned()],
        vec!["workspace\0list".to_owned()],
    ] {
        let response = call(&mut client, args).await;
        assert!(is_tool_error(&response));
    }
    let oversized = call(&mut client, vec!["x".repeat(64 * 1024 + 1)]).await;
    assert!(is_tool_error(&oversized));
    assert_eq!(
        fixture.invocations(),
        vec![vec!["workspace".to_owned(), "list".to_owned()]],
        "invalid requests reached native Herdr"
    );
    client.close().await.unwrap();

    for (args, expected) in [
        (vec!["--bind", "localhost:8080"], "numeric socket address"),
        (
            vec!["--write", "--bind", "0.0.0.0:not-a-port"],
            "numeric socket address",
        ),
    ] {
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            fixture.server_command(&args).output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("listening on"),
            "invalid bind reached HTTP serving: {args:?}"
        );
    }
}

// Requirement: (HERDR-004) | specs/herdr/spec.md#requirement-herdr-004-opencode-pane-launch
// A write-enabled launch uses the validated selected launcher for both commands and applies the optional agent only to mini.
// Scenario: (HERDR-004-a) | specs/herdr/spec.md#scenario-write-enabled-launch-types-one-quoted-opencode-command-into-the-pane
// Default and supported custom-launcher forms produce the exact mini-then-continue sequence with a literal quoted prompt.
// Proves: the default remains `opencode`, safe `opencode-` suffixes are accepted and used for both launcher calls in the controlled PATH fixture, the optional agent appears only on `mini`, leading-hyphen values are encoded as one option, and the semicolon attempts continue after a simulated nonzero `mini` exit without expanding prompt text.
// Flow: create a disposable home and fake Herdr plus each accepted launcher and a rejected launcher; configure fake mini to exit nonzero; start and initialize the production stdio server with --write and --session; submit default and explicit-default forms, agent variants, and each accepted launcher suffix; assert exact session-prefixed native argv and both shell-evaluated launcher invocations for each case; assert no injection occurred, close the server, and discard fixtures.
#[tokio::test]
async fn pane_opencode_launches_mini_then_continues() {
    let fixture = Fixture::new();
    let mut client = start_stdio(fixture.server_command(&[
        "--write",
        "--session",
        "smoke",
        "--timeout-seconds",
        "5",
    ]))
    .await;
    let prompt = r#"Fix "it's" $HOME; `touch injected` λ * ! done"#;
    let cases = vec![
        (
            owned_args(&["pane", "opencode", "--pane", "pane-one", "--prompt", prompt]),
            r#"opencode mini --prompt 'Fix "it'\''s" $HOME; `touch injected` λ * ! done' ; opencode -c"#,
            "opencode",
            owned_args(&["mini", "--prompt", prompt]),
        ),
        (
            owned_args(&[
                "pane",
                "opencode",
                "--pane",
                "pane-one",
                "--launcher",
                "opencode",
                "--prompt",
                "Launcher only",
            ]),
            "opencode mini --prompt 'Launcher only' ; opencode -c",
            "opencode",
            owned_args(&["mini", "--prompt", "Launcher only"]),
        ),
        (
            owned_args(&[
                "pane",
                "opencode",
                "--pane",
                "pane-one",
                "--agent",
                "Agent_09-Z",
                "--prompt",
                "Agent only",
            ]),
            "opencode mini --agent Agent_09-Z --prompt 'Agent only' ; opencode -c",
            "opencode",
            owned_args(&["mini", "--agent", "Agent_09-Z", "--prompt", "Agent only"]),
        ),
        (
            owned_args(&[
                "pane",
                "opencode",
                "--pane",
                "pane-one",
                "--launcher",
                "opencode",
                "--agent=-name",
                "--prompt",
                "Both options",
            ]),
            "opencode mini --agent=-name --prompt 'Both options' ; opencode -c",
            "opencode",
            owned_args(&["mini", "--agent=-name", "--prompt", "Both options"]),
        ),
        (
            owned_args(&[
                "pane",
                "opencode",
                "--pane",
                "pane-one",
                "--launcher",
                "opencode",
                "--prompt",
                "Explicit default",
            ]),
            "opencode mini --prompt 'Explicit default' ; opencode -c",
            "opencode",
            owned_args(&["mini", "--prompt", "Explicit default"]),
        ),
        (
            owned_args(&[
                "pane",
                "opencode",
                "--pane",
                "pane-one",
                "--agent",
                "-name",
                "--prompt",
                "Leading hyphen",
            ]),
            "opencode mini --agent=-name --prompt 'Leading hyphen' ; opencode -c",
            "opencode",
            owned_args(&["mini", "--agent=-name", "--prompt", "Leading hyphen"]),
        ),
    ];
    let mut expected = Vec::new();
    for (args, command, launcher, mini_args) in cases {
        let launched = call(&mut client, args).await;
        assert!(!is_tool_error(&launched), "{}", response_text(&launched));
        assert!(response_text(&launched).contains("exit_code: 0"));

        expected.push(owned_args(&[
            "--session",
            "smoke",
            "pane",
            "run",
            "pane-one",
            command,
        ]));
        assert_eq!(
            evaluate_pane_command(&fixture, command),
            vec![
                (launcher.to_owned(), mini_args),
                (launcher.to_owned(), owned_args(&["-c"])),
            ],
            "unexpected shell invocations for {command}"
        );
    }
    for launcher in VALID_LAUNCHERS
        .iter()
        .copied()
        .filter(|launcher| *launcher != "opencode")
    {
        let prompt = format!("Selected launcher {launcher}");
        let command = format!("{launcher} mini --prompt '{prompt}' ; {launcher} -c");
        let args = owned_args(&[
            "pane",
            "opencode",
            "--pane",
            "pane-one",
            "--launcher",
            launcher,
            "--prompt",
            prompt.as_str(),
        ]);
        let launched = call(&mut client, args).await;
        assert!(!is_tool_error(&launched), "{}", response_text(&launched));
        expected.push(owned_args(&[
            "--session",
            "smoke",
            "pane",
            "run",
            "pane-one",
            command.as_str(),
        ]));
        assert_eq!(
            evaluate_pane_command(&fixture, &command),
            vec![
                (
                    launcher.to_owned(),
                    owned_args(&["mini", "--prompt", prompt.as_str()]),
                ),
                (launcher.to_owned(), owned_args(&["-c"])),
            ],
            "selected launcher was not used for both commands: {command}"
        );
    }
    assert_eq!(fixture.invocations(), expected);
    assert!(!fixture.root.join("injected").exists());
    client.close().await.unwrap();
}

// Requirement: (HERDR-004) | specs/herdr/spec.md#requirement-herdr-004-opencode-pane-launch
// OpenCode launches are write-gated and accept only explicit targets, the default or safe prefixed launcher form, and a validated optional agent.
// Scenario: (HERDR-004-b) | specs/herdr/spec.md#scenario-invalid-or-read-only-launches-are-rejected-before-native-execution
// Read-only launches and malformed launcher, agent, or prompt values fail before native execution.
// Proves: a read-only server refuses a valid configured launch, while write-enabled calls reject missing, duplicate, extra, unsafe, malformed-prefix, empty-suffix, or shell-unsafe launcher/agent/prompt inputs and raw pane run without additional native invocations.
// Flow: create a disposable home and fake Herdr plus accepted and rejected launcher executables; start a read-only production stdio server and submit a valid launcher-plus-agent launch expecting the --write refusal; start a write-enabled server and submit one valid control launch followed by missing/duplicate/extra option and positional cases, invalid launcher-prefix/suffix matrices including Unicode, whitespace, controls, NUL, paths and shell metacharacters, invalid agents, malformed prompts, and raw pane run; assert tool errors and that the native log contains only the control invocation; stop both servers and discard fixtures.
#[tokio::test]
async fn pane_opencode_rejects_invalid_and_read_only_launches() {
    let fixture = Fixture::new();
    let valid = [
        "pane",
        "opencode",
        "--pane",
        "pane-one",
        "--launcher",
        "opencode",
        "--agent=-name",
        "--prompt",
        "Task",
    ];

    let mut read_only = start_stdio(fixture.server_command(&["--timeout-seconds", "5"])).await;
    let refused = call(&mut read_only, owned_args(&valid)).await;
    assert!(is_tool_error(&refused), "{refused}");
    assert!(
        response_text(&refused).contains("--write"),
        "{}",
        response_text(&refused)
    );
    read_only.close().await.unwrap();
    assert!(
        fixture.invocations().is_empty(),
        "read-only launch reached native Herdr"
    );
    assert!(
        !fixture.opencode_log.exists(),
        "read-only launch reached an OpenCode launcher"
    );

    let mut client =
        start_stdio(fixture.server_command(&["--write", "--timeout-seconds", "5"])).await;
    let control = call(&mut client, owned_args(&valid)).await;
    assert!(!is_tool_error(&control), "{}", response_text(&control));
    let expected = vec![owned_args(&[
        "pane",
        "run",
        "pane-one",
        "opencode mini --agent=-name --prompt 'Task' ; opencode -c",
    ])];
    assert_eq!(fixture.invocations(), expected);

    let mut rejected = vec![
        vec!["pane", "opencode", "--prompt", "Task"],
        vec!["pane", "opencode", "--pane", "pane-one"],
        vec!["pane", "opencode"],
        vec![
            "pane", "opencode", "--pane", "pane-one", "--pane", "pane-two", "--prompt", "Task",
        ],
        vec![
            "pane", "opencode", "--pane", "pane-one", "--prompt", "Task", "--prompt", "Again",
        ],
        vec!["pane", "opencode", "pane-one", "Task"],
        vec![
            "pane", "opencode", "--pane", "pane-one", "--prompt", "Task", "extra",
        ],
        vec![
            "pane",
            "opencode",
            "--pane",
            "pane-one",
            "--prompt",
            "Task",
            "--env",
            "KEY=value",
        ],
        vec![
            "pane", "opencode", "--pane", "pane-one", "--prompt", "Task", "--focus",
        ],
        vec!["pane", "opencode", "--pane", "", "--prompt", "Task"],
        vec![
            "pane",
            "opencode",
            "--pane",
            "-pane-one",
            "--prompt",
            "Task",
        ],
        vec!["pane", "opencode", "--pane", "pane-one", "--prompt", ""],
        vec!["pane", "opencode", "--pane", "pane-one", "--prompt", "   "],
        vec![
            "pane", "opencode", "--pane", "pane-one", "--prompt", "-Task",
        ],
        vec!["pane", "opencode", "--prompt", "--pane", "pane-one"],
        vec![
            "pane",
            "opencode",
            "--pane",
            "pane-one",
            "--prompt",
            "line one\nline two",
        ],
        vec![
            "pane",
            "opencode",
            "--pane",
            "pane-one",
            "--prompt",
            "tab\tinside",
        ],
        vec![
            "pane",
            "opencode",
            "--pane",
            "pane-one",
            "--prompt",
            r"\'; touch pwned; echo \'",
        ],
        vec!["pane", "opencode", "--pane", "pane-one", "--prompt", r"a\b"],
        vec![
            "pane",
            "opencode",
            "--pane",
            "pane\u{0}one",
            "--prompt",
            "Task",
        ],
        vec!["pane", "run", "--pane", "pane-one", "echo", "hello"],
        vec![
            "pane",
            "opencode",
            "--pane",
            "pane-one",
            "--prompt",
            "Task",
            "--launcher",
        ],
        vec![
            "pane",
            "opencode",
            "--pane",
            "pane-one",
            "--prompt",
            "Task",
            "--launcher",
            "",
        ],
        vec![
            "pane",
            "opencode",
            "--pane",
            "pane-one",
            "--prompt",
            "Task",
            "--launcher=",
        ],
        vec![
            "pane",
            "opencode",
            "--pane",
            "pane-one",
            "--prompt",
            "Task",
            "--launcher",
            "opencode",
            "--launcher",
            REJECTED_LAUNCHER,
        ],
        vec![
            "pane", "opencode", "--pane", "pane-one", "--prompt", "Task", "--agent",
        ],
        vec![
            "pane", "opencode", "--pane", "pane-one", "--prompt", "Task", "--agent", "",
        ],
        vec![
            "pane", "opencode", "--pane", "pane-one", "--prompt", "Task", "--agent=",
        ],
        vec![
            "pane", "opencode", "--pane", "pane-one", "--prompt", "Task", "--agent", "--prompt",
            "Task",
        ],
        vec![
            "pane", "opencode", "--pane", "pane-one", "--prompt", "Task", "--agent", "first",
            "--agent", "second",
        ],
    ];
    for launcher in [
        "unknown",
        REJECTED_LAUNCHER,
        "opencode-",
        "opencodefoo",
        "opencode_name",
        "OPENCODE-name",
        "other-opencode-name",
        "opencode-λ",
        "opencode-name with space",
        "opencode-name\ninside",
        "opencode-name\tinside",
        "opencode-name ",
        "opencode-name/slash",
        r"opencode-name\backslash",
        "opencode-name;touch pwned",
        "opencode-$(touch pwned)",
        "opencode-name*",
        "opencode-name|echo",
        "opencode-\0",
        "reserved-launcher/evil",
        "opencode;touch pwned",
        "λ",
        "opencode\t",
    ] {
        rejected.push(vec![
            "pane",
            "opencode",
            "--pane",
            "pane-one",
            "--prompt",
            "Task",
            "--launcher",
            launcher,
        ]);
    }
    for agent in [
        ".",
        "..",
        "name/slash",
        r"name\backslash",
        "name with space",
        "name;touch pwned",
        "$HOME",
        "name*",
        "λ",
        "name\tinside",
        "name\ninside",
    ] {
        rejected.push(vec![
            "pane", "opencode", "--pane", "pane-one", "--prompt", "Task", "--agent", agent,
        ]);
    }
    for args in rejected {
        let response = call(&mut client, owned_args(&args)).await;
        assert!(is_tool_error(&response), "accepted {args:?}: {response}");
    }
    assert_eq!(
        fixture.invocations(),
        expected,
        "malformed launches reached native Herdr"
    );
    assert!(
        !fixture.opencode_log.exists(),
        "rejected launches reached an OpenCode launcher"
    );
    client.close().await.unwrap();
}
