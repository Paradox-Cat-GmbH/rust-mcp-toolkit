//! Production MCP/stdio/HTTP boundary tests for SEP-3415 merge events.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
#![cfg(unix)]

#[path = "support/response.rs"]
mod response;
#[path = "support/rpc_error.rs"]
mod rpc_error;
#[path = "support/stdio_client.rs"]
mod stdio_client;
#[path = "support/stdio_event_queue.rs"]
mod stdio_event_queue;
#[path = "support/stdio_events.rs"]
mod stdio_events;
#[path = "support/mod.rs"]
mod support;
#[path = "support/watch_environment.rs"]
mod watch_environment;
#[path = "support/watch_state.rs"]
mod watch_state;

use reqwest::{Client, Response, header::ACCEPT};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use response::{is_tool_error, tool_text, watch_record};
use rpc_error::rpc_error_code;
use stdio_client::{
    EVENTS_EXTENSION, HTTP_PROTOCOL_VERSION, PROTOCOL_VERSION, StdioClient, TIMEOUT,
    with_modern_meta,
};
use stdio_events::SUBSCRIPTION_ID;
use support::environment::{IsolatedEnvironment, write_executable};
use watch_environment::{recorded_child_pid, wait_for_child_exit};
use watch_state::wait_for_watch_state;

const EVENT_NAME: &str = "github.pr.merged";
const GH_TOKEN: &str = "SYNTHETIC_GH_EVENTS_TOKEN_DO_NOT_PUBLISH";
const BACKPRESSURE_REQUEST_ID_BYTES: usize = 3_000_000;

struct Fixture {
    root: IsolatedEnvironment,
    bin: PathBuf,
    log: PathBuf,
    merged_dir: PathBuf,
    blocked_dir: PathBuf,
    pid_file: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = IsolatedEnvironment::new().unwrap();
        let bin = root.path().join("bin");
        let merged_dir = root.path().join("merged");
        let blocked_dir = root.path().join("blocked");
        std::fs::create_dir(&bin).unwrap();
        std::fs::create_dir(&merged_dir).unwrap();
        std::fs::create_dir(&blocked_dir).unwrap();
        let gh = bin.join("gh");
        write_executable(&gh, DYNAMIC_GH).unwrap();
        Self {
            log: root.path().join("gh-log"),
            pid_file: root.path().join("gh-pid"),
            merged_dir,
            blocked_dir,
            root,
            bin,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        self.command_with_timeout(args, 5)
    }

    fn command_with_timeout(&self, args: &[&str], timeout_seconds: u64) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_github-mcp"));
        let timeout_seconds = timeout_seconds.to_string();
        self.root
            .configure_command(&mut command, &self.bin)
            .args([
                "--timeout-seconds",
                &timeout_seconds,
                "--merge-poll-seconds",
                "1",
            ])
            .args(args)
            .env("GH_LOG", &self.log)
            .env("MERGED_DIR", &self.merged_dir)
            .env("BLOCKED_DIR", &self.blocked_dir)
            .env("GH_PID_FILE", &self.pid_file)
            .env("GH_TOKEN", GH_TOKEN)
            .env("GH_REPO", "AMBIENT_OWNER/AMBIENT_REPO")
            .env("GH_HOST", "ambient.invalid")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    }

    async fn stdio(&self) -> StdioClient {
        StdioClient::spawn(self.command(&[])).await
    }

    fn mark_merged(&self, pr: u64) {
        std::fs::write(self.merged_dir.join(pr.to_string()), "merged\n").unwrap();
    }

    fn block_pr(&self, pr: u64) {
        std::fs::write(self.blocked_dir.join(pr.to_string()), "blocked\n").unwrap();
    }

    fn call_count(&self) -> usize {
        self.log().lines().filter(|line| *line == "CALL").count()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    async fn wait_for_calls(&self, expected: usize) {
        tokio::time::timeout(Duration::from_secs(4), async {
            while self.call_count() < expected {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("expected {expected} fake gh calls; log: {}", self.log()));
    }
}

fn stream_params(watch_id: &str, extras: Value) -> Value {
    let mut params = json!({"name":EVENT_NAME,"arguments":{"watch_id":watch_id}});
    params
        .as_object_mut()
        .unwrap()
        .extend(extras.as_object().unwrap().clone());
    params
}

async fn wait_for_recorded_child_pid(path: &Path) -> u32 {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if path.is_file() {
                return recorded_child_pid(path);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("blocked fake gh did not record its pid")
}

fn assert_child_running(pid: u32) {
    // SAFETY: signal zero only checks whether this test's fake CLI child is present.
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, 0);
}

async fn create_watch(client: &mut StdioClient, pr: u64, ttl_seconds: u64) -> Value {
    let response = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"owner/repo","pr":pr,"ttl_seconds":ttl_seconds}),
        )
        .await;
    assert!(!is_tool_error(&response), "{response}");
    watch_record(&response)
}

async fn open_stream(client: &mut StdioClient, watch_id: &str, id: Value, extras: Value) -> Value {
    client
        .begin_request("events/stream", stream_params(watch_id, extras), id.clone())
        .await;
    client
        .wait_for_method("notifications/events/active", &id)
        .await
}

async fn cancel_stream(client: &mut StdioClient, id: Value) {
    client
        .notify(
            "notifications/cancelled",
            json!({"requestId":id,"reason":"test stream ended"}),
        )
        .await;
    if let Ok(response) =
        tokio::time::timeout(Duration::from_millis(250), client.wait_for_id(&id)).await
    {
        assert_eq!(response["result"]["resultType"], "complete", "{response}");
        assert_eq!(response["result"]["_meta"][SUBSCRIPTION_ID], id);
    }
}

struct ShutdownProbe {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    queued: VecDeque<Value>,
    next_id: u64,
}

impl ShutdownProbe {
    async fn spawn(fixture: &Fixture) -> Self {
        let mut child = fixture
            .command_with_timeout(&[], 30)
            .spawn()
            .expect("spawn production stdio shutdown probe");
        let mut probe = Self {
            input: Some(child.stdin.take().expect("server stdin")),
            output: BufReader::new(child.stdout.take().expect("server stdout")),
            child,
            queued: VecDeque::new(),
            next_id: 1,
        };
        let initialized = probe
            .request(
                "initialize",
                json!({
                    "protocolVersion":PROTOCOL_VERSION,
                    "capabilities":{"extensions":{EVENTS_EXTENSION:{}}},
                    "clientInfo":{"name":"github-merge-events-shutdown-e2e","version":"1"}
                }),
                false,
            )
            .await;
        assert!(initialized.get("error").is_none(), "{initialized}");
        assert_eq!(
            initialized["result"]["protocolVersion"],
            HTTP_PROTOCOL_VERSION
        );
        probe.notify("notifications/initialized", json!({})).await;
        probe
    }

    async fn request(&mut self, method: &str, params: Value, modern: bool) -> Value {
        let params = if modern {
            with_modern_meta(params)
        } else {
            params
        };
        let id = self.allocate_id();
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await;
        self.wait_for_id(&id).await
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({"name":name,"arguments":arguments}),
            true,
        )
        .await
    }

    async fn begin_stream(&mut self, watch_id: &str) -> Value {
        let id = self.allocate_id();
        self.send(json!({
            "jsonrpc":"2.0",
            "id":id,
            "method":"events/stream",
            "params":with_modern_meta(stream_params(watch_id, json!({})))
        }))
        .await;
        id
    }

    async fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc":"2.0","method":method,"params":params}))
            .await;
    }

    async fn send(&mut self, message: Value) {
        let input = self.input.as_mut().expect("stdio input remains open");
        input
            .write_all(&serde_json::to_vec(&message).unwrap())
            .await
            .expect("write MCP request");
        input.write_all(b"\n").await.expect("write MCP newline");
        input.flush().await.expect("flush MCP request");
    }

    async fn close_input(&mut self) {
        if let Some(mut input) = self.input.take() {
            input.shutdown().await.expect("close MCP stdin");
        }
    }

    fn allocate_id(&mut self) -> Value {
        let id = json!(self.next_id);
        self.next_id += 1;
        id
    }

    async fn wait_for_id(&mut self, id: &Value) -> Value {
        let id = id.clone();
        self.wait_for_matching(|message| message.get("id") == Some(&id))
            .await
    }

    async fn wait_for_method(&mut self, method: &str, subscription_id: &Value) -> Value {
        let method = method.to_owned();
        let subscription_id = subscription_id.clone();
        self.wait_for_matching(|message| {
            message.get("method").and_then(Value::as_str) == Some(&method)
                && message["params"]["_meta"][SUBSCRIPTION_ID] == subscription_id
        })
        .await
    }

    async fn wait_for_matching(&mut self, mut matches: impl FnMut(&Value) -> bool) -> Value {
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
        .expect("timed out waiting for a production MCP message")
    }

    async fn read_wire_message(&mut self) -> Value {
        let mut line = String::new();
        assert_ne!(
            self.output.read_line(&mut line).await.unwrap(),
            0,
            "github-mcp closed stdout before the stream completed"
        );
        serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("invalid MCP line {line:?}: {error}"))
    }

    async fn wait_for_exit(&mut self) -> std::process::ExitStatus {
        tokio::time::timeout(Duration::from_secs(4), self.child.wait())
            .await
            .expect("stdio server did not stop after notifications/exit")
            .expect("wait for production stdio server")
    }
}

const DYNAMIC_GH: &str = r#"#!/bin/sh
{
  printf 'CALL\n'
  for arg do printf 'ARG=%s\n' "$arg"; done
} >> "$GH_LOG"
pr=$3
if [ -e "$BLOCKED_DIR/$pr" ]; then
  printf '%s\n' "$$" > "$GH_PID_FILE"
  exec /bin/sleep 15
fi
url="https://github.com/owner/repo/pull/$pr"
if [ -e "$MERGED_DIR/$pr" ]; then
  printf '{"number":%s,"state":"MERGED","mergedAt":"2020-01-02T03:04:05Z","mergeCommit":null,"url":"%s","baseRefName":"main","headRefName":"topic"}\n' "$pr" "$url"
else
  printf '{"number":%s,"state":"OPEN","mergedAt":null,"mergeCommit":null,"url":"%s","baseRefName":"main","headRefName":"topic"}\n' "$pr" "$url"
fi
"#;

// Requirement: (GHMCP-013) | specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events
// The modern server advertises the Events extension and exposes a push-only catalog without native CLI side effects.
// Scenario: (GHMCP-013-b) | specs/github-mcp/spec.md#scenario-native-polling-confirms-merged-pull-requests
// An already-merged PR with a null merge commit is cached on its first poll.
// Scenario: (GHMCP-013-k) | specs/github-mcp/spec.md#scenario-modern-event-catalog-is-advertised
// Discovery and events/list expose the extension and the single typed github.pr.merged event to an opted-in client.
// Scenario: (GHMCP-013-l) | specs/github-mcp/spec.md#scenario-cached-merge-follows-the-active-handshake
// A merge cached before subscription is sent after the active handshake rather than lost in the registration race.
// Scenario: (GHMCP-013-m) | specs/github-mcp/spec.md#scenario-event-notifications-correlate-to-the-stream
// Active, event and heartbeat notifications retain the request id and stable event ID with null cursors and the negotiated heartbeat.
// Scenario: (GHMCP-013-u) | specs/github-mcp/spec.md#scenario-stdio-shutdown-cancels-active-event-streams
// Graceful stdio exit closes an active event stream and stops its watch jobs without waiting for a client-side stream abort.
// Proves: The production stdio binary advertises MCP Events and routes cached merges correctly; on shutdown with a pending watch, active stream, and blocked fake-gh child, the stream completes, the child stops, and the server exits cleanly.
// Flow: Launch stdio with a controlled fake gh, inspect discovery/catalog/help and cached-merge event ordering, close the merged-stream case, then start a second server with a marker-blocked PR, open its active stream, send notifications/exit, assert the complete response and child/server termination.
#[tokio::test]
async fn catalog_and_cached_stdio_stream_use_the_standard_wire() {
    let fixture = Fixture::new();
    fixture.mark_merged(42);
    let mut client = fixture.stdio().await;
    assert_eq!(
        client.server_capabilities["extensions"][EVENTS_EXTENSION],
        json!({})
    );
    assert_ne!(client.server_capabilities["tools"]["listChanged"], true);

    let discover = client.request("server/discover", json!({})).await;
    assert!(discover.get("error").is_none(), "{discover}");
    assert_eq!(discover["result"]["resultType"], "complete");
    assert_eq!(
        discover["result"]["capabilities"]["extensions"][EVENTS_EXTENSION],
        json!({})
    );

    let catalog = client.request("events/list", json!({})).await;
    assert!(catalog.get("error").is_none(), "{catalog}");
    assert_eq!(catalog["result"]["resultType"], "complete");
    assert!(catalog["result"].get("nextCursor").is_none());
    assert_eq!(catalog["result"]["events"].as_array().unwrap().len(), 1);
    let event = &catalog["result"]["events"][0];
    assert_eq!(event["name"], EVENT_NAME);
    assert_eq!(event["delivery"], json!(["push"]));
    assert_eq!(event["inputSchema"]["required"], json!(["watch_id"]));
    assert_eq!(event["inputSchema"]["additionalProperties"], false);
    assert_eq!(
        event["payloadSchema"]["required"],
        json!([
            "watch_id",
            "repo",
            "pr_number",
            "merged_at",
            "url",
            "base_branch",
            "head_branch",
            "merge_commit"
        ])
    );
    assert_eq!(event["payloadSchema"]["additionalProperties"], false);

    for unsupported in [json!({"allowreserved_meta":true})] {
        let response = client.request("events/list", unsupported).await;
        assert_eq!(rpc_error_code(&response), -32602, "{response}");
    }

    let help = client
        .call_tool("gh_command", json!({"command":"help"}))
        .await;
    assert!(!is_tool_error(&help), "{help}");
    assert!(tool_text(&help).contains("release list"));
    assert_eq!(fixture.call_count(), 0, "catalog/help must not invoke gh");

    let created = create_watch(&mut client, 42, 30).await;
    let watch_id = created["watch_id"].as_str().unwrap().to_owned();
    assert_eq!(created["event"], EVENT_NAME);
    assert_eq!(created["events_stream_active"], false);
    let merged = wait_for_watch_state(&mut client, &watch_id, "merged").await;
    assert_eq!(merged["merged_payload"]["repo"], "github.com/owner/repo");
    fixture.wait_for_calls(1).await;

    let stream_id = json!(77);
    let active = open_stream(
        &mut client,
        &watch_id,
        stream_id.clone(),
        json!({"cursor":null,"maxAgeMs":0,"heartbeatMs":7}),
    )
    .await;
    assert_eq!(active["params"]["cursor"], Value::Null);
    assert_eq!(active["params"]["truncated"], false);
    assert_eq!(active["params"]["heartbeatMs"], 1_000);
    assert_eq!(active["params"]["_meta"][SUBSCRIPTION_ID], stream_id);

    let pushed = client
        .wait_for_method("notifications/events/event", &stream_id)
        .await;
    let pushed_params = &pushed["params"];
    assert_eq!(pushed_params["name"], EVENT_NAME);
    assert_eq!(pushed_params["timestamp"], "2020-01-02T03:04:05Z");
    assert_eq!(
        pushed_params["eventId"],
        "github.com/owner/repo:42:2020-01-02T03:04:05Z"
    );
    assert_eq!(pushed_params["cursor"], Value::Null);
    assert_eq!(pushed_params["data"]["watch_id"], watch_id);
    assert_eq!(pushed_params["data"]["repo"], "github.com/owner/repo");
    assert_eq!(pushed_params["data"]["pr_number"], 42);
    assert_eq!(pushed_params["data"]["merge_commit"], Value::Null);
    assert_eq!(pushed_params["data"].as_object().unwrap().len(), 8);
    assert!(pushed_params["data"].get("events_stream_active").is_none());
    assert_eq!(pushed_params["_meta"][SUBSCRIPTION_ID], stream_id);
    assert!(!serde_json::to_string(&pushed).unwrap().contains(GH_TOKEN));

    let heartbeat = client
        .wait_for_method("notifications/events/heartbeat", &stream_id)
        .await;
    assert_eq!(heartbeat["params"]["cursor"], Value::Null);
    assert_eq!(heartbeat["params"]["_meta"][SUBSCRIPTION_ID], stream_id);

    let status = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":watch_id}),
        )
        .await;
    let status_record = watch_record(&status);
    assert_eq!(status_record["state"], "merged");
    assert_eq!(status_record["events_stream_active"], true);
    assert_eq!(fixture.call_count(), 1, "merged watches stop polling");

    cancel_stream(&mut client, stream_id).await;
    let inactive = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":watch_id}),
        )
        .await;
    assert_eq!(watch_record(&inactive)["events_stream_active"], false);

    let fresh_id = json!(78);
    let fresh_active = open_stream(
        &mut client,
        &watch_id,
        fresh_id.clone(),
        json!({"cursor":null}),
    )
    .await;
    assert_eq!(fresh_active["params"]["cursor"], Value::Null);
    assert_eq!(fresh_active["params"]["heartbeatMs"], 15_000);
    assert_eq!(fresh_active["params"]["_meta"][SUBSCRIPTION_ID], fresh_id);
    assert_no_event(&mut client, fresh_id.clone(), Duration::from_millis(300)).await;
    let active_again = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":watch_id}),
        )
        .await;
    assert_eq!(watch_record(&active_again)["events_stream_active"], true);
    client.close().await;

    fixture.block_pr(44);
    let calls_before_pending = fixture.call_count();
    let mut shutdown = ShutdownProbe::spawn(&fixture).await;
    let pending = shutdown
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"owner/repo","pr":44,"ttl_seconds":30}),
        )
        .await;
    assert!(!is_tool_error(&pending), "{pending}");
    let pending = watch_record(&pending);
    let pending_watch_id = pending["watch_id"].as_str().unwrap().to_owned();
    assert_eq!(pending["state"], "watching");
    assert_eq!(pending["last_checked_at"], Value::Null);
    fixture.wait_for_calls(calls_before_pending + 1).await;
    let native_pid = wait_for_recorded_child_pid(&fixture.pid_file).await;
    assert_child_running(native_pid);

    let shutdown_stream_id = shutdown.begin_stream(&pending_watch_id).await;
    let active = shutdown
        .wait_for_method("notifications/events/active", &shutdown_stream_id)
        .await;
    assert_eq!(
        active["params"]["_meta"][SUBSCRIPTION_ID],
        shutdown_stream_id
    );
    let still_pending = shutdown
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":pending_watch_id}),
        )
        .await;
    let still_pending = watch_record(&still_pending);
    assert_eq!(still_pending["state"], "watching");
    assert_eq!(still_pending["events_stream_active"], true);
    assert_eq!(still_pending["last_checked_at"], Value::Null);
    assert_eq!(fixture.call_count(), calls_before_pending + 1);

    shutdown.notify("notifications/exit", json!({})).await;
    shutdown.close_input().await;
    let completed = shutdown.wait_for_id(&shutdown_stream_id).await;
    assert_eq!(completed["result"]["resultType"], "complete", "{completed}");
    assert_eq!(
        completed["result"]["_meta"][SUBSCRIPTION_ID],
        shutdown_stream_id
    );
    wait_for_child_exit(native_pid).await;
    assert_eq!(fixture.call_count(), calls_before_pending + 1);
    let status = shutdown.wait_for_exit().await;
    assert!(status.success(), "stdio server exited with {status}");
}

async fn assert_no_event(client: &mut StdioClient, subscription_id: Value, duration: Duration) {
    let waiting = client.wait_for_method("notifications/events/event", &subscription_id);
    assert!(
        tokio::time::timeout(duration, waiting).await.is_err(),
        "unexpected duplicate event for subscription {subscription_id}"
    );
}

// Requirement: (GHMCP-013) | specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events
// A watch permits one active event stream; independent watch state and subscriptions remain isolated.
// Scenario: (GHMCP-013-n) | specs/github-mcp/spec.md#scenario-independent-streams-stay-isolated-per-watch
// A merge event is routed only to the stream whose arguments name that watch, while a second watch remains unaffected.
// Scenario: (GHMCP-013-p) | specs/github-mcp/spec.md#scenario-stream-cancellation-releases-only-its-watch-lease
// Aborting a subscription releases its bounded lease without cancelling the producer or another subscription.
// Proves: Event requests use their own JSON-RPC peer correlation, reject duplicate active subscriptions for one watch, and release only the subscriber when its request is cancelled.
// Flow: Launch stdio with two open fake PRs, start two streams and reject a duplicate for the first watch, merge each PR in turn and check exact subscription routing, then abort a third watch's stream, verify its poller/status continue, reconnect, cancel explicitly, and close.
#[tokio::test]
async fn streams_are_isolated_and_abort_does_not_cancel_watch() {
    let fixture = Fixture::new();
    let mut client = fixture.stdio().await;
    let first = create_watch(&mut client, 42, 30).await;
    let second = create_watch(&mut client, 43, 30).await;
    let first_watch = first["watch_id"].as_str().unwrap().to_owned();
    let second_watch = second["watch_id"].as_str().unwrap().to_owned();
    fixture.wait_for_calls(2).await;

    let first_id = json!(101);
    let second_id = json!(102);
    open_stream(&mut client, &first_watch, first_id.clone(), json!({})).await;
    open_stream(&mut client, &second_watch, second_id.clone(), json!({})).await;

    let duplicate_id = json!(103);
    client
        .begin_request(
            "events/stream",
            stream_params(&first_watch, json!({})),
            duplicate_id.clone(),
        )
        .await;
    let duplicate = client.wait_for_id(&duplicate_id).await;
    assert_eq!(rpc_error_code(&duplicate), -32024);

    fixture.mark_merged(42);
    let first_event = client
        .wait_for_method("notifications/events/event", &first_id)
        .await;
    assert_eq!(first_event["params"]["data"]["pr_number"], 42);
    assert_no_event(&mut client, second_id.clone(), Duration::from_millis(1_200)).await;
    cancel_stream(&mut client, first_id.clone()).await;
    let first_status = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":first_watch}),
        )
        .await;
    assert_eq!(watch_record(&first_status)["state"], "merged");

    fixture.mark_merged(43);
    let second_event = client
        .wait_for_method("notifications/events/event", &second_id)
        .await;
    assert_eq!(second_event["params"]["data"]["pr_number"], 43);
    cancel_stream(&mut client, second_id).await;

    let third = create_watch(&mut client, 44, 30).await;
    let third_watch = third["watch_id"].as_str().unwrap().to_owned();
    fixture.wait_for_calls(4).await;
    let aborted_id = json!(104);
    open_stream(&mut client, &third_watch, aborted_id.clone(), json!({})).await;
    cancel_stream(&mut client, aborted_id).await;
    let still_watching = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":third_watch}),
        )
        .await;
    assert_eq!(watch_record(&still_watching)["state"], "watching");
    fixture.wait_for_calls(5).await;

    let reconnect_id = json!(105);
    open_stream(&mut client, &third_watch, reconnect_id.clone(), json!({})).await;
    cancel_stream(&mut client, reconnect_id).await;
    let cancelled = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"cancel","watch_id":third_watch}),
        )
        .await;
    assert_eq!(watch_record(&cancelled)["state"], "cancelled");
    client.close().await;
}

// Requirement: (GHMCP-013) | specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events
// Event methods validate modern opt-in and fail closed for malformed subscriptions and unavailable watches.
// Scenario: (GHMCP-013-s) | specs/github-mcp/spec.md#scenario-malformed-event-subscriptions-fail-closed
// Unsupported protocol opt-in, names, argument shapes, cursors, heartbeat settings and unknown watch IDs return immediate JSON-RPC errors without active notifications.
// Scenario: (GHMCP-013-f) | specs/github-mcp/spec.md#scenario-cancellation-invalidates-active-and-merged-watches
// Explicit cancellation clears a cached merge so no later subscription publishes it.
// Scenario: (GHMCP-013-q) | specs/github-mcp/spec.md#scenario-watch-cancellation-and-expiry-terminate-event-streams
// Cancelling a cached watch prevents later delivery, cancelling an active watch terminates its stream, and TTL expiry stops polling and terminates with a safe reason.
// Proves: Event subscriptions reject malformed and legacy requests before creating notifications, explicit cancellation invalidates cached data or terminates an active stream, and expiry is delivered as a terminal notification and stops polling.
// Flow: Start stdio with controlled fake PRs, submit malformed list/stream requests and assert exact error codes without active frames, cancel a cached merge before subscription, cancel a second watch while its stream is active, then open a one-second watch stream and assert expiry notification, complete response and stable poll count before closing.
#[tokio::test]
async fn invalid_event_requests_fail_closed_and_expiry_terminates_stream() {
    let fixture = Fixture::new();
    let mut client = fixture.stdio().await;
    let legacy_list = client.request_raw("events/list", json!({}), false).await;
    assert_eq!(rpc_error_code(&legacy_list), -32601);
    let unsupported = client.request("events/unsupported", json!({})).await;
    assert_eq!(rpc_error_code(&unsupported), -32601);

    let active_watch = create_watch(&mut client, 42, 30).await;
    let active_watch_id = active_watch["watch_id"].as_str().unwrap().to_owned();
    let invalid_requests = [
        (
            json!({"name":"github.pr.closed","arguments":{"watch_id":active_watch_id}}),
            -32602,
        ),
        (
            json!({"name":EVENT_NAME,"args":{"watch_id":active_watch_id}}),
            -32602,
        ),
        (
            json!({"name":EVENT_NAME,"arguments":{"watch_id":active_watch_id,"extra":1}}),
            -32602,
        ),
        (
            json!({"name":EVENT_NAME,"arguments":{"watch_id":"not-a-uuid"}}),
            -32602,
        ),
        (
            json!({"name":EVENT_NAME,"arguments":{"watch_id":"00000000-0000-4000-8000-000000000001"}}),
            -32023,
        ),
        (
            stream_params(&active_watch_id, json!({"cursor":"unsupported"})),
            -32026,
        ),
        (
            stream_params(&active_watch_id, json!({"heartbeatMs":0})),
            -32602,
        ),
        (
            stream_params(&active_watch_id, json!({"maxAgeMs":null})),
            -32602,
        ),
        (
            stream_params(&active_watch_id, json!({"subscriptionId":"client-value"})),
            -32602,
        ),
    ];
    for (params, expected_code) in invalid_requests {
        let id = client.allocate_request_id();
        client
            .begin_request("events/stream", params, id.clone())
            .await;
        let response = client.wait_for_id(&id).await;
        assert_eq!(rpc_error_code(&response), expected_code, "{response}");
    }
    assert!(
        !client.has_queued_notifications(),
        "invalid requests must not send event notifications"
    );
    let active_cancelled = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"cancel","watch_id":active_watch_id}),
        )
        .await;
    assert_eq!(watch_record(&active_cancelled)["state"], "cancelled");

    fixture.mark_merged(43);
    let merged = create_watch(&mut client, 43, 30).await;
    let merged_id = merged["watch_id"].as_str().unwrap().to_owned();
    wait_for_watch_state(&mut client, &merged_id, "merged").await;
    let cancelled = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"cancel","watch_id":merged_id}),
        )
        .await;
    assert_eq!(watch_record(&cancelled)["merged_payload"], Value::Null);
    let cancelled_stream_id = json!("cancelled-watch");
    client
        .begin_request(
            "events/stream",
            stream_params(&merged_id, json!({})),
            cancelled_stream_id.clone(),
        )
        .await;
    assert_eq!(
        rpc_error_code(&client.wait_for_id(&cancelled_stream_id).await),
        -32023
    );

    let cancel_active_watch = create_watch(&mut client, 45, 30).await;
    let cancel_active_watch_id = cancel_active_watch["watch_id"].as_str().unwrap().to_owned();
    let cancel_active_stream = json!("cancel-active-stream");
    open_stream(
        &mut client,
        &cancel_active_watch_id,
        cancel_active_stream.clone(),
        json!({}),
    )
    .await;
    let cancel_active = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"cancel","watch_id":cancel_active_watch_id}),
        )
        .await;
    assert_eq!(watch_record(&cancel_active)["state"], "cancelled");
    let cancel_terminated = client
        .wait_for_method("notifications/events/terminated", &cancel_active_stream)
        .await;
    assert_eq!(cancel_terminated["params"]["error"]["code"], -32023);
    assert_eq!(
        cancel_terminated["params"]["error"]["data"]["reason"],
        "watch_cancelled"
    );
    assert_eq!(
        cancel_terminated["params"]["_meta"][SUBSCRIPTION_ID],
        cancel_active_stream
    );
    let cancel_complete = client.wait_for_id(&cancel_active_stream).await;
    assert_eq!(cancel_complete["result"]["resultType"], "complete");
    assert_eq!(
        cancel_complete["result"]["_meta"][SUBSCRIPTION_ID],
        cancel_active_stream
    );

    let expiring = create_watch(&mut client, 44, 1).await;
    let expiring_id = expiring["watch_id"].as_str().unwrap().to_owned();
    let stream_id = json!("expiring-stream");
    open_stream(&mut client, &expiring_id, stream_id.clone(), json!({})).await;
    let terminated = client
        .wait_for_method("notifications/events/terminated", &stream_id)
        .await;
    assert_eq!(terminated["params"]["error"]["code"], -32023);
    assert_eq!(
        terminated["params"]["error"]["data"]["reason"],
        "watch_expired"
    );
    assert_eq!(terminated["params"]["_meta"][SUBSCRIPTION_ID], stream_id);
    let expired = wait_for_watch_state(&mut client, &expiring_id, "expired").await;
    assert_eq!(expired["merged_payload"], Value::Null);
    let completed = client.wait_for_id(&stream_id).await;
    assert_eq!(completed["result"]["resultType"], "complete");
    assert_eq!(completed["result"]["_meta"][SUBSCRIPTION_ID], stream_id);
    let calls_at_expiry = fixture.call_count();
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    assert_eq!(
        fixture.call_count(),
        calls_at_expiry,
        "expired poller must stop"
    );
    client.close().await;
}

struct HttpClient {
    client: Client,
    url: String,
    session_id: Option<String>,
    next_id: u64,
}

impl HttpClient {
    async fn connect(url: String) -> Self {
        let client = Client::builder()
            .http1_only()
            .pool_max_idle_per_host(4)
            .build()
            .unwrap();
        let mut mcp = Self {
            client,
            url,
            session_id: None,
            next_id: 1,
        };
        let response = mcp
            .post(
                json!({
                    "jsonrpc":"2.0",
                    "id":mcp.next_id,
                    "method":"initialize",
                    "params":{
                        "protocolVersion":HTTP_PROTOCOL_VERSION,
                        "capabilities":{"extensions":{EVENTS_EXTENSION:{}}},
                        "clientInfo":{"name":"github-merge-events-http-e2e","version":"1"}
                    }
                }),
                Some("initialize"),
                None,
            )
            .await;
        mcp.next_id += 1;
        mcp.session_id = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let initialized = http_response_json(response).await;
        assert!(initialized.get("error").is_none(), "{initialized}");
        assert_eq!(
            initialized["result"]["protocolVersion"],
            HTTP_PROTOCOL_VERSION
        );
        mcp.notify("notifications/initialized", json!({})).await;
        mcp
    }

    async fn request(&mut self, method: &str, mut params: Value, modern: bool) -> Value {
        if modern {
            params = with_modern_meta(params);
        }
        let id = self.next_id;
        self.next_id += 1;
        let response = self
            .post(
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
                Some(method),
                (method == "events/stream").then_some(EVENT_NAME),
            )
            .await;
        http_response_json(response).await
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({"name":name,"arguments":arguments}),
            false,
        )
        .await
    }

    async fn notify(&self, method: &str, params: Value) {
        let response = self
            .post(
                json!({"jsonrpc":"2.0","method":method,"params":params}),
                Some(method),
                None,
            )
            .await;
        assert!(
            response.status().is_success(),
            "HTTP notification status {}",
            response.status()
        );
    }

    async fn begin_stream(&self, watch_id: &str, id: u64) -> Response {
        let params = with_modern_meta(stream_params(watch_id, json!({"heartbeatMs":1_000})));
        let response = self
            .post(
                json!({"jsonrpc":"2.0","id":id,"method":"events/stream","params":params}),
                Some("events/stream"),
                Some(EVENT_NAME),
            )
            .await;
        assert!(
            response.status().is_success(),
            "HTTP event status {}",
            response.status()
        );
        assert!(
            response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("text/event-stream")),
            "events/stream must return this request's SSE response: {:?}",
            response.headers()
        );
        response
    }

    /// Open a real HTTP/SSE request but leave its response body unread. A tiny
    /// receive window and large valid request id keep the test on the production
    /// no-consumer response path without an added transport or test endpoint.
    async fn begin_unread_stream(&self, watch_id: &str, request_id: &str) -> BufReader<TcpStream> {
        let authority = self
            .url
            .strip_prefix("http://")
            .expect("loopback HTTP URL")
            .split('/')
            .next()
            .expect("HTTP authority");
        let session_id = self
            .session_id
            .as_deref()
            .expect("initialized HTTP session");
        let stream = TcpStream::connect(authority)
            .await
            .expect("connect raw HTTP stream socket");
        set_small_receive_buffer(&stream);

        let params = with_modern_meta(stream_params(watch_id, json!({"heartbeatMs":1_000})));
        let body = serde_json::to_vec(&json!({
            "jsonrpc":"2.0",
            "id":request_id,
            "method":"events/stream",
            "params":params
        }))
        .unwrap();
        let headers = format!(
            "POST /mcp HTTP/1.1\r\nHost: {authority}\r\nConnection: keep-alive\r\n\
             Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
             mcp-protocol-version: {PROTOCOL_VERSION}\r\nmcp-session-id: {session_id}\r\n\
             mcp-method: events/stream\r\nmcp-name: {EVENT_NAME}\r\n\
             Content-Length: {}\r\n\r\n",
            body.len()
        );
        let mut stream = stream;
        stream
            .write_all(headers.as_bytes())
            .await
            .expect("write raw HTTP headers");
        stream
            .write_all(&body)
            .await
            .expect("write large valid MCP request");

        let mut response = BufReader::new(stream);
        let mut status = String::new();
        response
            .read_line(&mut status)
            .await
            .expect("read HTTP response status");
        assert!(status.starts_with("HTTP/1.1 200"), "HTTP status: {status}");
        let mut event_stream = false;
        loop {
            let mut line = String::new();
            let bytes = response
                .read_line(&mut line)
                .await
                .expect("read HTTP response headers");
            assert_ne!(bytes, 0, "HTTP response ended before its headers");
            if line == "\r\n" || line == "\n" {
                break;
            }
            if line
                .to_ascii_lowercase()
                .starts_with("content-type: text/event-stream")
            {
                event_stream = true;
            }
        }
        assert!(event_stream, "expected an HTTP SSE response");
        response
    }

    async fn post(&self, body: Value, method: Option<&str>, name: Option<&str>) -> Response {
        let protocol_version = if matches!(
            method,
            Some("events/list" | "events/stream" | "server/discover")
        ) {
            PROTOCOL_VERSION
        } else {
            HTTP_PROTOCOL_VERSION
        };
        let mut request = self
            .client
            .post(&self.url)
            .header("content-type", "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .header("mcp-protocol-version", protocol_version);
        if let Some(session_id) = &self.session_id {
            request = request.header("mcp-session-id", session_id);
        }
        if let Some(method) = method {
            request = request.header("mcp-method", method);
        }
        if let Some(name) = name {
            request = request.header("mcp-name", name);
        }
        request
            .json(&body)
            .send()
            .await
            .expect("POST raw MCP request")
    }
}

fn set_small_receive_buffer(stream: &TcpStream) {
    let receive_buffer_bytes: libc::c_int = 1_024;
    // SAFETY: stream owns a valid socket descriptor and the value/length match
    // the SO_RCVBUF setsockopt argument type.
    let result = unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&receive_buffer_bytes as *const libc::c_int).cast(),
            std::mem::size_of_val(&receive_buffer_bytes) as libc::socklen_t,
        )
    };
    assert_eq!(result, 0, "set small HTTP receive buffer");
}

async fn wait_for_http_watch_status(
    client: &mut HttpClient,
    watch_id: &str,
    expected_state: Option<&str>,
    expected_stream_active: bool,
    timeout: Duration,
) -> Value {
    try_wait_for_http_watch_status(
        client,
        watch_id,
        expected_state,
        expected_stream_active,
        timeout,
    )
    .await
    .unwrap_or_else(|| {
        panic!(
            "watch {watch_id} did not reach state {expected_state:?} with stream-active={expected_stream_active}"
        )
    })
}

async fn try_wait_for_http_watch_status(
    client: &mut HttpClient,
    watch_id: &str,
    expected_state: Option<&str>,
    expected_stream_active: bool,
    timeout: Duration,
) -> Option<Value> {
    tokio::time::timeout(timeout, async {
        loop {
            let response = client
                .call_tool(
                    "pr_merge_watch",
                    json!({"action":"status","watch_id":watch_id}),
                )
                .await;
            assert!(!is_tool_error(&response), "{response}");
            let record = watch_record(&response);
            let state_matches = expected_state.is_none_or(|state| record["state"] == state);
            if state_matches && record["events_stream_active"] == expected_stream_active {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .ok()
}

async fn http_response_json(mut response: Response) -> Value {
    let is_event_stream = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));
    if is_event_stream {
        next_sse_json(&mut response, &mut String::new())
            .await
            .expect("JSON-RPC response in SSE body")
    } else {
        response.json().await.expect("JSON MCP HTTP response")
    }
}

async fn next_sse_json(response: &mut Response, buffer: &mut String) -> Option<Value> {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            *buffer = buffer.replace("\r\n", "\n");
            if let Some(boundary) = buffer.find("\n\n") {
                let frame = buffer[..boundary].to_owned();
                buffer.drain(..boundary + 2);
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
            let chunk = response.chunk().await.expect("read HTTP event stream");
            let chunk = chunk?;
            buffer.push_str(std::str::from_utf8(&chunk).expect("UTF-8 SSE frame"));
        }
    })
    .await
    .expect("timed out waiting for an SSE frame")
}

async fn wait_for_sse_method(
    response: &mut Response,
    buffer: &mut String,
    method: &str,
    subscription_id: &Value,
) -> Value {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let Some(message) = next_sse_json(response, buffer).await else {
                panic!(
                    "HTTP SSE ended while waiting for {method} on subscription {subscription_id}"
                );
            };
            if message.get("id") == Some(subscription_id) {
                panic!("HTTP stream request returned before its notification: {message}");
            }
            if message["method"] == method
                && message["params"]["_meta"][SUBSCRIPTION_ID] == *subscription_id
            {
                return message;
            }
        }
    })
    .await
    .expect("timed out waiting for the correlated HTTP event notification")
}

async fn reconnect_http_stream(
    client: &HttpClient,
    watch_id: &str,
    request_id: u64,
) -> (Response, String, Value) {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let params = with_modern_meta(stream_params(watch_id, json!({"heartbeatMs":1_000})));
            let mut response = client
                .post(
                    json!({
                        "jsonrpc":"2.0",
                        "id":request_id,
                        "method":"events/stream",
                        "params":params
                    }),
                    Some("events/stream"),
                    Some(EVENT_NAME),
                )
                .await;
            assert!(
                response.status().is_success(),
                "HTTP status {}",
                response.status()
            );
            let is_event_stream = response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("text/event-stream"));
            if !is_event_stream {
                let error: Value = response.json().await.expect("HTTP MCP error response");
                assert_eq!(error["id"], json!(request_id), "{error}");
                assert_eq!(error["error"]["code"], -32024, "{error}");
                tokio::time::sleep(Duration::from_millis(40)).await;
                continue;
            }
            let mut buffer = String::new();
            let response_message = next_sse_json(&mut response, &mut buffer)
                .await
                .expect("event stream response frame");
            if response_message["method"] == "notifications/events/active"
                && response_message["params"]["_meta"][SUBSCRIPTION_ID] == json!(request_id)
            {
                return (response, buffer, response_message);
            }
            assert_eq!(
                response_message["id"],
                json!(request_id),
                "unexpected HTTP stream response: {response_message}"
            );
            assert_eq!(
                response_message["error"]["code"], -32024,
                "unexpected HTTP stream error: {response_message}"
            );
            drop(response);
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("aborted HTTP stream did not release its watch lease")
}

async fn assert_no_sse_event(
    response: &mut Response,
    buffer: &mut String,
    subscription_id: Value,
    duration: Duration,
) {
    let waiting = wait_for_sse_method(
        response,
        buffer,
        "notifications/events/event",
        &subscription_id,
    );
    assert!(
        tokio::time::timeout(duration, waiting).await.is_err(),
        "unexpected event routed to HTTP subscription {subscription_id}"
    );
}

// Requirement: (GHMCP-013) | specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events
// Watch cancellation and TTL expiry release leases even while outbound notifications are backpressured by an unread HTTP response.
// Scenario: (GHMCP-013-v) | specs/github-mcp/spec.md#scenario-slow-http-event-receivers-release-terminal-stream-leases
// After a slow HTTP Events receiver backpressures active/event/heartbeat delivery, cancellation or expiry keeps status active during the bounded terminal attempt and then releases the lease without draining the body.
// Proves: The production loopback HTTP binary interrupts blocked notifications on watch lifecycle cancellation, bounds terminal delivery, and reports the actual lease transition through its ordinary control API.
// Flow: Launch the HTTP binary and two clients, register already-merged watches, open raw SSE POSTs with a small receive buffer and three-megabyte valid request IDs, leave both bodies unread until notifications backpressure, then cancel one watch and expire the other; assert the lease remains active briefly during terminal delivery and becomes inactive within 1.5 seconds, close sockets, and stop the process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_backpressure_releases_terminal_stream_leases() {
    let fixture = Fixture::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let bind = address.to_string();
    let mut process = fixture.command(&["--bind", &bind]);
    process.stdin(Stdio::null()).stdout(Stdio::null());
    let mut server = process.spawn().expect("spawn production HTTP server");
    wait_for_http_server(address).await;
    let url = format!("http://{address}/mcp");
    let mut cancel_client = HttpClient::connect(url.clone()).await;
    let mut expiry_client = HttpClient::connect(url).await;
    fixture.mark_merged(71);
    fixture.mark_merged(72);

    let created = cancel_client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"owner/repo","pr":71,"ttl_seconds":30}),
        )
        .await;
    assert!(!is_tool_error(&created), "{created}");
    let cancel_watch_id = watch_record(&created)["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(watch_record(&created)["events_stream_active"], false);

    let expiring = expiry_client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"owner/repo","pr":72,"ttl_seconds":24}),
        )
        .await;
    assert!(!is_tool_error(&expiring), "{expiring}");
    let expiring_watch_id = watch_record(&expiring)["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let (cancel_merged, expiry_merged) = tokio::join!(
        wait_for_http_watch_status(
            &mut cancel_client,
            &cancel_watch_id,
            Some("merged"),
            false,
            Duration::from_secs(4),
        ),
        wait_for_http_watch_status(
            &mut expiry_client,
            &expiring_watch_id,
            Some("merged"),
            false,
            Duration::from_secs(4),
        ),
    );
    assert_eq!(cancel_merged["events_stream_active"], false);
    assert_eq!(expiry_merged["events_stream_active"], false);

    let cancel_id = "x".repeat(BACKPRESSURE_REQUEST_ID_BYTES);
    let expiry_id = "y".repeat(BACKPRESSURE_REQUEST_ID_BYTES);
    let (cancel_stream, expiry_stream) = tokio::join!(
        cancel_client.begin_unread_stream(&cancel_watch_id, &cancel_id),
        expiry_client.begin_unread_stream(&expiring_watch_id, &expiry_id),
    );
    let (cancel_active, expiry_active) = tokio::join!(
        wait_for_http_watch_status(
            &mut cancel_client,
            &cancel_watch_id,
            Some("merged"),
            true,
            Duration::from_secs(3),
        ),
        wait_for_http_watch_status(
            &mut expiry_client,
            &expiring_watch_id,
            Some("merged"),
            true,
            Duration::from_secs(3),
        ),
    );
    assert_eq!(cancel_active["events_stream_active"], true);
    assert_eq!(expiry_active["events_stream_active"], true);

    // The active handshake is consumed by the HTTP route; the cached event and
    // one-second beats fill the 16-message OneShotSSE transport queue while neither body is read.
    tokio::time::sleep(Duration::from_secs(17)).await;
    let (before_cancel, before_expiry) = tokio::join!(
        wait_for_http_watch_status(
            &mut cancel_client,
            &cancel_watch_id,
            Some("merged"),
            true,
            Duration::from_secs(1),
        ),
        wait_for_http_watch_status(
            &mut expiry_client,
            &expiring_watch_id,
            Some("merged"),
            true,
            Duration::from_secs(1),
        ),
    );
    assert_eq!(before_cancel["events_stream_active"], true);
    assert_eq!(before_expiry["events_stream_active"], true);

    let cancel_case = async {
        let cancelled = cancel_client
            .call_tool(
                "pr_merge_watch",
                json!({"action":"cancel","watch_id":cancel_watch_id}),
            )
            .await;
        assert!(!is_tool_error(&cancelled), "{cancelled}");
        let cancelled_record = watch_record(&cancelled);
        assert_eq!(cancelled_record["state"], "cancelled");
        assert!(cancelled_record["events_stream_active"].is_boolean());
        tokio::time::sleep(Duration::from_millis(200)).await;
        let terminal_pending = wait_for_http_watch_status(
            &mut cancel_client,
            &cancel_watch_id,
            Some("cancelled"),
            true,
            Duration::from_millis(300),
        )
        .await;
        assert_eq!(terminal_pending["events_stream_active"], true);
        try_wait_for_http_watch_status(
            &mut cancel_client,
            &cancel_watch_id,
            Some("cancelled"),
            false,
            Duration::from_millis(1_500),
        )
        .await
    };
    let expiry_case = async {
        let terminal_pending = wait_for_http_watch_status(
            &mut expiry_client,
            &expiring_watch_id,
            Some("expired"),
            true,
            Duration::from_secs(8),
        )
        .await;
        assert_eq!(terminal_pending["events_stream_active"], true);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let still_pending = wait_for_http_watch_status(
            &mut expiry_client,
            &expiring_watch_id,
            Some("expired"),
            true,
            Duration::from_millis(300),
        )
        .await;
        assert_eq!(still_pending["events_stream_active"], true);
        try_wait_for_http_watch_status(
            &mut expiry_client,
            &expiring_watch_id,
            Some("expired"),
            false,
            Duration::from_millis(1_500),
        )
        .await
    };
    let (cancel_released, expiry_released) = tokio::join!(cancel_case, expiry_case);
    assert!(
        cancel_released.is_some() && expiry_released.is_some(),
        "terminal stream leases did not both release in 1.5 seconds (cancel: {}, expiry: {})",
        cancel_released.is_some(),
        expiry_released.is_some()
    );

    drop(cancel_stream);
    drop(expiry_stream);
    let pid = server.id().expect("HTTP server pid");
    // SAFETY: SIGINT is sent only to this test's production server process.
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) }, 0);
    let status = tokio::time::timeout(Duration::from_secs(4), server.wait())
        .await
        .expect("HTTP server should drain unread event streams")
        .unwrap();
    assert!(status.success(), "HTTP server exited with {status}");
}

// Requirement: (GHMCP-013) | specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events
// Streamable HTTP routes each modern Events POST through its own peer and drains active streams on graceful shutdown.
// Scenario: (GHMCP-013-r) | specs/github-mcp/spec.md#scenario-modern-http-streams-use-per-request-notification-routing
// Two named modern POST/SSE streams receive only their own watch's active/event notifications, and dropping one request leaves the other usable.
// Scenario: (GHMCP-013-t) | specs/github-mcp/spec.md#scenario-http-shutdown-cancels-streams-before-drain
// Graceful HTTP shutdown cancels long-lived event handlers before draining and exits without orphaned watch jobs.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// Production HTTP sessions close cleanly when SIGINT interrupts an active event stream.
// Scenario: (TRANS-002-c) | specs/transport/spec.md#scenario-ctrl-c-shuts-the-server-down-gracefully
// SIGINT closes the active SSE response and the server exits successfully.
// Proves: The production loopback HTTP adapter routes SEP-3415 notifications to their originating POST/SSE responses, releases an aborted request lease, and on shutdown with a pending watch, active stream, and blocked fake-gh child closes the SSE response, stops the child, then drains cleanly.
// Flow: Launch the real HTTP binary with a marker-controlled fake gh, exercise two isolated merge streams and reconnect one with a fresh null cursor, drop the already-merged stream, create a blocked pending watch and active stream, send SIGINT, assert SSE closure and child exit before the server exits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modern_http_streams_are_isolated_abortable_and_shutdown_cleanly() {
    let fixture = Fixture::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let bind = address.to_string();
    let mut process = fixture.command_with_timeout(&["--bind", &bind], 30);
    process.stdin(Stdio::null()).stdout(Stdio::null());
    let mut server = process.spawn().expect("spawn production HTTP server");
    wait_for_http_server(address).await;
    let mut client = HttpClient::connect(format!("http://{address}/mcp")).await;

    let discover = client.request("server/discover", json!({}), true).await;
    assert!(discover.get("error").is_none(), "{discover}");
    assert_eq!(
        discover["result"]["capabilities"]["extensions"][EVENTS_EXTENSION],
        json!({})
    );
    let catalog = client.request("events/list", json!({}), true).await;
    assert_eq!(catalog["result"]["events"][0]["name"], EVENT_NAME);

    let first = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"owner/repo","pr":42,"ttl_seconds":30}),
        )
        .await;
    let second = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"owner/repo","pr":43,"ttl_seconds":30}),
        )
        .await;
    let first_watch = watch_record(&first)["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let second_watch = watch_record(&second)["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    fixture.wait_for_calls(2).await;

    let first_id = json!(701);
    let second_id = json!(702);
    let mut first_response = client.begin_stream(&first_watch, 701).await;
    let mut first_buffer = String::new();
    let active_first = wait_for_sse_method(
        &mut first_response,
        &mut first_buffer,
        "notifications/events/active",
        &first_id,
    )
    .await;
    assert_eq!(active_first["params"]["cursor"], Value::Null);
    assert_eq!(active_first["params"]["_meta"][SUBSCRIPTION_ID], first_id);

    let mut second_response = client.begin_stream(&second_watch, 702).await;
    let mut second_buffer = String::new();
    let active_second = wait_for_sse_method(
        &mut second_response,
        &mut second_buffer,
        "notifications/events/active",
        &second_id,
    )
    .await;
    assert_eq!(active_second["params"]["cursor"], Value::Null);
    assert_eq!(active_second["params"]["_meta"][SUBSCRIPTION_ID], second_id);

    fixture.mark_merged(42);
    let first_event = wait_for_sse_method(
        &mut first_response,
        &mut first_buffer,
        "notifications/events/event",
        &first_id,
    )
    .await;
    assert_eq!(first_event["params"]["data"]["pr_number"], 42);
    assert_eq!(first_event["params"]["cursor"], Value::Null);
    assert_eq!(
        first_event["params"]["eventId"],
        "github.com/owner/repo:42:2020-01-02T03:04:05Z"
    );
    assert_eq!(first_event["params"]["_meta"][SUBSCRIPTION_ID], first_id);
    assert_no_sse_event(
        &mut second_response,
        &mut second_buffer,
        second_id.clone(),
        Duration::from_millis(1_200),
    )
    .await;

    let first_heartbeat = wait_for_sse_method(
        &mut first_response,
        &mut first_buffer,
        "notifications/events/heartbeat",
        &first_id,
    )
    .await;
    assert_eq!(first_heartbeat["params"]["cursor"], Value::Null);

    let status = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"status","watch_id":first_watch}),
        )
        .await;
    assert_eq!(watch_record(&status)["state"], "merged");

    drop(first_response);
    let released = wait_for_http_watch_status(
        &mut client,
        &first_watch,
        Some("merged"),
        false,
        Duration::from_secs(3),
    )
    .await;
    assert_eq!(released["events_stream_active"], false);

    let (mut resumed_response, mut resumed_buffer, resumed_active) =
        reconnect_http_stream(&client, &first_watch, 703).await;
    assert_eq!(resumed_active["params"]["cursor"], Value::Null);
    assert_eq!(
        resumed_active["params"]["_meta"][SUBSCRIPTION_ID],
        json!(703)
    );
    assert_no_sse_event(
        &mut resumed_response,
        &mut resumed_buffer,
        json!(703),
        Duration::from_millis(300),
    )
    .await;
    drop(resumed_response);

    fixture.mark_merged(43);
    let second_event = wait_for_sse_method(
        &mut second_response,
        &mut second_buffer,
        "notifications/events/event",
        &second_id,
    )
    .await;
    assert_eq!(second_event["params"]["data"]["pr_number"], 43);
    assert_eq!(second_event["params"]["_meta"][SUBSCRIPTION_ID], second_id);

    drop(second_response);

    fixture.block_pr(44);
    let calls_before_pending = fixture.call_count();
    let pending = client
        .call_tool(
            "pr_merge_watch",
            json!({"action":"create","repo":"owner/repo","pr":44,"ttl_seconds":30}),
        )
        .await;
    assert!(!is_tool_error(&pending), "{pending}");
    let pending = watch_record(&pending);
    let pending_watch_id = pending["watch_id"].as_str().unwrap().to_owned();
    assert_eq!(pending["state"], "watching");
    assert_eq!(pending["last_checked_at"], Value::Null);
    fixture.wait_for_calls(calls_before_pending + 1).await;
    let native_pid = wait_for_recorded_child_pid(&fixture.pid_file).await;
    assert_child_running(native_pid);

    let shutdown_request_id = 704;
    let mut shutdown_response = client
        .begin_stream(&pending_watch_id, shutdown_request_id)
        .await;
    let mut shutdown_buffer = String::new();
    let active_shutdown = wait_for_sse_method(
        &mut shutdown_response,
        &mut shutdown_buffer,
        "notifications/events/active",
        &json!(shutdown_request_id),
    )
    .await;
    assert_eq!(
        active_shutdown["params"]["_meta"][SUBSCRIPTION_ID],
        json!(shutdown_request_id)
    );
    let pending_status = wait_for_http_watch_status(
        &mut client,
        &pending_watch_id,
        Some("watching"),
        true,
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(pending_status["last_checked_at"], Value::Null);
    assert_eq!(fixture.call_count(), calls_before_pending + 1);

    // Keep the pending poller and its active SSE request alive as SIGINT begins the drain.
    let pid = server.id().expect("HTTP server pid");
    // SAFETY: SIGINT is sent only to this test's production server process.
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) }, 0);
    let response_closed = tokio::time::timeout(Duration::from_secs(2), async {
        while next_sse_json(&mut shutdown_response, &mut shutdown_buffer)
            .await
            .is_some()
        {}
    })
    .await;
    assert!(response_closed.is_ok(), "HTTP SSE must drain on shutdown");
    wait_for_child_exit(native_pid).await;
    assert_eq!(fixture.call_count(), calls_before_pending + 1);
    let status = tokio::time::timeout(Duration::from_secs(4), server.wait())
        .await
        .expect("HTTP server should drain long-lived event streams")
        .unwrap();
    assert!(status.success(), "HTTP server exited with {status}");
}

async fn wait_for_http_server(address: std::net::SocketAddr) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(stream) = TcpStream::connect(address).await {
                drop(stream);
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("HTTP server did not bind its loopback socket");
}
