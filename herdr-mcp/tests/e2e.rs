#![cfg(unix)]
#![forbid(unsafe_code)]
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

use rmcp::{
    model::CallToolRequestParams,
    service::{RoleClient, RunningService, ServiceError},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    fs,
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tempfile::TempDir;
use test_support::{
    git::LinkedWorktree,
    mcp::{
        HTTP_PROTOCOL_VERSION, http_mcp_message, initialize_http_mcp, post_http_mcp, raw_http_post,
    },
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, ChildStderr, Command},
};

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
        test_support::process::write_executable_script(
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
        );
        let opencode_bin = root.join("opencode-bin");
        fs::create_dir_all(&opencode_bin).unwrap();
        for launcher in VALID_LAUNCHERS.iter().copied().chain([REJECTED_LAUNCHER]) {
            let fake_opencode = opencode_bin.join(launcher);
            test_support::process::write_executable_script(
                &fake_opencode,
                r##"#!/bin/sh
printf '%s\n' '---LAUNCH---' "${0##*/}" "$@" >> "$HERDR_TEST_OPENCODE_LOG"
if [ "$1" = "mini" ]; then exit 23; fi
"##,
            );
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

fn snapshot_worktree_tree(
    root: &Path,
) -> std::collections::BTreeMap<PathBuf, test_support::process::TreeEntry> {
    test_support::process::snapshot_tree(root)
}

async fn start_stdio(mut command: Command) -> StdioClient {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    tokio::time::timeout(MCP_REQUEST_TIMEOUT, test_support::mcp::spawn_stdio(command))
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

async fn call_args(client: &mut StdioClient, args: &[&str]) -> Value {
    call(client, owned_args(args)).await
}

async fn assert_rejected_args<'a, S: AsRef<[&'a str]>>(client: &mut StdioClient, cases: &[S]) {
    for args in cases {
        let args = args.as_ref();
        let response = call_args(client, args).await;
        assert!(is_tool_error(&response), "accepted {args:?}: {response}");
    }
}

fn assert_contains_all(haystack: &str, expected: &[&str]) {
    for fragment in expected {
        assert!(
            haystack.contains(fragment),
            "missing {fragment:?}: {haystack}"
        );
    }
}

async fn stop_server(mut server: Child) {
    server.start_kill().expect("stop HTTP server");
    server.wait().await.expect("wait for HTTP server");
}

async fn assert_help(client: &mut StdioClient, args: &[&str], expected: &[&str]) -> String {
    let response = call_args(client, args).await;
    assert!(!is_tool_error(&response), "{response}");
    let text = response_text(&response);
    assert_contains_all(&text, expected);
    text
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

async fn http_mcp_response(response: reqwest::Response) -> Value {
    test_support::mcp::http_response_json(response, Duration::from_secs(5)).await
}

struct HttpSession {
    client: reqwest::Client,
    endpoint: String,
    id: String,
}

impl HttpSession {
    async fn new(endpoint: String) -> Self {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("build loopback HTTP client");
        let id = initialize_http_mcp(&client, &endpoint, "herdr-http-e2e", None, None).await;
        let session = Self {
            client,
            endpoint,
            id,
        };
        let notification = session
            .post("notifications/initialized", None, json!({}))
            .await;
        assert_eq!(notification.status(), reqwest::StatusCode::ACCEPTED);
        session
    }

    async fn post(&self, method: &str, id: Option<u64>, params: Value) -> reqwest::Response {
        post_http_mcp(
            &self.client,
            &self.endpoint,
            Some(&self.id),
            http_mcp_message(method, id, params),
            None,
            None,
        )
        .await
    }

    async fn response(&self, method: &str, id: u64, params: Value) -> Value {
        http_mcp_response(self.post(method, Some(id), params).await).await
    }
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
    let (server, address, endpoint, _diagnostics) = start_http_server(fixture, args).await;
    let session = HttpSession::new(endpoint).await;
    let listing = session.post("tools/list", Some(2), json!({})).await;
    assert_eq!(listing.status(), reqwest::StatusCode::OK);
    let listing = http_mcp_response(listing).await;
    assert_eq!(listing["result"]["tools"].as_array().unwrap().len(), 1);
    assert_eq!(listing["result"]["tools"][0]["name"], "herdr_command");

    let called = session
        .post(
            "tools/call",
            Some(3),
            json!({"name":"herdr_command","arguments":{"args":["workspace","list"]}}),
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
        let rejected = session.post("tools/call", Some(4), json!({
            "name":"herdr_command",
            "arguments":{"args":["worktree", "create", "--workspace", "workspace-one", "--branch", "feature/no-write"]}
        })).await;
        assert_eq!(rejected.status(), reqwest::StatusCode::OK);
        let rejected = http_mcp_response(rejected).await;
        assert!(is_tool_error(&rejected), "{}", response_text(&rejected));
        assert!(response_text(&rejected).contains("--write"));
    }

    stop_server(server).await;
    address
}

async fn codemode_http_smoke(fixture: &Fixture) {
    let bind = test_support::mcp::free_loopback_addr().to_string();
    let (server, _, endpoint, _diagnostics) =
        start_http_server(fixture, &["--bind", &bind, "--tool-mode", "codemode"]).await;
    let session = HttpSession::new(endpoint).await;
    let listing = session.response("tools/list", 2, json!({})).await;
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
    let success = session
        .response(
            "tools/call",
            3,
            json!({"name":"herdr_workspace_list", "arguments":{}}),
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
        let rejected = session.response("tools/call", id, payload).await;
        assert_eq!(rejected["error"]["code"], -32601, "{rejected}");
    }
    assert_eq!(fixture.invocations(), before);
    stop_server(server).await;
    codemode_http_write_smoke(fixture).await;
}

async fn codemode_http_write_smoke(fixture: &Fixture) {
    let bind = test_support::mcp::free_loopback_addr().to_string();
    let (server, _, endpoint, _diagnostics) = start_http_server(
        fixture,
        &["--bind", &bind, "--write", "--tool-mode", "codemode"],
    )
    .await;
    let session = HttpSession::new(endpoint).await;
    let listing = session.response("tools/list", 2, json!({})).await;
    assert_eq!(listing["result"]["tools"].as_array().unwrap().len(), 9);
    let before = fixture.invocations().len();
    let closed = session
        .response(
            "tools/call",
            3,
            json!({"name":"herdr_pane_close", "arguments":{"pane":"pane-http"}}),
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
    stop_server(server).await;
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
    test_support::tool_mode::verify_startup(env!("CARGO_BIN_EXE_herdr-mcp"));
    let fixture = Fixture::new();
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
    let response = call_args(
        &mut client,
        &[
            "worktree",
            "create",
            "--workspace",
            "selected-linked-workspace",
            "--branch",
            "feature/task-1",
        ],
    )
    .await;
    assert!(is_tool_error(&response), "{query_mode}: {response}");
    let expected = vec![owned_args(&[
        "--session",
        "smoke",
        "worktree",
        "list",
        "--workspace",
        "selected-linked-workspace",
    ])];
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
    assert_contains_all(
        tool_description,
        &[
            "Run only `workspace list`; `worktree list/create/open/remove`; `pane list/split/close`; and `pane opencode`.",
            "Start with `args=[\"--help\"]`",
            "Mutations require startup `--write`",
            "explicit workspace/cwd/pane IDs",
            "No force removal, `agent start`, or raw pane input.",
            "Omit `worktree create --path`",
            "managed sibling `.worktrees` layout",
            "Creation opens the root pane",
            "no extra split is needed",
            "Use returned cwd/IDs",
            "`pane opencode --pane ROOT_PANE_ID [--launcher LAUNCHER] [--agent NAME] --prompt TASK`",
            "`LAUNCHER mini [--agent NAME] --prompt TASK ; LAUNCHER -c`",
            "LAUNCHER defaults to `opencode`",
            "`opencode-` plus nonempty ASCII `[A-Za-z0-9_-]+`",
            "name rule is not executable trust",
            "trust the target host pane's `PATH` executable",
        ],
    );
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
    assert_contains_all(
        args_description,
        &[
            "args=[\"--help\"]",
            "static offline help",
            "Only `workspace list`, `worktree list/create/open/remove`, `pane list/split/close`, and `pane opencode`",
            "`pane opencode` requires exactly one `--pane ID` and `--prompt TASK`",
            "optional `--launcher LAUNCHER` accepts exact `opencode` (default) or `opencode-` followed by nonempty ASCII `[A-Za-z0-9_-]+`",
            "The name check does not establish executable trust",
            "trust the target host pane's `PATH` executable",
            "optional `--agent NAME` is nonempty ASCII `[A-Za-z0-9_-]+`",
            "`--agent=-NAME` or `--agent -NAME`",
            "the default agent is used when `--agent` is omitted",
            "`LAUNCHER mini [--agent NAME] --prompt POSIX_QUOTED_TASK ; LAUNCHER -c`",
            "the selected launcher is used for both commands",
            "only the first command receives the optional agent",
            "verified with `/bin/sh`; fish compatibility is not claimed",
            "about 1 KB on macOS",
            "exactly one `--workspace ID` or absolute `--cwd PATH`",
            "exactly one absolute `--path PATH` or `--branch NAME`",
            "has no force mode",
            "finite `--ratio RATIO` strictly between zero and one",
            "mutually exclusive `--focus` / `--no-focus`",
            "mutations require startup `--write`",
            "managed sibling `.worktrees` layout",
            "returned directory/workspace/root-pane IDs rather than calculating a path",
        ],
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

    for (args, fragments) in [
        (
            &["--help"][..],
            &[
                "workspace",
                "worktree",
                "pane",
                "Lists are read-only",
                "server startup with --write",
            ][..],
        ),
        (&["workspace", "--help"][..], &["list", "Read-only"][..]),
        (
            &["worktree", "--help"][..],
            &["list", "create", "open", "remove"][..],
        ),
        (
            &["worktree", "list", "--help"][..],
            &["--workspace <ID>", "--cwd <PATH>", "exactly one"][..],
        ),
        (
            &["worktree", "create", "--help"][..],
            &[
                "--base",
                "--path",
                "--branch",
                "required unless",
                "managed sibling .worktrees layout",
                "root-pane IDs",
                "calculating a path",
                "no extra split",
                "--workspace <ID>",
                "--cwd <PATH>",
                "--focus",
                "--no-focus",
            ][..],
        ),
        (
            &["worktree", "open", "--help"][..],
            &[
                "exactly one",
                "--path <ABSOLUTE_PATH>",
                "--branch <NAME>",
                "--workspace <ID>",
                "--cwd <PATH>",
            ][..],
        ),
        (
            &["pane", "--help"][..],
            &["list", "split", "close", "opencode"][..],
        ),
        (
            &["pane", "list", "--help"][..],
            &["--workspace <ID>", "Explicit workspace ID"][..],
        ),
        (
            &["pane", "split", "--help"][..],
            &[
                "--pane <ID>",
                "--direction <DIRECTION>",
                "right or down",
                "--ratio <RATIO>",
                "strictly between zero and one",
                "--cwd <PATH>",
                "--focus",
                "--no-focus",
            ][..],
        ),
        (
            &["pane", "close", "--help"][..],
            &["PANE_ID", "Explicit pane ID"][..],
        ),
        (
            &["pane", "opencode", "--help"][..],
            &[
                "--pane <ID>",
                "--launcher <LAUNCHER>",
                "opencode (default) or opencode-<SUFFIX>",
                "nonempty ASCII [A-Za-z0-9_-]+",
                "name syntax is not executable trust",
                "trust the target host pane's PATH executable",
                "default: opencode",
                "--agent <NAME>",
                "[A-Za-z0-9_-]+",
                "--agent=-NAME",
                "--prompt <TASK>",
                "OpenCode mini then -c using the selected launcher",
                "semicolon continues even if mini exits nonzero",
                "Explicit pane ID",
            ][..],
        ),
    ] {
        assert_help(&mut client, args, fragments).await;
    }
    let remove_help = assert_help(
        &mut client,
        &["worktree", "remove", "--help"],
        &["--workspace <CHILD_ID>", "no force mode is available"],
    )
    .await;
    assert!(!remove_help.contains("--force"));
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
    let automatic = call_args(
        &mut client,
        &[
            "worktree",
            "create",
            "--workspace",
            "selected-linked-workspace",
            "--branch",
            branch,
            "--base",
            "origin/main",
            "--label",
            label,
            "--focus",
        ],
    )
    .await;
    assert!(!is_tool_error(&automatic), "{}", response_text(&automatic));
    let automatic_text = response_text(&automatic);
    assert_contains_all(
        &automatic_text,
        &[
            "native_workspace_id: child-workspace",
            &format!("native_path: {default_path}"),
            "stdout: λ ; $() literal",
        ],
    );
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
    let commands: &[&[&str]] = &[
        &["worktree", "list", "--workspace", "workspace one"],
        &[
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
        &[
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
        &["worktree", "remove", "--workspace", "child-workspace"],
        &["pane", "list", "--workspace", "workspace one"],
        &[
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
        &["pane", "close", "pane-one"],
        &[
            "worktree",
            "create",
            "--workspace",
            "explicit-path-workspace",
            "--path",
            &explicit_path,
        ],
    ];
    let mut expected = vec![
        owned_args(&["--session", "smoke", "workspace", "list"]),
        owned_args(&[
            "--session",
            "smoke",
            "worktree",
            "list",
            "--workspace",
            "selected-linked-workspace",
        ]),
        owned_args(&[
            "--session",
            "smoke",
            "worktree",
            "create",
            "--cwd",
            &main_root,
            "--branch",
            branch,
            "--base",
            "origin/main",
            "--path",
            &default_path,
            "--label",
            label,
            "--focus",
        ]),
    ];
    for (index, command) in commands.iter().enumerate() {
        let response = call_args(&mut client, command).await;
        if index == 3 {
            assert!(is_tool_error(&response));
            assert_contains_all(
                &response_text(&response),
                &[
                    "exit_code: 7",
                    "stdout: λ ; $() literal",
                    "stderr: fixture diagnostic λ",
                ],
            );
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
        let mut invocation = owned_args(&["--session", "smoke"]);
        invocation.extend(owned_args(command));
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
    let (server, address, endpoint, _diagnostics) = start_http_server(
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
    let docker_alias_with_port = format!("host.docker.internal:{}", address.port());
    let uppercase_docker_alias_with_port = format!("HOST.DOCKER.INTERNAL:{}", address.port());
    let mut accepted_sessions = Vec::new();
    for host in [
        numeric_host.as_str(),
        "localhost",
        "host.docker.internal",
        &docker_alias_with_port,
        &uppercase_docker_alias_with_port,
    ] {
        let session =
            initialize_http_mcp(&client, &endpoint, "herdr-http-e2e", Some(host), None).await;
        accepted_sessions.push((session, host));
    }
    let numeric_session = &accepted_sessions[0].0;
    assert_ne!(numeric_session, &accepted_sessions[1].0);

    for (session, host) in &accepted_sessions {
        let initialized = post_http_mcp(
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
        let response = post_http_mcp(
            &client,
            &endpoint,
            Some(numeric_session),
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
    assert_ne!(&ipv6_session, numeric_session);

    let (duplicate_host, response) = raw_http_post(
        address,
        Some(numeric_session),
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
        raw_http_post(address, Some(numeric_session), &[], call(5)).await;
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

    for (id, (session, host)) in (6..).zip(&accepted_sessions) {
        let valid = post_http_mcp(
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

    stop_server(server).await;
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

    let blocked: &[&[&str]] = &[
        &["agent", "start"],
        &["pane", "run", "--pane", "pane-one", "echo", "hello"],
        &["pane", "send-text", "--pane", "pane-one", "hello"],
        &["pane", "send-keys", "--pane", "pane-one", "Enter"],
        &["pane", "create", "--workspace", "workspace-one"],
        &["pane", "remove", "pane-one"],
        &["worktree", "remove", "--workspace", "child", "--force"],
        &[
            "worktree",
            "remove",
            "--workspace",
            "child",
            "--trust-repository",
        ],
        &[
            "pane",
            "split",
            "--pane",
            "pane-one",
            "--direction",
            "right",
            "--env",
            "KEY=value",
        ],
        &[
            "pane",
            "split",
            "--pane",
            "pane-one",
            "--direction",
            "right",
            "--current",
        ],
        &["worktree", "list"],
        &["worktree", "create", "--branch", "feature/no-context"],
        &["worktree", "open", "--branch", "feature/no-context"],
        &["pane", "list"],
        &["pane", "split", "--direction", "right"],
        &["pane", "close"],
    ];
    assert_rejected_args(&mut client, blocked).await;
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

    let listed = call_args(&mut client, &["workspace", "list"]).await;
    assert!(!is_tool_error(&listed));
    let host_root = fixture.root.to_str().unwrap().to_owned();
    let blocked: &[&[&str]] = &[
        &["worktree", "list"],
        &["worktree", "list", "--cwd", "."],
        &["worktree", "list", "--workspace", "ws", "--cwd", &host_root],
        &[
            "worktree",
            "list",
            "--workspace",
            "ws",
            "--remote",
            "origin",
        ],
        &[
            "worktree",
            "create",
            "--workspace",
            "ws",
            "--branch",
            "feature/no-write",
        ],
        &[
            "worktree",
            "create",
            "--workspace",
            "ws",
            "--path",
            "relative",
        ],
        &[
            "worktree",
            "open",
            "--workspace",
            "ws",
            "--branch",
            "feature",
        ],
        &["worktree", "remove", "--workspace", "child"],
        &["worktree", "remove", "--workspace", "child", "--force"],
        &[
            "worktree",
            "create",
            "--workspace",
            "ws",
            "--branch",
            "--force",
        ],
        &[
            "worktree",
            "create",
            "--workspace",
            "ws",
            "--focus",
            "--no-focus",
        ],
        &["pane", "create", "--workspace", "ws"],
        &["pane", "remove", "pane"],
        &["pane", "split", "--pane", "pane", "--direction", "down"],
        &[
            "pane",
            "split",
            "--pane",
            "pane",
            "--direction",
            "right",
            "--ratio",
            "NaN",
        ],
        &["pane", "close", "--pane", "pane"],
        &["pane", "close", "pane"],
        &["workspace", "list\n"],
        &["workspace\0list"],
    ];
    assert_rejected_args(&mut client, blocked).await;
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
    let launch_args = |options: &[&str]| {
        [
            owned_args(&["pane", "opencode", "--pane", "pane-one"]),
            owned_args(options),
        ]
        .concat()
    };
    let cases = vec![
        (
            launch_args(&["--prompt", prompt]),
            r#"opencode mini --prompt 'Fix "it'\''s" $HOME; `touch injected` λ * ! done' ; opencode -c"#,
            "opencode",
            owned_args(&["mini", "--prompt", prompt]),
        ),
        (
            launch_args(&["--launcher", "opencode", "--prompt", "Launcher only"]),
            "opencode mini --prompt 'Launcher only' ; opencode -c",
            "opencode",
            owned_args(&["mini", "--prompt", "Launcher only"]),
        ),
        (
            launch_args(&["--agent", "Agent_09-Z", "--prompt", "Agent only"]),
            "opencode mini --agent Agent_09-Z --prompt 'Agent only' ; opencode -c",
            "opencode",
            owned_args(&["mini", "--agent", "Agent_09-Z", "--prompt", "Agent only"]),
        ),
        (
            launch_args(&[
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
            launch_args(&["--launcher", "opencode", "--prompt", "Explicit default"]),
            "opencode mini --prompt 'Explicit default' ; opencode -c",
            "opencode",
            owned_args(&["mini", "--prompt", "Explicit default"]),
        ),
        (
            launch_args(&["--agent", "-name", "--prompt", "Leading hyphen"]),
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
        let args = launch_args(&["--launcher", launcher, "--prompt", &prompt]);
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

    let launch = |tail: &[&'static str]| {
        [
            vec!["pane", "opencode", "--pane", "pane-one", "--prompt", "Task"],
            tail.to_vec(),
        ]
        .concat()
    };
    let mut rejected = vec![
        vec!["pane", "opencode", "--prompt", "Task"],
        vec!["pane", "opencode", "--pane", "pane-one"],
        vec!["pane", "opencode"],
        vec![
            "pane", "opencode", "--pane", "pane-one", "--pane", "pane-two", "--prompt", "Task",
        ],
        launch(&["--prompt", "Again"]),
        vec!["pane", "opencode", "pane-one", "Task"],
        launch(&["extra"]),
        launch(&["--env", "KEY=value"]),
        launch(&["--focus"]),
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
        launch(&["--launcher"]),
        launch(&["--launcher", ""]),
        launch(&["--launcher="]),
        launch(&["--launcher", "opencode", "--launcher", REJECTED_LAUNCHER]),
        launch(&["--agent"]),
        launch(&["--agent", ""]),
        launch(&["--agent="]),
        launch(&["--agent", "--prompt", "Task"]),
        launch(&["--agent", "first", "--agent", "second"]),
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
        rejected.push(launch(&["--launcher", launcher]));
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
        rejected.push(launch(&["--agent", agent]));
    }
    assert_rejected_args(&mut client, &rejected).await;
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
