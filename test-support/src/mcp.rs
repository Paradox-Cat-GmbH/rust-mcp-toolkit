//! Shared black-box MCP stdio and Streamable HTTP client helpers.

use crate::responses::{
    assert_wire_limit, cli_arguments, decode_cli, decode_command_text, single_text,
};
use cmd_mcp::CmdResult;
use rmcp::{
    ClientHandler, ServiceExt,
    model::{CallToolRequestParams, CallToolResult, Tool},
    service::{RoleClient, RunningService},
    transport::{StreamableHttpClientTransport, TokioChildProcess},
};
use serde_json::{Map, Value, json};
use std::net::{SocketAddr, TcpListener};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

pub type Client = RunningService<RoleClient, ()>;

/// Default MCP Streamable HTTP protocol version exercised by integration suites.
pub const HTTP_PROTOCOL_VERSION: &str = "2025-11-25";

/// Spawn an MCP stdio server with a custom `ClientHandler`.
pub async fn spawn_stdio_with_handler<H: ClientHandler>(
    mut command: Command,
    handler: H,
) -> anyhow::Result<RunningService<RoleClient, H>> {
    command.kill_on_drop(true);
    Ok(handler.serve(TokioChildProcess::new(command)?).await?)
}

/// Spawn an MCP stdio server with the default unit client handler.
pub async fn spawn_stdio(command: Command) -> anyhow::Result<Client> {
    spawn_stdio_with_handler(command, ()).await
}

/// Reserve a free ephemeral loopback socket address.
pub fn free_loopback_addr() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral loopback port");
    listener.local_addr().expect("ephemeral local addr")
}

/// Poll a TCP address with fast backoff (5ms -> 25ms) until it accepts connections.
pub async fn wait_tcp_ready(addr: SocketAddr, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut delay = Duration::from_millis(5);
    loop {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "HTTP server at {addr} did not become ready within {timeout:?}"
        );
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_millis(25));
    }
}

/// Spawn an HTTP MCP server bound to a free loopback port (`--bind <addr>`)
/// and return `(endpoint_url, connected_client, child_process)`.
pub async fn spawn_http(
    mut command: Command,
    timeout: Duration,
) -> (String, Client, tokio::process::Child) {
    let address = free_loopback_addr();
    let mut child = command
        .args(["--bind", &address.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn HTTP MCP server");
    let url = format!("http://{address}/mcp");
    let deadline = Instant::now() + timeout;
    let mut delay = Duration::from_millis(5);
    loop {
        if let Ok(Ok(client)) = tokio::time::timeout(
            Duration::from_secs(2),
            ().serve(StreamableHttpClientTransport::from_uri(url.clone())),
        )
        .await
        {
            return (url, client, child);
        }
        assert!(
            child.try_wait().expect("poll HTTP server").is_none(),
            "HTTP MCP server exited before initialization"
        );
        assert!(
            Instant::now() < deadline,
            "HTTP MCP server at {url} did not become ready within {timeout:?}"
        );
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_millis(25));
    }
}

/// Connect an RMCP Streamable HTTP client with fast backoff retries until ready.
pub async fn connect_http(url: &str, timeout: Duration) -> Client {
    let deadline = Instant::now() + timeout;
    let mut delay = Duration::from_millis(5);
    loop {
        let transport = StreamableHttpClientTransport::from_uri(url);
        match ().serve(transport).await {
            Ok(client) => return client,
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_millis(25));
            }
            Err(error) => panic!("failed to connect MCP HTTP client to {url}: {error}"),
        }
    }
}

/// List all advertised tools from an MCP client.
pub async fn list_tools(client: &Client) -> Vec<Tool> {
    client
        .peer()
        .list_tools(Default::default())
        .await
        .expect("list_tools")
        .tools
}

/// Return sorted or exact advertised tool names.
pub async fn tool_names(client: &Client) -> Vec<String> {
    list_tools(client)
        .await
        .into_iter()
        .map(|tool| tool.name.into_owned())
        .collect()
}

fn object_args(args: Value) -> Map<String, Value> {
    args.as_object()
        .expect("tool arguments must be JSON object")
        .clone()
}

/// Call an MCP tool with a timeout and assert wire-size compliance.
pub async fn call_tool(
    client: &Client,
    name: &str,
    args: Value,
    timeout: Duration,
) -> CallToolResult {
    let result = tokio::time::timeout(
        timeout,
        client.peer().call_tool(
            CallToolRequestParams::new(name.to_owned()).with_arguments(object_args(args)),
        ),
    )
    .await
    .expect("tool call timed out")
    .expect("tool call succeeded at protocol layer");
    assert_wire_limit(&result);
    result
}

/// Call a tool and return its single text payload.
pub async fn call_text(client: &Client, name: &str, args: Value, timeout: Duration) -> String {
    let result = call_tool(client, name, args, timeout).await;
    single_text(&result).to_owned()
}

/// Call a Code Mode semantic tool and parse its JSON response.
pub async fn call_json(client: &Client, name: &str, args: Value, timeout: Duration) -> Value {
    let text = call_text(client, name, args, timeout).await;
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("expected JSON from {name}: {error}\n{text}"))
}

/// Call a direct-mode CLI adapter tool using typed fixture arguments and decode YAML/error.
pub async fn call_cli(
    client: &Client,
    adapter_tool: &str,
    operation: &str,
    args: Value,
    timeout: Duration,
) -> Value {
    let result = call_tool(
        client,
        adapter_tool,
        cli_arguments(operation, args),
        timeout,
    )
    .await;
    let decoded = decode_cli(&result).expect("decode CLI YAML response");
    if decoded.get("error").is_none() {
        assert!(
            decoded.get("output").is_none(),
            "JSON must not be string-wrapped: {decoded}"
        );
    }
    decoded
}

/// Call a direct-mode command wrapper tool and decode its `CmdResult`.
pub async fn call_cmd(client: &Client, tool: &str, args: Value, timeout: Duration) -> CmdResult {
    let text = call_text(client, tool, args, timeout).await;
    decode_command_text(&text)
        .unwrap_or_else(|error| panic!("decode CmdResult failed: {error}\n{text}"))
}

/// Spawn an HTTP MCP server and connect two independent clients.
pub async fn spawn_http_pair(
    command: Command,
    timeout: Duration,
) -> (Client, Client, tokio::process::Child) {
    let (url, first, child) = spawn_http(command, timeout).await;
    let second = connect_http(&url, timeout).await;
    (first, second, child)
}

/// Close an HTTP MCP client and terminate its server child process.
pub async fn stop_http(mut client: Client, mut child: tokio::process::Child) {
    client.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

/// Parse a Streamable HTTP response body as JSON (directly or from its first SSE `data:` frame).
pub async fn http_response_json(mut response: reqwest::Response, timeout: Duration) -> Value {
    let is_sse = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));
    if is_sse {
        next_sse_json(&mut response, &mut Vec::new(), timeout)
            .await
            .expect("JSON-RPC response in SSE body")
    } else {
        response.json().await.expect("JSON MCP HTTP response")
    }
}

/// Read the next JSON payload from a Streamable HTTP SSE response using a UTF-8-safe byte buffer.
pub async fn next_sse_json(
    response: &mut reqwest::Response,
    buffer: &mut Vec<u8>,
    timeout: Duration,
) -> Option<Value> {
    tokio::time::timeout(timeout, async {
        loop {
            if let Some((boundary, sep_len)) = find_sse_boundary(buffer) {
                let frame = std::str::from_utf8(&buffer[..boundary])
                    .expect("UTF-8 SSE frame")
                    .replace("\r\n", "\n");
                buffer.drain(..boundary + sep_len);
                let data = frame
                    .lines()
                    .filter_map(|line| line.strip_prefix("data:"))
                    .map(str::trim_start)
                    .collect::<Vec<_>>()
                    .join("\n");
                if data.is_empty() {
                    continue;
                }
                return serde_json::from_str(&data)
                    .unwrap_or_else(|error| panic!("invalid SSE JSON {data:?}: {error}"));
            }
            let chunk = response.chunk().await.expect("read HTTP event stream")?;
            buffer.extend_from_slice(&chunk);
        }
    })
    .await
    .expect("timed out waiting for an SSE frame")
}

fn find_sse_boundary(buf: &[u8]) -> Option<(usize, usize)> {
    let lf = buf.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2));
    let crlf = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, 4));
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (a, b) => a.or(b),
    }
}
/// Assert that an MCP tool call is rejected (either protocol error or `is_error == true`).
pub async fn assert_rejected(client: &Client, name: &str, args: Value) {
    let result = client
        .peer()
        .call_tool(CallToolRequestParams::new(name.to_owned()).with_arguments(object_args(args)))
        .await;
    assert!(
        result.is_err() || result.unwrap().is_error == Some(true),
        "expected {name} to be rejected"
    );
}

/// Raw JSON-RPC stdio client that enforces a strict per-frame byte ceiling (< `frame_limit`).
pub struct BoundedStdioClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    frame_limit: usize,
    id_suffix: String,
}

impl BoundedStdioClient {
    pub async fn start(
        mut command: Command,
        client_name: &str,
        frame_limit: usize,
        id_suffix: impl Into<String>,
        timeout: Duration,
    ) -> Self {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command.spawn().expect("spawn production MCP stdio binary");
        let stdin = child.stdin.take().expect("production MCP stdin");
        let stdout = BufReader::new(child.stdout.take().expect("production MCP stdout"));
        let mut client = Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            frame_limit,
            id_suffix: id_suffix.into(),
        };
        let init = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": client_name, "version": "1"}
                }),
                timeout,
            )
            .await;
        assert!(init.get("error").is_none(), "{init}");
        assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
        client
            .send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        client
    }

    pub async fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Value {
        let id = if self.id_suffix.is_empty() {
            json!(self.next_id)
        } else {
            json!(format!("{}:{}", self.next_id, self.id_suffix))
        };
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        let frame = tokio::time::timeout(timeout, self.read_frame())
            .await
            .expect("raw MCP response timeout");
        let response: Value = serde_json::from_slice(&frame)
            .unwrap_or_else(|error| panic!("invalid raw MCP response: {error}"));
        assert_eq!(response["id"], id);
        response
    }

    pub async fn call_tool(&mut self, name: &str, arguments: Value, timeout: Duration) -> Value {
        self.request(
            "tools/call",
            json!({"name": name, "arguments": arguments}),
            timeout,
        )
        .await
    }

    async fn read_frame(&mut self) -> Vec<u8> {
        let mut frame = Vec::new();
        loop {
            let bytes = self.stdout.fill_buf().await.expect("read MCP stdout");
            assert!(!bytes.is_empty(), "MCP stdio closed before responding");
            let boundary = bytes.iter().position(|&byte| byte == b'\n');
            let consumed = boundary.map_or(bytes.len(), |index| index + 1);
            assert!(
                frame.len() + consumed < self.frame_limit,
                "MCP server exceeded {} byte frame limit without newline",
                self.frame_limit
            );
            frame.extend_from_slice(&bytes[..consumed]);
            self.stdout.consume(consumed);
            if boundary.is_some() {
                return frame;
            }
        }
    }

    async fn send(&mut self, message: Value) {
        let bytes = serde_json::to_vec(&message).expect("serialize MCP JSON-RPC message");
        self.stdin
            .write_all(&bytes)
            .await
            .expect("write MCP JSON-RPC");
        self.stdin
            .write_all(b"\n")
            .await
            .expect("write MCP newline");
        self.stdin.flush().await.expect("flush MCP stdin");
    }

    pub async fn close(mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

/// Build a JSON-RPC 2.0 Streamable HTTP MCP message with `_meta` protocol metadata.
pub fn http_mcp_message(method: &str, id: Option<u64>, mut params: Value) -> Value {
    params.as_object_mut().unwrap().insert(
        "_meta".into(),
        json!({
            "io.modelcontextprotocol/protocolVersion": HTTP_PROTOCOL_VERSION,
            "io.modelcontextprotocol/clientCapabilities": {}
        }),
    );
    let mut message = json!({"jsonrpc": "2.0", "method": method, "params": params});
    if let Some(id) = id {
        message["id"] = json!(id);
    }
    message
}

/// POST a Streamable HTTP MCP JSON-RPC message with optional session, Host, and Origin headers.
pub async fn post_http_mcp(
    client: &reqwest::Client,
    endpoint: &str,
    session_id: Option<&str>,
    message: Value,
    host: Option<&str>,
    origin: Option<&str>,
) -> reqwest::Response {
    let mut request = client
        .post(endpoint)
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .json(&message);
    if let Some(session_id) = session_id {
        request = request
            .header("Mcp-Session-Id", session_id)
            .header("MCP-Protocol-Version", HTTP_PROTOCOL_VERSION);
    }
    if let Some(host) = host {
        request = request.header(reqwest::header::HOST, host);
    }
    if let Some(origin) = origin {
        request = request.header(reqwest::header::ORIGIN, origin);
    }
    request
        .send()
        .await
        .expect("POST Streamable HTTP MCP request")
}

/// Initialize a Streamable HTTP MCP session with optional Host/Origin headers and return its session ID.
pub async fn initialize_http_mcp(
    client: &reqwest::Client,
    endpoint: &str,
    client_name: &str,
    host: Option<&str>,
    origin: Option<&str>,
) -> String {
    let response = post_http_mcp(
        client,
        endpoint,
        None,
        http_mcp_message(
            "initialize",
            Some(1),
            json!({
                "protocolVersion": HTTP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": client_name, "version": "1"}
            }),
        ),
        host,
        origin,
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let session_id = response
        .headers()
        .get("Mcp-Session-Id")
        .expect("MCP session ID")
        .to_str()
        .expect("session ID header value")
        .to_owned();
    let initialized = http_response_json(response, Duration::from_secs(5)).await;
    assert!(initialized.get("error").is_none(), "{initialized}");
    assert_eq!(
        initialized["result"]["protocolVersion"],
        HTTP_PROTOCOL_VERSION
    );
    session_id
}

/// Send a raw HTTP/1.1 POST to `/mcp` with explicit Host headers (including 0 or duplicate Hosts).
pub async fn raw_http_post(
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
    request.push_str(
        "Accept: application/json, text/event-stream\r\nContent-Type: application/json\r\n",
    );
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
        .unwrap_or_else(|error| panic!("connect to production HTTP server {address}: {error}"));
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
