use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

pub(crate) const PROTOCOL_VERSION: &str = "2026-07-28";
pub(crate) const HTTP_PROTOCOL_VERSION: &str = "2025-11-25";
pub(crate) const EVENTS_EXTENSION: &str = "io.modelcontextprotocol/events";
pub(crate) const TIMEOUT: Duration = Duration::from_secs(8);

pub(crate) struct StdioClient {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    pub(super) queued: VecDeque<Value>,
    next_id: u64,
    pub server_capabilities: Value,
}

impl StdioClient {
    pub(crate) async fn spawn(mut command: Command) -> Self {
        let mut child = command.spawn().expect("spawn production github-mcp");
        let mut client = Self {
            input: child.stdin.take().expect("server stdin"),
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

    pub(crate) async fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc":"2.0","method":method,"params":params}))
            .await;
    }

    pub(super) async fn send(&mut self, message: Value) {
        self.input
            .write_all(&serde_json::to_vec(&message).unwrap())
            .await
            .unwrap();
        self.input.write_all(b"\n").await.unwrap();
        self.input.flush().await.unwrap();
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
        let _ = self.input.shutdown().await;
        drop(self.input);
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
