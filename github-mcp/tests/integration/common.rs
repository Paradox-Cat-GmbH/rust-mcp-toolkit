use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

pub(crate) const PROTOCOL_VERSION: &str = "2026-07-28";
pub(crate) const HTTP_PROTOCOL_VERSION: &str = "2025-11-25";
pub(crate) const EVENTS_EXTENSION: &str = "io.modelcontextprotocol/events";
pub(crate) const SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";
pub(crate) const TIMEOUT: Duration = Duration::from_secs(8);

pub(crate) async fn wait_for_http_server(address: std::net::SocketAddr) {
    test_support::mcp::wait_tcp_ready(address, Duration::from_secs(5)).await;
}

pub(crate) async fn http_response_json(response: reqwest::Response) -> Value {
    test_support::mcp::http_response_json(response, TIMEOUT).await
}

pub(crate) async fn next_sse_json(
    response: &mut reqwest::Response,
    buffer: &mut Vec<u8>,
) -> Option<Value> {
    test_support::mcp::next_sse_json(response, buffer, TIMEOUT).await
}

pub(crate) struct StdioClient {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    pub(super) queued: VecDeque<Value>,
    next_id: u64,
    pub server_capabilities: Value,
}

impl StdioClient {
    pub(crate) async fn spawn(mut command: Command) -> Self {
        let mut child = command.spawn().expect("spawn production github-mcp");
        let mut client = Self {
            input: Some(child.stdin.take().expect("server stdin")),
            output: BufReader::new(child.stdout.take().expect("server stdout")),
            child,
            queued: VecDeque::new(),
            next_id: 1,
            server_capabilities: Value::Null,
        };
        let initialized = client
            .request_raw(
                "initialize",
                json!({
                    "protocolVersion":PROTOCOL_VERSION,
                    "capabilities":{"extensions":{EVENTS_EXTENSION:{}}},
                    "clientInfo":{"name":"github-merge-events-e2e","version":"1"}
                }),
                false,
            )
            .await;
        assert!(initialized.get("error").is_none(), "{initialized}");
        assert_eq!(
            initialized["result"]["protocolVersion"],
            HTTP_PROTOCOL_VERSION
        );
        client.server_capabilities = initialized["result"]["capabilities"].clone();
        client.notify("notifications/initialized", json!({})).await;
        client
    }

    pub(crate) async fn request(&mut self, method: &str, params: Value) -> Value {
        self.request_raw(method, params, true).await
    }

    pub(crate) async fn request_raw(
        &mut self,
        method: &str,
        mut params: Value,
        modern: bool,
    ) -> Value {
        if modern {
            params = with_modern_meta(params);
        }
        let id = self.allocate_request_id();
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await;
        self.wait_for_id(&id).await
    }

    pub(crate) async fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name":name,"arguments":arguments}))
            .await
    }

    pub(crate) async fn watch(&mut self, arguments: Value) -> Value {
        let response = self.call_tool("pr_merge_watch", arguments).await;
        assert!(!is_tool_error(&response), "{response}");
        watch_record(&response)
    }

    pub(crate) async fn watch_status(&mut self, watch_id: &str) -> Value {
        self.watch(json!({"action":"status","watch_id":watch_id}))
            .await
    }

    pub(crate) async fn watch_cancel(&mut self, watch_id: &str) -> Value {
        self.watch(json!({"action":"cancel","watch_id":watch_id}))
            .await
    }

    pub(crate) async fn list_tools(&mut self) -> Value {
        self.request("tools/list", json!({})).await
    }

    pub(crate) async fn begin_request(&mut self, method: &str, params: Value, id: Value) {
        self.send(json!({
            "jsonrpc":"2.0",
            "id":id,
            "method":method,
            "params":with_modern_meta(params)
        }))
        .await;
    }

    pub(crate) async fn wait_for_method(&mut self, method: &str, subscription_id: &Value) -> Value {
        let method = method.to_owned();
        let subscription_id = subscription_id.clone();
        self.wait_for_matching(|message| {
            message.get("method").and_then(Value::as_str) == Some(&method)
                && message["params"]["_meta"][SUBSCRIPTION_ID] == subscription_id
        })
        .await
    }

    pub(crate) fn has_queued_notifications(&self) -> bool {
        self.queued
            .iter()
            .any(|message| message.get("method").is_some())
    }

    pub(crate) async fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc":"2.0","method":method,"params":params}))
            .await;
    }

    pub(super) async fn send(&mut self, message: Value) {
        let input = self.input.as_mut().expect("stdio input remains open");
        input
            .write_all(&serde_json::to_vec(&message).unwrap())
            .await
            .unwrap();
        input.write_all(b"\n").await.unwrap();
        input.flush().await.unwrap();
    }

    pub(crate) fn allocate_request_id(&mut self) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        json!(id)
    }

    pub(crate) async fn wait_for_id(&mut self, id: &Value) -> Value {
        let id = id.clone();
        self.wait_for_matching(|message| message.get("id") == Some(&id))
            .await
    }

    pub(super) async fn wait_for_matching(
        &mut self,
        mut matches: impl FnMut(&Value) -> bool,
    ) -> Value {
        if let Some(index) = self.queued.iter().position(&mut matches) {
            return self
                .queued
                .remove(index)
                .expect("queued MCP message exists");
        }
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let message = self.read_wire_message().await;
                if matches(&message) {
                    return message;
                }
                self.queued.push_back(message);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for a production MCP message"))
    }

    async fn read_wire_message(&mut self) -> Value {
        let mut line = String::new();
        assert_ne!(
            self.output.read_line(&mut line).await.unwrap(),
            0,
            "github-mcp closed stdout"
        );
        serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("invalid MCP line {line:?}: {error}"))
    }

    pub(crate) async fn close(mut self) {
        self.notify("notifications/exit", json!({})).await;
        self.close_input().await;
        match tokio::time::timeout(Duration::from_secs(4), self.child.wait()).await {
            Ok(status) => assert!(
                status.unwrap().success(),
                "github-mcp exited unsuccessfully"
            ),
            Err(_) => {
                let _ = self.child.kill().await;
                let _ = self.child.wait().await;
                panic!("github-mcp did not shut down after stdio exit");
            }
        }
    }

    pub(crate) async fn close_input(&mut self) {
        if let Some(mut input) = self.input.take() {
            input.shutdown().await.expect("close MCP stdin");
        }
    }

    pub(crate) async fn wait_for_exit(&mut self) -> std::process::ExitStatus {
        tokio::time::timeout(Duration::from_secs(4), self.child.wait())
            .await
            .expect("stdio server did not stop after notifications/exit")
            .expect("wait for production stdio server")
    }
}

pub(crate) fn with_modern_meta(mut params: Value) -> Value {
    let object = params
        .as_object_mut()
        .expect("MCP request params are objects");
    object.insert(
        "_meta".into(),
        json!({
            "io.modelcontextprotocol/protocolVersion":PROTOCOL_VERSION,
            "io.modelcontextprotocol/clientInfo":{"name":"github-merge-events-e2e","version":"1"},
            "io.modelcontextprotocol/clientCapabilities":{"extensions":{EVENTS_EXTENSION:{}}}
        }),
    );
    params
}

pub(crate) struct IsolatedEnvironment {
    root: TempDir,
}

impl IsolatedEnvironment {
    pub(crate) fn new() -> io::Result<Self> {
        let root = TempDir::new()?;
        for directory in [
            "home",
            "xdg-config",
            "xdg-cache",
            "xdg-data",
            "xdg-state",
            "gh-config",
        ] {
            std::fs::create_dir(root.path().join(directory))?;
        }
        Ok(Self { root })
    }

    pub(crate) fn path(&self) -> &Path {
        self.root.path()
    }

    pub(crate) fn configure_command<'a>(
        &self,
        command: &'a mut Command,
        path: &Path,
    ) -> &'a mut Command {
        command
            .env_clear()
            .current_dir(self.path())
            .env("PATH", path)
            .env("HOME", self.path().join("home"))
            .env("XDG_CONFIG_HOME", self.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", self.path().join("xdg-cache"))
            .env("XDG_DATA_HOME", self.path().join("xdg-data"))
            .env("XDG_STATE_HOME", self.path().join("xdg-state"))
            .env("GH_CONFIG_DIR", self.path().join("gh-config"))
            .env("TMPDIR", self.path())
    }
}

pub(crate) fn write_executable(path: &Path, contents: &str) -> io::Result<()> {
    std::fs::write(path, contents)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

pub(crate) fn tool_text(response: &Value) -> &str {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("expected tool text: {response}"))
}

pub(crate) fn watch_record(response: &Value) -> Value {
    serde_json::from_str(tool_text(response)).expect("watch record is JSON text")
}

pub(crate) fn is_tool_error(response: &Value) -> bool {
    response["result"]["isError"].as_bool() == Some(true)
}

pub(crate) fn rpc_error_code(response: &Value) -> i64 {
    response["error"]["code"]
        .as_i64()
        .unwrap_or_else(|| panic!("expected JSON-RPC error: {response}"))
}

pub(crate) fn recorded_child_pid(path: &Path) -> u32 {
    std::fs::read_to_string(path)
        .expect("fake gh wrote its pid")
        .trim()
        .parse()
        .expect("fake gh pid is numeric")
}

pub(crate) async fn wait_for_child_exit(pid: u32) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            // SAFETY: signal zero only checks whether this fake child is present.
            if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("native fake child {pid} was not stopped"));
}

pub(crate) async fn wait_for_watch_state(
    client: &mut StdioClient,
    watch_id: &str,
    expected_state: &str,
) -> Value {
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let snapshot = client.watch_status(watch_id).await;
            if snapshot["state"] == expected_state {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("watch {watch_id} did not reach {expected_state}"))
}
