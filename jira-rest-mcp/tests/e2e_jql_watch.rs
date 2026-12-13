//! Production Jira watch behavior through RMCP clients and the real daemon.
#![cfg(unix)]

#[path = "support/jql_fixture.rs"]
mod jql_fixture;
#[path = "../../cmd-mcp/tests/support/mcp_sdk.rs"]
mod mcp_client;

use jql_fixture::{API_TOKEN, Issue, JqlFixture, companion_path};
use rmcp as mcp_sdk;
use rmcp::{
    handler::client::ClientHandler,
    model::{
        CallToolRequestParams, CallToolResult, ClientConfig, ClientRequest, CustomNotification,
        CustomRequest, NotificationMetaObject, ServerResult,
    },
    service::{NotificationContext, RequestHandle, RoleClient, RunningService, ServiceExt},
    transport::StreamableHttpClientTransport,
};
use serde_json::{Value, json};
use std::{future::Future, process::Stdio, time::Duration};
use tokio::{
    process::{Child, Command},
    sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
};

const EVENT_NAME: &str = "jira.issue.matched";
const EVENTS_EXTENSION: &str = "io.modelcontextprotocol/events";
const PROTOCOL_VERSION: &str = "2026-07-28";
const SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";
const WAIT: Duration = Duration::from_secs(12);

#[derive(Clone)]
struct EventClient {
    notifications: UnboundedSender<ReceivedNotification>,
}

#[derive(Debug)]
struct ReceivedNotification {
    method: String,
    params: Value,
    subscription_id: Option<Value>,
}

impl ClientHandler for EventClient {
    fn get_info(&self) -> ClientConfig {
        let mut info = serde_json::to_value(ClientConfig::default())
            .expect("RMCP client information serializes");
        info["protocolVersion"] = json!(PROTOCOL_VERSION);
        info["capabilities"]["extensions"] = json!({EVENTS_EXTENSION:{}});
        serde_json::from_value(info).expect("Events capability is valid client information")
    }

    fn on_custom_notification(
        &self,
        notification: CustomNotification,
        context: NotificationContext<RoleClient>,
    ) -> impl Future<Output = ()> + Send + '_ {
        let params = notification.params.unwrap_or_else(|| json!({}));
        let subscription_id = context
            .extensions
            .get::<NotificationMetaObject>()
            .and_then(|meta| meta.subscription_id())
            .map(|id| serde_json::to_value(id).expect("subscription ID serializes"));
        let _ = self.notifications.send(ReceivedNotification {
            method: notification.method,
            params,
            subscription_id,
        });
        std::future::ready(())
    }
}

type Client = RunningService<RoleClient, EventClient>;

fn client() -> (EventClient, UnboundedReceiver<ReceivedNotification>) {
    let (notifications, receiver) = mpsc::unbounded_channel();
    (EventClient { notifications }, receiver)
}

fn opted_in(mut params: Value) -> Value {
    params
        .as_object_mut()
        .expect("custom request parameters are an object")
        .insert(
            "_meta".into(),
            json!({
                // Modern discovery and Events requests use the same protocol version.
                "io.modelcontextprotocol/protocolVersion":PROTOCOL_VERSION,
                "io.modelcontextprotocol/clientInfo":{"name":"jira-jql-watch-e2e","version":"1"},
                "io.modelcontextprotocol/clientCapabilities":{"extensions":{EVENTS_EXTENSION:{}}}
            }),
        );
    params
}

async fn send_custom(client: &Client, method: &str, params: Value) -> RequestHandle<RoleClient> {
    tokio::time::timeout(
        WAIT,
        client.peer().send_cancellable_request(
            ClientRequest::CustomRequest(CustomRequest::new(
                method.to_owned(),
                Some(opted_in(params)),
            )),
            Default::default(),
        ),
    )
    .await
    .expect("custom MCP request was sent")
    .expect("custom MCP request transport is available")
}

async fn custom_call(client: &Client, method: &str, params: Value) -> Value {
    match send_custom(client, method, params)
        .await
        .await_response()
        .await
        .expect("custom MCP response was received")
    {
        ServerResult::CustomResult(result) => result.0,
        ServerResult::DiscoverResult(result) => {
            serde_json::to_value(result).expect("typed discovery response serializes")
        }
        other => panic!("unexpected custom MCP response: {other:?}"),
    }
}

async fn open_events(client: &Client, watch_id: &str) -> RequestHandle<RoleClient> {
    send_custom(
        client,
        "events/stream",
        json!({"name":EVENT_NAME,"arguments":{"watch_id":watch_id}}),
    )
    .await
}

async fn cancel_events(handle: RequestHandle<RoleClient>) {
    handle
        .cancel(Some("end test subscription".into()))
        .await
        .expect("Events request cancellation was sent");
}

async fn next_notification(
    receiver: &mut UnboundedReceiver<ReceivedNotification>,
    method: &str,
) -> ReceivedNotification {
    tokio::time::timeout(WAIT, async {
        loop {
            let notification = receiver
                .recv()
                .await
                .expect("notification channel remains open");
            if notification.method == method {
                return notification;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {method}"))
}

async fn assert_no_event(
    receiver: &mut UnboundedReceiver<ReceivedNotification>,
    duration: Duration,
) {
    if let Ok(notification) = tokio::time::timeout(duration, receiver.recv()).await {
        panic!("unexpected notification during no-event window: {notification:?}");
    }
}

fn tool_text(result: &CallToolResult) -> &str {
    result
        .content
        .first()
        .and_then(|content| content.as_text())
        .unwrap_or_else(|| panic!("tool result did not contain text: {result:?}"))
        .text
        .as_str()
}

fn tool_value(result: &CallToolResult) -> Value {
    serde_json::from_str(tool_text(result)).expect("Jira watch tool returns JSON text")
}

fn received_notification(message: &Value) -> ReceivedNotification {
    let params = message["params"].clone();
    ReceivedNotification {
        method: message["method"]
            .as_str()
            .expect("MCP notification method")
            .to_owned(),
        subscription_id: params["_meta"]
            .get(SUBSCRIPTION_ID)
            .filter(|value| !value.is_null())
            .cloned(),
        params,
    }
}

async fn watch_raw(client: &Client, arguments: Value) -> anyhow::Result<CallToolResult> {
    let arguments = arguments
        .as_object()
        .expect("watch arguments are an object")
        .clone();
    Ok(client
        .peer()
        .call_tool(CallToolRequestParams::new("jira_jql_watch").with_arguments(arguments))
        .await?)
}

async fn watch(client: &Client, arguments: Value) -> Value {
    let result = watch_raw(client, arguments)
        .await
        .expect("Jira watch tool request succeeded");
    assert_ne!(
        result.is_error,
        Some(true),
        "Jira watch tool failed: {result:?}"
    );
    tool_value(&result)
}

async fn create_watch(client: &Client, jql: &str) -> Value {
    watch(client, json!({"action":"create","jql":jql})).await
}

async fn status(client: &Client, watch_id: &str) -> Value {
    watch(client, json!({"action":"status","watch_id":watch_id})).await
}

async fn wait_for_status(
    client: &Client,
    watch_id: &str,
    expected: impl Fn(&Value) -> bool,
) -> Value {
    let mut last = Value::Null;
    tokio::time::timeout(WAIT, async {
        loop {
            last = status(client, watch_id).await;
            if expected(&last) {
                return last.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("watch {watch_id} did not reach expected status: {last}"))
}

async fn wait_for_requests(fixture: &JqlFixture, jql: &str, expected: usize) {
    tokio::time::timeout(WAIT, async {
        while fixture.request_count(jql) < expected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Jira poll reached the expected request count");
}

fn issues(count: usize) -> Vec<Issue> {
    (1..=count)
        .map(|number| {
            Issue::new(
                number.to_string(),
                format!("JQL-{number}"),
                format!("Fixture issue {number}"),
            )
        })
        .collect()
}

fn response_page_with_redaction_collision(
    start_at: usize,
    total: usize,
    issues: &[Issue],
) -> Value {
    json!({
        "startAt":start_at,
        "maxResults":100,
        "total":total,
        "issues":issues.iter().map(|issue| json!({
            "id":issue.id,
            "key":issue.key,
            "fields":{"summary":issue.summary}
        })).collect::<Vec<_>>(),
        "redactionProbe":{
            (format!("prefix-{API_TOKEN}-suffix")):"collision-private-value",
            "prefix-[REDACTED]-suffix":"existing-redacted-value"
        }
    })
}

fn assert_event_payload(event: &ReceivedNotification, watch_id: &str, issue: &Issue) {
    let params = &event.params;
    assert_eq!(params["name"], EVENT_NAME);
    assert_eq!(params["data"]["watch_id"], watch_id);
    assert_eq!(
        params["data"]["issue"],
        json!({"id":issue.id,"key":issue.key,"summary":issue.summary})
    );
    assert!(params["data"]["matched_at"].is_string());
    assert_eq!(params["timestamp"], params["data"]["matched_at"]);
    assert!(!params["eventId"].as_str().unwrap_or_default().is_empty());
}

fn assert_event(
    event: &ReceivedNotification,
    watch_id: &str,
    issue: &Issue,
    subscription_id: &Value,
) {
    assert_event_payload(event, watch_id, issue);
    assert_eq!(event.subscription_id.as_ref(), Some(subscription_id));
}

async fn connect_http(uri: &str) -> (Client, UnboundedReceiver<ReceivedNotification>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let (handler, notifications) = client();
            if let Ok(service) = handler
                .serve(StreamableHttpClientTransport::from_uri(uri.to_owned()))
                .await
            {
                return (service, notifications);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("Jira Streamable HTTP server became available")
}

async fn start_stdio(
    fixture: &JqlFixture,
    poll_seconds: u64,
) -> (Client, UnboundedReceiver<ReceivedNotification>) {
    let (handler, notifications) = client();
    let service = mcp_client::stdio(fixture.command(poll_seconds, 5), handler)
        .await
        .expect("start Jira stdio client");
    (service, notifications)
}

#[tokio::test]
async fn codemode_preserves_watch_events() {
    let fixture = JqlFixture::start().await;
    let jql = "project = CODEMODE";
    fixture.set_matches(jql, vec![]);
    let (handler, mut notifications) = client();
    let mut command = fixture.command(1, 5);
    command.args(["--tool-mode", "codemode"]);
    let service = mcp_client::stdio(command, handler).await.unwrap();
    let discovery = custom_call(&service, "server/discover", json!({})).await;
    assert_eq!(
        discovery["capabilities"]["extensions"][EVENTS_EXTENSION],
        json!({})
    );
    let catalog = custom_call(&service, "events/list", json!({})).await;
    assert_eq!(catalog["events"][0]["name"], EVENT_NAME);
    let created = create_watch(&service, jql).await;
    let watch_id = created["watch_id"].as_str().unwrap();
    let stream = open_events(&service, watch_id).await;
    let active = next_notification(&mut notifications, "notifications/events/active").await;
    let subscription = active.subscription_id.unwrap();
    let issue = Issue::new("106", "JQL-106", "newly matched");
    fixture.set_matches(jql, vec![issue.clone()]);
    let event = next_notification(&mut notifications, "notifications/events/event").await;
    assert_event(&event, watch_id, &issue, &subscription);
    cancel_events(stream).await;
}

fn start_http_server(fixture: &JqlFixture, poll_seconds: u64) -> (Child, String) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let bind = listener.local_addr().unwrap().to_string();
    drop(listener);
    let mut command = fixture.command(poll_seconds, 5);
    command
        .args(["--bind", &bind])
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let child = command.spawn().expect("spawn production Jira HTTP daemon");
    (child, format!("http://{bind}/mcp"))
}

const HTTP_PROTOCOL_VERSION: &str = "2025-11-25";

struct RawHttpSession {
    client: reqwest::Client,
    uri: String,
    session_id: String,
    next_id: u64,
}

impl RawHttpSession {
    async fn connect(uri: &str) -> Self {
        let client = reqwest::Client::builder()
            .http1_only()
            .pool_max_idle_per_host(4)
            .build()
            .expect("build Jira raw HTTP client");
        let mut response = client
            .post(uri)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", HTTP_PROTOCOL_VERSION)
            .header("mcp-method", "initialize")
            .json(&json!({
                "jsonrpc":"2.0",
                "id":1,
                "method":"initialize",
                "params":{
                    "protocolVersion":HTTP_PROTOCOL_VERSION,
                    "capabilities":{"extensions":{EVENTS_EXTENSION:{}}},
                    "clientInfo":{"name":"jira-jql-watch-http-e2e","version":"1"}
                }
            }))
            .send()
            .await
            .expect("POST Jira initialize");
        assert!(response.status().is_success(), "{}", response.status());
        let session_id = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .expect("Jira initialize returns a session ID")
            .to_owned();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let initialize = if content_type.starts_with("text/event-stream") {
            next_sse_json(&mut response, &mut String::new()).await
        } else {
            response.json().await.expect("decode initialize response")
        };
        assert!(initialize.get("error").is_none(), "{initialize}");
        assert_eq!(
            initialize["result"]["protocolVersion"],
            HTTP_PROTOCOL_VERSION
        );
        assert_eq!(
            initialize["result"]["capabilities"]["extensions"][EVENTS_EXTENSION],
            json!({})
        );

        let session = Self {
            client,
            uri: uri.to_owned(),
            session_id,
            next_id: 2,
        };
        session.notify("notifications/initialized", json!({})).await;
        session
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = json!(self.next_id);
        self.next_id += 1;
        let response = self
            .post(
                json!({
                    "jsonrpc":"2.0",
                    "id":id,
                    "method":method,
                    "params":opted_in(params)
                }),
                method,
            )
            .await;
        http_response_json(response).await
    }

    async fn begin_stream(&mut self, watch_id: &str) -> (Value, reqwest::Response) {
        let id = json!(self.next_id);
        self.next_id += 1;
        let params = opted_in(json!({
            "name":EVENT_NAME,
            "arguments":{"watch_id":watch_id}
        }));
        let response = self
            .post(
                json!({
                    "jsonrpc":"2.0",
                    "id":id,
                    "method":"events/stream",
                    "params":params
                }),
                "events/stream",
            )
            .await;
        assert!(response.status().is_success(), "{}", response.status());
        assert!(
            response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("text/event-stream")),
            "events/stream must return this request's SSE response: {:?}",
            response.headers()
        );
        (id, response)
    }

    async fn notify(&self, method: &str, params: Value) {
        let response = self
            .post(
                json!({"jsonrpc":"2.0","method":method,"params":params}),
                method,
            )
            .await;
        assert!(response.status().is_success(), "{}", response.status());
    }

    async fn post(&self, body: Value, method: &str) -> reqwest::Response {
        let protocol_version =
            if matches!(method, "events/list" | "events/stream" | "server/discover") {
                PROTOCOL_VERSION
            } else {
                HTTP_PROTOCOL_VERSION
            };
        let mut request = self
            .client
            .post(&self.uri)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", protocol_version)
            .header("mcp-session-id", &self.session_id)
            .header("mcp-method", method);
        if method == "events/stream" {
            request = request.header("mcp-name", EVENT_NAME);
        }
        request
            .json(&body)
            .send()
            .await
            .unwrap_or_else(|error| panic!("POST Jira {method}: {error}"))
    }

    async fn close(self) {
        let response = self
            .client
            .delete(&self.uri)
            .header("mcp-session-id", self.session_id)
            .send()
            .await
            .expect("DELETE Jira HTTP session");
        assert!(response.status().is_success(), "{}", response.status());
    }
}

async fn http_response_json(mut response: reqwest::Response) -> Value {
    let is_event_stream = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));
    if is_event_stream {
        next_sse_json(&mut response, &mut String::new()).await
    } else {
        response
            .json()
            .await
            .expect("decode Jira HTTP MCP response")
    }
}

fn take_sse_json(buffer: &mut String) -> Option<Value> {
    let (end, delimiter_len) = buffer
        .find("\r\n\r\n")
        .map(|end| (end, 4))
        .or_else(|| buffer.find("\n\n").map(|end| (end, 2)))?;
    let message = buffer[..end].replace("\r\n", "\n");
    buffer.drain(..end + delimiter_len);
    message.lines().find_map(|line| {
        line.strip_prefix("data:")
            .map(str::trim_start)
            .filter(|data| !data.is_empty())
            .map(|data| serde_json::from_str(data).expect("decode SSE JSON-RPC message"))
    })
}

async fn next_sse_json(response: &mut reqwest::Response, buffer: &mut String) -> Value {
    loop {
        if let Some(message) = take_sse_json(buffer) {
            return message;
        }
        let chunk = tokio::time::timeout(WAIT, response.chunk())
            .await
            .unwrap_or_else(|_| {
                panic!("Jira POST/SSE response message timed out; buffered: {buffer:?}")
            })
            .expect("read Jira SSE response")
            .expect("Jira SSE response remains open");
        buffer.push_str(std::str::from_utf8(&chunk).expect("Jira SSE is UTF-8"));
    }
}

async fn active_http_stream(
    session: &mut RawHttpSession,
    watch_id: &str,
) -> (Value, reqwest::Response, String) {
    let (subscription_id, mut response) = session.begin_stream(watch_id).await;
    let mut buffer = String::new();
    let active = next_sse_json(&mut response, &mut buffer).await;
    assert_eq!(active["method"], "notifications/events/active");
    assert_eq!(active["params"]["_meta"][SUBSCRIPTION_ID], subscription_id);
    (subscription_id, response, buffer)
}

fn send_sigint(child: &Child) {
    let pid = child.id().expect("Jira daemon process ID");
    // SAFETY: the signal targets only the production daemon spawned by this test.
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) }, 0);
}

async fn cancel_pending_replacement(
    service: &Client,
    fixture: &JqlFixture,
    jql: &str,
    replacement_id: &str,
    sibling_id: &str,
) {
    fixture.set_matches(
        jql,
        vec![
            Issue::new("20", "NEW-20", "edited baseline"),
            Issue::new("21", "NEW-21", "queued before cancel"),
        ],
    );
    let replacement_status = wait_for_status(service, replacement_id, |snapshot| {
        snapshot["pending_events"] == 1
    })
    .await;
    assert_eq!(replacement_status["seen_issue_ids"], 2);

    let cancelled = watch(
        service,
        json!({"action":"cancel","watch_id":replacement_id}),
    )
    .await;
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(cancelled["seen_issue_ids"], 0);
    assert_eq!(cancelled["pending_events"], 0);
    assert_eq!(status(service, sibling_id).await["state"], "watching");
    let requests_after_cancel = fixture.request_count(jql);
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    assert_eq!(fixture.request_count(jql), requests_after_cancel);
}

async fn assert_watch_schema(service: &Client) {
    let tools = service.peer().list_tools(Default::default()).await.unwrap();
    let tool = tools
        .tools
        .iter()
        .find(|tool| tool.name == "jira_jql_watch")
        .unwrap();
    let schema = serde_json::to_value(&tool.input_schema).unwrap();
    assert_eq!(schema["type"], "object");
    for keyword in ["oneOf", "anyOf", "allOf"] {
        assert!(schema.get(keyword).is_none(), "{schema}");
    }
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], json!(["action"]));
    assert_eq!(
        schema["properties"]["action"]["enum"],
        json!(["create", "replace", "status", "cancel"])
    );
    assert_eq!(schema["properties"].as_object().unwrap().len(), 3);
    for field in ["action", "jql", "watch_id"] {
        assert_eq!(schema["properties"][field]["type"], "string");
    }
    assert_eq!(schema["properties"]["jql"]["minLength"], 1);
    assert_eq!(schema["properties"]["jql"]["maxLength"], 8192);
    assert_eq!(schema["properties"]["watch_id"]["minLength"], 36);
    assert_eq!(schema["properties"]["watch_id"]["maxLength"], 36);
    for (field, phrases) in [
        (
            "jql",
            [
                "required for create and replace",
                "forbidden for status and cancel",
            ],
        ),
        (
            "watch_id",
            [
                "required for replace, status and cancel",
                "forbidden for create",
            ],
        ),
    ] {
        let description = schema["properties"][field]["description"].as_str().unwrap();
        for phrase in phrases {
            assert!(description.contains(phrase), "{description}");
        }
    }
}

// Requirement: (JIRA-008) | specs/jira/spec.md#requirement-jira-008-jql-watches-and-mcp-events
// Discovery advertises a compatible schema; watch controls fail closed and use startup-pinned Jira configuration.
// Scenario: (JIRA-008-a) | specs/jira/spec.md#scenario-request-validation-and-fixed-targeting
// Discovery provides a flat action schema; malformed controls fail without a search and valid queries use the fixed authenticated Jira search.
// Proves: production discovery exposes a compatible closed schema, while runtime rejects invalid controls and uses fixed search parameters.
// Flow: start the production stdio daemon and TLS Jira fixture, inspect tools/list, call invalid controls, create a quoted-JQL watch and inspect its redacted result and recorded GET, then verify an unconfigured daemon cannot search.
#[tokio::test]
async fn request_validation_and_fixed_targeting() {
    let fixture = JqlFixture::start().await;
    let jql = "project = \"JQL_PRIVATE_LITERAL_DO_NOT_ECHO\"";
    fixture.set_matches(jql, vec![Issue::new("17", "SAFE-17", API_TOKEN)]);
    let (handler, _) = client();
    let mut configured = mcp_client::stdio(fixture.command(1, 5), handler)
        .await
        .expect("start configured Jira stdio client");

    assert_watch_schema(&configured).await;

    for invalid in [
        json!({"action":"unknown","jql":"project = PRIVATE"}),
        json!({"action":"create","jql":"project = PRIVATE","extra":true}),
        json!({"action":"create"}),
        json!({"action":"replace","jql":"project = PRIVATE"}),
        json!({"action":"status","watch_id":"00000000-0000-0000-0000-000000000000","jql":"project = PRIVATE"}),
    ] {
        let result = watch_raw(&configured, invalid)
            .await
            .expect("invalid watch controls return an MCP error result");
        assert_eq!(result.is_error, Some(true), "{result:?}");
        assert!(
            tool_text(&result).contains("Invalid jira_jql_watch parameters"),
            "{result:?}"
        );
        assert!(!tool_text(&result).contains("PRIVATE"));
    }
    assert!(fixture.requests().is_empty(), "invalid inputs reached Jira");

    let created = create_watch(&configured, jql).await;
    assert_eq!(created["matches"].as_array().unwrap().len(), 1);
    assert_eq!(created["matches"][0]["summary"], "[REDACTED]");
    assert!(!created.to_string().contains(jql));
    let requests = fixture.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "GET");
    assert!(request.target.starts_with("/rest/api/2/search?"));
    assert_eq!(
        request.authorization.as_deref(),
        Some(format!("Bearer {API_TOKEN}").as_str())
    );
    assert_eq!(request.query.get("jql").map(String::as_str), Some(jql));
    assert_eq!(
        request.query.get("fields").map(String::as_str),
        Some("summary")
    );
    assert_eq!(
        request.query.get("maxResults").map(String::as_str),
        Some("100")
    );
    assert_eq!(request.query.get("startAt").map(String::as_str), Some("0"));
    assert_eq!(request.query.len(), 4);
    configured
        .close()
        .await
        .expect("close configured Jira stdio client");

    let mut command = Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
    command
        .args([
            "--openapi-url",
            fixture.openapi_url(),
            "--jql-poll-seconds",
            "1",
        ])
        .env_remove("JIRA_API_TOKEN")
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_jira-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let (handler, _) = client();
    let mut unconfigured = mcp_client::stdio(command, handler)
        .await
        .expect("start unconfigured Jira stdio client");
    let missing = watch_raw(
        &unconfigured,
        json!({"action":"create","jql":"project = SECRET"}),
    )
    .await
    .expect("valid control reaches the configured-tool check");
    assert_eq!(missing.is_error, Some(true), "{missing:?}");
    assert!(!tool_text(&missing).contains("project = SECRET"));
    assert_eq!(
        fixture.request_count("project = SECRET"),
        0,
        "unconfigured watch searched Jira"
    );
    unconfigured
        .close()
        .await
        .expect("close unconfigured Jira stdio client");
}

// Requirement: (JIRA-008) | specs/jira/spec.md#requirement-jira-008-jql-watches-and-mcp-events
// Complete paginated snapshots are independent baselines, and each watch lifetime deduplicates issue IDs.
// Scenario: (JIRA-008-b) | specs/jira/spec.md#scenario-initial-paginated-snapshot-and-independent-watches
// Identical queries return distinct watches with every expected compact match and no baseline event.
// Scenario: (JIRA-008-c) | specs/jira/spec.md#scenario-new-matches-and-lifetime-deduplication
// New matches emit once per watch; edits and leave/re-enter transitions do not redeliver a seen ID.
// Scenario: (JIRA-008-e) | specs/jira/spec.md#scenario-events-catalog-and-correlated-delivery
// Discovery and the event catalog advertise Jira Events with required typed nested issue fields; streamed matches carry request correlation.
// Proves: both independent watches return all 105 expected compact matches, the event catalog requires string-typed issue id/key/summary fields, and correlated streams emit their new match while suppressing edits and re-entry.
// Flow: launch the production Jira daemon through SDK stdio, issue modern typed server/discover and events/list requests, compare both complete compact baseline match sets with all fixture IDs/keys/summaries and validate nested issue schema types/required properties, verify page offsets, open two correlated event requests, add and inspect one match per request, then edit, remove and re-enter its ID while asserting no further event before cancelling both streams and closing the daemon.
#[tokio::test]
async fn paginated_baselines_new_matches_and_lifetime_deduplication() {
    let fixture = JqlFixture::start().await;
    let jql = "project = PAGED";
    let baseline = issues(105);
    fixture.set_matches(jql, baseline.clone());
    let (mut service, mut notifications) = start_stdio(&fixture, 1).await;

    let discovery = custom_call(&service, "server/discover", json!({})).await;
    assert_eq!(discovery["resultType"], "complete");
    assert_eq!(
        discovery["capabilities"]["extensions"][EVENTS_EXTENSION],
        json!({})
    );

    let first = create_watch(&service, jql).await;
    let second = create_watch(&service, jql).await;
    let expected_matches: Vec<_> = baseline
        .iter()
        .map(|issue| json!({"id":issue.id,"key":issue.key,"summary":issue.summary}))
        .collect();
    assert_eq!(first["matches"], json!(expected_matches));
    assert_eq!(second["matches"], first["matches"]);
    let first_id = first["watch_id"].as_str().unwrap();
    let second_id = second["watch_id"].as_str().unwrap();
    assert_ne!(first_id, second_id);

    let requests = fixture.requests();
    let offsets = requests
        .iter()
        .filter_map(|request| request.query.get("startAt"));
    assert!(offsets.clone().any(|offset| offset == "0"));
    assert!(offsets.filter(|offset| offset.as_str() == "100").count() >= 2);

    let catalog = custom_call(&service, "events/list", json!({})).await;
    assert_eq!(catalog["resultType"], "complete");
    assert_eq!(catalog["events"].as_array().unwrap().len(), 1);
    let descriptor = &catalog["events"][0];
    assert_eq!(descriptor["name"], EVENT_NAME);
    assert_eq!(descriptor["delivery"], json!(["push"]));
    assert_eq!(
        descriptor["inputSchema"]["properties"]["watch_id"]["format"],
        "uuid"
    );
    assert_eq!(
        descriptor["payloadSchema"]["required"],
        json!(["watch_id", "issue", "matched_at"])
    );
    let issue_schema = &descriptor["payloadSchema"]["properties"]["issue"];
    assert_eq!(issue_schema["type"], "object");
    assert_eq!(issue_schema["required"], json!(["id", "key", "summary"]));
    for property in ["id", "key", "summary"] {
        assert_eq!(issue_schema["properties"][property]["type"], "string");
    }

    let first_stream = open_events(&service, first_id).await;
    let first_active = next_notification(&mut notifications, "notifications/events/active").await;
    let second_stream = open_events(&service, second_id).await;
    let second_active = next_notification(&mut notifications, "notifications/events/active").await;
    let first_subscription = first_active
        .subscription_id
        .clone()
        .expect("Events active notification has SDK subscription metadata");
    let second_subscription = second_active
        .subscription_id
        .clone()
        .expect("Events active notification has SDK subscription metadata");
    assert_ne!(first_subscription, Value::Null, "{first_active:?}");
    assert_ne!(second_subscription, Value::Null, "{second_active:?}");
    assert_ne!(first_subscription, second_subscription);
    assert_no_event(&mut notifications, Duration::from_millis(150)).await;

    let entering = Issue::new("106", "JQL-106", "newly matched");
    let mut added = baseline.clone();
    added.push(entering.clone());
    fixture.set_matches(jql, added);
    let first_event = next_notification(&mut notifications, "notifications/events/event").await;
    let second_event = next_notification(&mut notifications, "notifications/events/event").await;
    assert_ne!(
        first_event.subscription_id.as_ref(),
        second_event.subscription_id.as_ref(),
        "each independent watch should emit its own event"
    );
    for event in [&first_event, &second_event] {
        if event.subscription_id.as_ref() == Some(&first_subscription) {
            assert_event(event, first_id, &entering, &first_subscription);
        } else {
            assert_eq!(event.subscription_id.as_ref(), Some(&second_subscription));
            assert_event(event, second_id, &entering, &second_subscription);
        }
    }

    let mut edited = vec![Issue::new("1", "JQL-1", "edited baseline")];
    edited.push(Issue::new("106", "JQL-106", "edited match"));
    let before = fixture.request_count(jql);
    fixture.set_matches(jql, edited.clone());
    wait_for_requests(&fixture, jql, before + 2).await;

    let before = fixture.request_count(jql);
    fixture.set_matches(jql, edited[..1].to_vec());
    wait_for_requests(&fixture, jql, before + 2).await;

    let before = fixture.request_count(jql);
    fixture.set_matches(jql, edited);
    wait_for_requests(&fixture, jql, before + 2).await;
    assert_no_event(&mut notifications, Duration::from_millis(100)).await;
    cancel_events(first_stream).await;
    cancel_events(second_stream).await;
    service.close().await.expect("close Jira stdio client");
}

// Requirement: (JIRA-008) | specs/jira/spec.md#requirement-jira-008-jql-watches-and-mcp-events
// Replacement is atomic and cancellation resets only the selected watch generation.
// Scenario: (JIRA-008-f) | specs/jira/spec.md#scenario-stream-disconnect-and-process-owned-lifecycle
// Explicit stdio cancellation releases only its Events lease and leaves the process-owned watch watching.
// Scenario: (JIRA-008-g) | specs/jira/spec.md#scenario-replacement-cancellation-and-fresh-baselines
// Failed replacement leaves the old watch active; success terminates its stream, while cancel/recreate starts a fresh baseline.
// Proves: failed replacement preserves the old poller, successful replacement gets a fresh ID and snapshot, the old stream's terminal notification retains its request correlation, watch cancellation clears state without affecting a sibling, and stdio stream cancellation releases only its lease while the watch remains active.
// Flow: start two process-owned watches and an SDK Events stream, fail then succeed replacing one watch, assert the old stream's correlated termination and a pending match on the replacement, cancel it, verify the sibling and cleared status, recreate the query, confirm its baseline emits nothing, then cancel the recreated stream and inspect the still-watching state.
#[tokio::test]
async fn replacement_cancellation_and_fresh_baselines() {
    let fixture = JqlFixture::start().await;
    let old_jql = "project = OLD";
    let next_jql = "project = REPLACEMENT";
    let failed_jql = "project = PRIVATE_REPLACEMENT_FAILURE";
    fixture.set_matches(old_jql, vec![Issue::new("1", "OLD-1", "old baseline")]);
    fixture.set_matches(next_jql, vec![Issue::new("20", "NEW-20", "new baseline")]);
    fixture.set_matches(
        "project = SIBLING",
        vec![Issue::new("10", "SIB-10", "sibling")],
    );
    let (mut service, mut notifications) = start_stdio(&fixture, 1).await;
    let old = create_watch(&service, old_jql).await;
    let old_id = old["watch_id"].as_str().unwrap();
    let sibling = create_watch(&service, "project = SIBLING").await;
    let sibling_id = sibling["watch_id"].as_str().unwrap();
    let old_stream = open_events(&service, old_id).await;
    let old_active = next_notification(&mut notifications, "notifications/events/active").await;
    let old_subscription = old_active
        .subscription_id
        .clone()
        .expect("Events active notification has SDK subscription metadata");

    fixture.fail_next_http(
        failed_jql,
        0,
        "400 Bad Request",
        json!({"errorMessages":[format!("Rejected {failed_jql}")]}),
    );
    let failed = watch_raw(
        &service,
        json!({"action":"replace","watch_id":old_id,"jql":failed_jql}),
    )
    .await
    .expect("replacement tool returned its failure result");
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(!tool_text(&failed).contains(failed_jql));
    assert_eq!(status(&service, old_id).await["state"], "watching");

    let before = fixture.request_count(old_jql);
    let survived = Issue::new("2", "OLD-2", "old poller survived");
    fixture.set_matches(
        old_jql,
        vec![
            Issue::new("1", "OLD-1", "edited old baseline"),
            survived.clone(),
        ],
    );
    wait_for_requests(&fixture, old_jql, before + 1).await;
    let old_event = next_notification(&mut notifications, "notifications/events/event").await;
    assert_event(&old_event, old_id, &survived, &old_subscription);

    let replaced = watch(
        &service,
        json!({"action":"replace","watch_id":old_id,"jql":next_jql}),
    )
    .await;
    let replacement_id = replaced["watch_id"].as_str().unwrap();
    assert_ne!(old_id, replacement_id);
    assert_eq!(replaced["replaced_watch_id"], old_id);
    assert_eq!(replaced["matches"][0]["id"], "20");
    let terminated = next_notification(&mut notifications, "notifications/events/terminated").await;
    assert_eq!(
        terminated.params["error"]["data"]["reason"],
        "watch_replaced"
    );
    assert_eq!(terminated.subscription_id.as_ref(), Some(&old_subscription));
    let _old_result = tokio::time::timeout(WAIT, old_stream.await_response())
        .await
        .expect("replaced stream completed")
        .expect("replaced stream response received");

    cancel_pending_replacement(&service, &fixture, next_jql, replacement_id, sibling_id).await;

    let recreated = create_watch(&service, next_jql).await;
    assert_ne!(recreated["watch_id"], replacement_id);
    assert_eq!(recreated["matches"].as_array().unwrap().len(), 2);
    let recreated_stream = open_events(&service, recreated["watch_id"].as_str().unwrap()).await;
    next_notification(&mut notifications, "notifications/events/active").await;
    assert_no_event(&mut notifications, Duration::from_millis(150)).await;
    cancel_events(recreated_stream).await;
    let released = wait_for_status(
        &service,
        recreated["watch_id"].as_str().unwrap(),
        |snapshot| snapshot["events_stream_active"] == false,
    )
    .await;
    assert_eq!(released["state"], "watching");
    service.close().await.expect("close Jira stdio client");
}

// Requirement: (JIRA-008) | specs/jira/spec.md#requirement-jira-008-jql-watches-and-mcp-events
// Only complete scans update seen IDs and pending delivery; failed polls retry privately.
// Scenario: (JIRA-008-d) | specs/jira/spec.md#scenario-failed-scans-retry-without-losing-matches
// A malformed later page leaves the baseline unchanged and a later complete scan emits the missed issue.
// Proves: a failed paginated poll exposes only a private diagnostic, does not commit an early-page match, and retries that match with the active stream's request correlation.
// Flow: launch the production stdio daemon with a two-page baseline, open an SDK Events stream, insert a new first-page issue and make the later page malformed once, assert unchanged status and no event, then verify the retry event carries the same SDK subscription ID and close the stream.
#[tokio::test]
async fn failed_poll_retries_without_partial_commit() {
    let fixture = JqlFixture::start().await;
    let jql = "project = PRIVATE_FAILED_SCAN";
    let baseline = issues(101);
    fixture.set_matches(jql, baseline.clone());
    let (mut service, mut notifications) = start_stdio(&fixture, 1).await;
    let created = create_watch(&service, jql).await;
    let watch_id = created["watch_id"].as_str().unwrap();
    let stream = open_events(&service, watch_id).await;
    let active = next_notification(&mut notifications, "notifications/events/active").await;

    let missed = Issue::new("999", "MISS-999", "appears on early page");
    let mut changed = vec![missed.clone()];
    changed.extend(baseline);
    fixture.set_matches(jql, changed);
    fixture.fail_next_malformed(jql, 100);
    let failed_status = wait_for_status(&service, watch_id, |snapshot| {
        snapshot["last_poll_error"].is_string()
    })
    .await;
    assert_eq!(failed_status["seen_issue_ids"], 101);
    assert_eq!(failed_status["pending_events"], 0);
    assert!(!failed_status.to_string().contains(jql));
    assert_no_event(&mut notifications, Duration::from_millis(100)).await;

    let event = next_notification(&mut notifications, "notifications/events/event").await;
    assert_eq!(event.params["data"]["watch_id"], watch_id);
    assert_eq!(event.params["data"]["issue"]["id"], missed.id);
    assert_eq!(event.subscription_id, active.subscription_id);
    assert_eq!(active.method, "notifications/events/active");
    cancel_events(stream).await;
    service.close().await.expect("close Jira stdio client");
}

// Requirement: (JIRA-008) | specs/jira/spec.md#requirement-jira-008-jql-watches-and-mcp-events
// Search redaction failures withhold whole scans and never persist partial results or private response content.
// Scenario: (JIRA-008-a) | specs/jira/spec.md#scenario-request-validation-and-fixed-targeting
// A colliding initial search response returns no partial matches or sensitive diagnostics.
// Scenario: (JIRA-008-d) | specs/jira/spec.md#scenario-failed-scans-retry-without-losing-matches
// A colliding later poll page leaves prior watch state unchanged and a complete retry emits the missed issue.
// Proves: credential-key redaction collisions abort initial and poll scans without exposing partial matches or sensitive response content, while a later complete scan succeeds.
// Flow: start the production stdio daemon and TLS Jira fixture, inject colliding second pages during watch creation and polling, assert secret-free errors and unchanged seen/pending/event state, retry creation and polling, then cancel the stream and close the daemon.
#[tokio::test]
async fn redaction_collisions_fail_scans_and_retry_without_partial_commit() {
    let fixture = JqlFixture::start().await;
    let jql = "project = PRIVATE_REDACTION_COLLISION";
    let baseline = issues(101);
    fixture.set_matches(jql, baseline.clone());
    fixture.fail_next_http(
        jql,
        100,
        "200 OK",
        response_page_with_redaction_collision(100, baseline.len(), &baseline[100..]),
    );
    let (mut service, mut notifications) = start_stdio(&fixture, 1).await;

    let failed_create = watch_raw(&service, json!({"action":"create","jql":jql}))
        .await
        .expect("colliding initial scan returns an MCP error result");
    assert_eq!(failed_create.is_error, Some(true), "{failed_create:?}");
    let failed_create_text = tool_text(&failed_create);
    for withheld in [
        API_TOKEN,
        jql,
        "collision-private-value",
        "existing-redacted-value",
        "prefix-",
        "matches",
    ] {
        assert!(
            !failed_create_text.contains(withheld),
            "{failed_create_text}"
        );
    }

    let created = create_watch(&service, jql).await;
    assert_eq!(created["matches"].as_array().unwrap().len(), baseline.len());
    assert!(!created.to_string().contains(API_TOKEN));
    assert!(!created.to_string().contains("collision-private-value"));
    let watch_id = created["watch_id"].as_str().unwrap();
    let stream = open_events(&service, watch_id).await;
    let active = next_notification(&mut notifications, "notifications/events/active").await;
    let subscription = active
        .subscription_id
        .clone()
        .expect("Events active notification has request correlation");

    let missed = Issue::new("999", "MISS-999", "appears on early page");
    let mut changed = vec![missed.clone()];
    changed.extend(baseline.iter().cloned());
    fixture.set_matches(jql, changed.clone());
    fixture.fail_next_http(
        jql,
        100,
        "200 OK",
        response_page_with_redaction_collision(100, changed.len(), &changed[100..]),
    );

    let failed_status = wait_for_status(&service, watch_id, |snapshot| {
        snapshot["last_poll_error"].is_string()
    })
    .await;
    assert_eq!(failed_status["seen_issue_ids"], baseline.len());
    assert_eq!(failed_status["pending_events"], 0);
    assert_eq!(
        failed_status["last_poll_error"],
        "Jira search scan failed; will retry"
    );
    for withheld in [
        API_TOKEN,
        jql,
        "collision-private-value",
        "existing-redacted-value",
        "prefix-",
    ] {
        assert!(!failed_status.to_string().contains(withheld));
    }
    assert_no_event(&mut notifications, Duration::from_millis(100)).await;

    let event = next_notification(&mut notifications, "notifications/events/event").await;
    assert_event(&event, watch_id, &missed, &subscription);
    cancel_events(stream).await;
    service.close().await.expect("close Jira stdio client");
}

// Requirement: (JIRA-008) | specs/jira/spec.md#requirement-jira-008-jql-watches-and-mcp-events
// HTTP sessions share process-owned watches; ending a per-request stream releases only its Events lease.
// Scenario: (JIRA-008-f) | specs/jira/spec.md#scenario-stream-disconnect-and-process-owned-lifecycle
// For per-request POST/SSE streams, a separate cancellation notification or session DELETE leaves the request active; dropping its response releases only the lease.
// Proves: Jira's real rmcp 3.12 HTTP daemon shares process-owned watches across sessions, keeps an active per-request stream independent of session cancellation and deletion, releases its lease when that POST/SSE response disconnects, preserves queued events across reacquisition, and stops polls on SIGINT.
// Flow: start the production HTTP daemon with the TLS Jira fixture, create and inspect a watch from SDK sessions, open a raw POST/SSE stream, send a separate cancellation notification and delete that session while asserting the lease remains active, drop the originating response and verify lease release, queue and reacquire an event through a second POST/SSE stream, then signal shutdown with a final stream active and verify clean exit with no later Jira polls.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_sessions_preserve_watches_and_shutdown_cleanly() {
    let fixture = JqlFixture::start().await;
    let jql = "project = HTTP_LIFECYCLE";
    fixture.set_matches(jql, Vec::new());
    let (mut process, uri) = start_http_server(&fixture, 1);
    let (owner, _) = connect_http(&uri).await;
    let created = create_watch(&owner, jql).await;
    let watch_id = created["watch_id"].as_str().unwrap().to_owned();

    let (monitor, _) = connect_http(&uri).await;
    assert_eq!(status(&monitor, &watch_id).await["state"], "watching");
    let mut first_session = RawHttpSession::connect(&uri).await;
    let discovery = first_session.request("server/discover", json!({})).await;
    assert!(discovery.get("error").is_none(), "{discovery}");
    assert_eq!(discovery["result"]["resultType"], "complete");
    assert_eq!(
        discovery["result"]["capabilities"]["extensions"][EVENTS_EXTENSION],
        json!({})
    );
    let catalog = first_session.request("events/list", json!({})).await;
    assert!(catalog.get("error").is_none(), "{catalog}");
    assert_eq!(catalog["result"]["events"][0]["name"], EVENT_NAME);
    let (first_subscription, first_response, _) =
        active_http_stream(&mut first_session, &watch_id).await;
    first_session
        .notify(
            "notifications/cancelled",
            json!({"requestId":first_subscription,"reason":"end test subscription"}),
        )
        .await;
    assert_eq!(
        status(&monitor, &watch_id).await["events_stream_active"],
        true,
        "a separate HTTP cancellation notification does not cancel the per-request stream"
    );
    first_session.close().await;
    assert_eq!(
        status(&monitor, &watch_id).await["events_stream_active"],
        true,
        "deleting the HTTP session does not cancel the per-request stream"
    );
    drop(first_response);
    assert_eq!(
        wait_for_status(&monitor, &watch_id, |snapshot| {
            snapshot["events_stream_active"] == false
        })
        .await["state"],
        "watching"
    );

    let before = fixture.request_count(jql);
    let issue = Issue::new("51", "HTTP-51", "queued while disconnected");
    fixture.set_matches(jql, vec![issue.clone()]);
    wait_for_requests(&fixture, jql, before + 1).await;
    let queued = wait_for_status(&monitor, &watch_id, |snapshot| {
        snapshot["pending_events"] == 1 && snapshot["events_stream_active"] == false
    })
    .await;
    assert_eq!(queued["seen_issue_ids"], 1);

    let mut reconnected = RawHttpSession::connect(&uri).await;
    assert_eq!(status(&monitor, &watch_id).await["pending_events"], 1);
    let (reconnected_subscription, mut reconnected_response, mut reconnected_buffer) =
        active_http_stream(&mut reconnected, &watch_id).await;
    let event = next_sse_json(&mut reconnected_response, &mut reconnected_buffer).await;
    assert_event(
        &received_notification(&event),
        &watch_id,
        &issue,
        &reconnected_subscription,
    );

    drop(reconnected_response);
    wait_for_status(&monitor, &watch_id, |snapshot| {
        snapshot["events_stream_active"] == false
    })
    .await;
    reconnected.close().await;

    let mut shutdown_session = RawHttpSession::connect(&uri).await;
    let (_, shutdown_stream, _) = active_http_stream(&mut shutdown_session, &watch_id).await;
    assert_eq!(
        status(&monitor, &watch_id).await["events_stream_active"],
        true
    );
    send_sigint(&process);
    let exit = tokio::time::timeout(Duration::from_secs(8), process.wait())
        .await
        .expect("Jira HTTP daemon shut down")
        .expect("wait for Jira HTTP daemon");
    assert!(exit.success(), "Jira HTTP daemon exited with {exit}");
    let polls_at_exit = fixture.request_count(jql);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert_eq!(fixture.request_count(jql), polls_at_exit);

    drop(shutdown_stream);
    drop(shutdown_session);
    drop(monitor);
    drop(owner);
}
