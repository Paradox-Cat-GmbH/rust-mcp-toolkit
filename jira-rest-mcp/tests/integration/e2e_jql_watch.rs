//! Production Jira watch behavior through RMCP clients and the real daemon.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

use crate::jql_fixture::{API_TOKEN, Issue, JqlFixture};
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
use test_support::{
    mcp::{free_loopback_addr, spawn_stdio_with_handler},
    process::path_with_companion,
    responses::single_text,
};
use tokio::{
    process::{Child, Command},
    sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
};

const EVENT_NAME: &str = "jira.issue.matched";
const EVENTS_EXTENSION: &str = "io.modelcontextprotocol/events";
const PROTOCOL_VERSION: &str = "2026-07-28";
const HTTP_PROTOCOL_VERSION: &str = "2025-11-25";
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
        let mut info = serde_json::to_value(ClientConfig::default()).unwrap();
        info["protocolVersion"] = json!(PROTOCOL_VERSION);
        info["capabilities"]["extensions"] = json!({EVENTS_EXTENSION:{}});
        serde_json::from_value(info).unwrap()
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
            .map(|id| serde_json::to_value(id).unwrap());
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
    params.as_object_mut().unwrap().insert(
        "_meta".into(),
        json!({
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
    .unwrap()
    .unwrap()
}

async fn custom_call(client: &Client, method: &str, params: Value) -> Value {
    match send_custom(client, method, params)
        .await
        .await_response()
        .await
        .unwrap()
    {
        ServerResult::CustomResult(r) => r.0,
        ServerResult::DiscoverResult(r) => serde_json::to_value(r).unwrap(),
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
        .unwrap();
}

async fn next_notification(
    rx: &mut UnboundedReceiver<ReceivedNotification>,
    method: &str,
) -> ReceivedNotification {
    tokio::time::timeout(WAIT, async {
        loop {
            let n = rx.recv().await.expect("notification channel open");
            if n.method == method {
                return n;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {method}"))
}

async fn assert_no_event(rx: &mut UnboundedReceiver<ReceivedNotification>, d: Duration) {
    if let Ok(n) = tokio::time::timeout(d, rx.recv()).await {
        panic!("unexpected notification: {n:?}");
    }
}

async fn watch_raw(client: &Client, args: Value) -> anyhow::Result<CallToolResult> {
    Ok(client
        .peer()
        .call_tool(
            CallToolRequestParams::new("jira_jql_watch")
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await?)
}

async fn watch(client: &Client, args: Value) -> Value {
    let result = watch_raw(client, args).await.unwrap();
    assert_ne!(result.is_error, Some(true), "{result:?}");
    serde_json::from_str(single_text(&result)).unwrap()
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
    .unwrap_or_else(|_| panic!("watch {watch_id} stuck at {last}"))
}

async fn wait_for_requests(fixture: &JqlFixture, jql: &str, expected: usize) {
    tokio::time::timeout(WAIT, async {
        while fixture.request_count(jql) < expected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

fn issues(count: usize) -> Vec<Issue> {
    (1..=count)
        .map(|n| {
            Issue::new(
                n.to_string(),
                format!("JQL-{n}"),
                format!("Fixture issue {n}"),
            )
        })
        .collect()
}

fn collision_page(start_at: usize, total: usize, slice: &[Issue]) -> Value {
    json!({
        "startAt":start_at,"maxResults":100,"total":total,
        "issues":slice.iter().map(|i| json!({"id":i.id,"key":i.key,"fields":{"summary":i.summary}})).collect::<Vec<_>>(),
        "redactionProbe":{(format!("prefix-{API_TOKEN}-suffix")):"collision-private-value","prefix-[REDACTED]-suffix":"existing-redacted-value"}
    })
}

fn assert_event(event: &ReceivedNotification, watch_id: &str, issue: &Issue, sub_id: &Value) {
    let p = &event.params;
    assert_eq!(p["name"], EVENT_NAME);
    assert_eq!(p["data"]["watch_id"], watch_id);
    assert_eq!(
        p["data"]["issue"],
        json!({"id":issue.id,"key":issue.key,"summary":issue.summary})
    );
    assert!(p["data"]["matched_at"].is_string());
    assert_eq!(p["timestamp"], p["data"]["matched_at"]);
    assert!(!p["eventId"].as_str().unwrap_or_default().is_empty());
    assert_eq!(event.subscription_id.as_ref(), Some(sub_id));
}

async fn start_stdio(
    fixture: &JqlFixture,
    poll: u64,
) -> (Client, UnboundedReceiver<ReceivedNotification>) {
    let (h, rx) = client();
    (
        spawn_stdio_with_handler(fixture.command(poll, 5), h)
            .await
            .unwrap(),
        rx,
    )
}

async fn connect_http(uri: &str) -> (Client, UnboundedReceiver<ReceivedNotification>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let (h, rx) = client();
            if let Ok(svc) = h
                .serve(StreamableHttpClientTransport::from_uri(uri.to_owned()))
                .await
            {
                return (svc, rx);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap()
}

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
            .unwrap();
        let resp = client
            .post(uri)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", HTTP_PROTOCOL_VERSION)
            .header("mcp-method", "initialize")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":HTTP_PROTOCOL_VERSION,"capabilities":{"extensions":{EVENTS_EXTENSION:{}}},"clientInfo":{"name":"jira-jql-watch-http-e2e","version":"1"}}}))
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success());
        let session_id = resp
            .headers()
            .get("mcp-session-id")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let init = http_response_json(resp).await;
        assert!(init.get("error").is_none(), "{init}");
        assert_eq!(init["result"]["protocolVersion"], HTTP_PROTOCOL_VERSION);
        assert_eq!(
            init["result"]["capabilities"]["extensions"][EVENTS_EXTENSION],
            json!({})
        );
        let s = Self {
            client,
            uri: uri.to_owned(),
            session_id,
            next_id: 2,
        };
        s.notify("notifications/initialized", json!({})).await;
        s
    }

    async fn post(&self, body: Value, method: &str) -> reqwest::Response {
        let ver = if matches!(method, "events/list" | "events/stream" | "server/discover") {
            PROTOCOL_VERSION
        } else {
            HTTP_PROTOCOL_VERSION
        };
        let mut req = self
            .client
            .post(&self.uri)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", ver)
            .header("mcp-session-id", &self.session_id)
            .header("mcp-method", method);
        if method == "events/stream" {
            req = req.header("mcp-name", EVENT_NAME);
        }
        req.json(&body).send().await.unwrap()
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = json!(self.next_id);
        self.next_id += 1;
        http_response_json(
            self.post(
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":opted_in(params)}),
                method,
            )
            .await,
        )
        .await
    }

    async fn begin_stream(&mut self, watch_id: &str) -> (Value, reqwest::Response) {
        let id = json!(self.next_id);
        self.next_id += 1;
        let resp = self.post(json!({"jsonrpc":"2.0","id":id,"method":"events/stream","params":opted_in(json!({"name":EVENT_NAME,"arguments":{"watch_id":watch_id}}))}), "events/stream").await;
        assert!(
            resp.status().is_success()
                && resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.starts_with("text/event-stream"))
        );
        (id, resp)
    }

    async fn notify(&self, method: &str, params: Value) {
        assert!(
            self.post(
                json!({"jsonrpc":"2.0","method":method,"params":params}),
                method
            )
            .await
            .status()
            .is_success()
        );
    }

    async fn close(self) {
        assert!(
            self.client
                .delete(&self.uri)
                .header("mcp-session-id", self.session_id)
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
    }
}

async fn http_response_json(resp: reqwest::Response) -> Value {
    test_support::mcp::http_response_json(resp, WAIT).await
}

async fn next_sse_json(resp: &mut reqwest::Response, buf: &mut Vec<u8>) -> Value {
    test_support::mcp::next_sse_json(resp, buf, WAIT)
        .await
        .expect("SSE event frame")
}

async fn active_http_stream(
    session: &mut RawHttpSession,
    watch_id: &str,
) -> (Value, reqwest::Response, Vec<u8>) {
    let (sub_id, mut resp) = session.begin_stream(watch_id).await;
    let mut buf = Vec::new();
    let active = next_sse_json(&mut resp, &mut buf).await;
    assert_eq!(active["method"], "notifications/events/active");
    assert_eq!(active["params"]["_meta"][SUBSCRIPTION_ID], sub_id);
    (sub_id, resp, buf)
}

#[tokio::test]
async fn codemode_preserves_watch_events() {
    let fixture = JqlFixture::start().await;
    let jql = "project = CODEMODE";
    fixture.set_matches(jql, vec![]);
    let (handler, mut rx) = client();
    let mut cmd = fixture.command(1, 5);
    cmd.args(["--tool-mode", "codemode"]);
    let svc = spawn_stdio_with_handler(cmd, handler).await.unwrap();
    assert_eq!(
        custom_call(&svc, "server/discover", json!({})).await["capabilities"]["extensions"]
            [EVENTS_EXTENSION],
        json!({})
    );
    assert_eq!(
        custom_call(&svc, "events/list", json!({})).await["events"][0]["name"],
        EVENT_NAME
    );
    let watch_id = create_watch(&svc, jql).await["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let stream = open_events(&svc, &watch_id).await;
    let sub = next_notification(&mut rx, "notifications/events/active")
        .await
        .subscription_id
        .unwrap();
    let issue = Issue::new("106", "JQL-106", "newly matched");
    fixture.set_matches(jql, vec![issue.clone()]);
    assert_event(
        &next_notification(&mut rx, "notifications/events/event").await,
        &watch_id,
        &issue,
        &sub,
    );
    cancel_events(stream).await;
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
    let (mut configured, _) = start_stdio(&fixture, 1).await;

    let tools = configured
        .peer()
        .list_tools(Default::default())
        .await
        .unwrap();
    let schema = serde_json::to_value(
        &tools
            .tools
            .iter()
            .find(|t| t.name == "jira_jql_watch")
            .unwrap()
            .input_schema,
    )
    .unwrap();
    assert_eq!(
        (
            &schema["type"],
            &schema["additionalProperties"],
            &schema["required"]
        ),
        (&json!("object"), &json!(false), &json!(["action"]))
    );
    for kw in ["oneOf", "anyOf", "allOf"] {
        assert!(schema.get(kw).is_none());
    }
    assert_eq!(
        schema["properties"]["action"]["enum"],
        json!(["create", "replace", "status", "cancel"])
    );
    assert_eq!(schema["properties"].as_object().unwrap().len(), 3);
    for f in ["action", "jql", "watch_id"] {
        assert_eq!(schema["properties"][f]["type"], "string");
    }
    assert_eq!(
        (
            &schema["properties"]["jql"]["minLength"],
            &schema["properties"]["jql"]["maxLength"],
            &schema["properties"]["watch_id"]["minLength"],
            &schema["properties"]["watch_id"]["maxLength"]
        ),
        (&json!(1), &json!(8192), &json!(36), &json!(36))
    );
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
        let desc = schema["properties"][field]["description"].as_str().unwrap();
        for p in phrases {
            assert!(desc.contains(p), "{desc}");
        }
    }

    for invalid in [
        json!({"action":"unknown","jql":"project = PRIVATE"}),
        json!({"action":"create","jql":"project = PRIVATE","extra":true}),
        json!({"action":"create"}),
        json!({"action":"replace","jql":"project = PRIVATE"}),
        json!({"action":"status","watch_id":"00000000-0000-0000-0000-000000000000","jql":"project = PRIVATE"}),
    ] {
        let r = watch_raw(&configured, invalid).await.unwrap();
        let txt = single_text(&r);
        assert_eq!(r.is_error, Some(true));
        assert!(txt.contains("Invalid jira_jql_watch parameters") && !txt.contains("PRIVATE"));
    }
    assert!(fixture.requests().is_empty());

    let created = create_watch(&configured, jql).await;
    assert_eq!(created["matches"].as_array().unwrap().len(), 1);
    assert_eq!(created["matches"][0]["summary"], "[REDACTED]");
    assert!(!created.to_string().contains(jql));
    let req = &fixture.requests()[0];
    assert_eq!(fixture.requests().len(), 1);
    assert_eq!(req.method, "GET");
    assert!(req.target.starts_with("/rest/api/2/search?"));
    assert_eq!(
        req.authorization.as_deref(),
        Some(format!("Bearer {API_TOKEN}").as_str())
    );
    assert_eq!(
        (
            req.query.get("jql").map(String::as_str),
            req.query.get("fields").map(String::as_str),
            req.query.get("maxResults").map(String::as_str),
            req.query.get("startAt").map(String::as_str),
            req.query.len()
        ),
        (Some(jql), Some("summary"), Some("100"), Some("0"), 4)
    );
    configured.close().await.unwrap();

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
    cmd.args([
        "--openapi-url",
        fixture.openapi_url(),
        "--jql-poll-seconds",
        "1",
    ])
    .env_remove("JIRA_API_TOKEN")
    .env(
        "PATH",
        path_with_companion(env!("CARGO_BIN_EXE_jira-cli"), std::env::var_os("PATH")),
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let (h, _) = client();
    let mut unconf = spawn_stdio_with_handler(cmd, h).await.unwrap();
    let missing = watch_raw(&unconf, json!({"action":"create","jql":"project = SECRET"}))
        .await
        .unwrap();
    assert!(missing.is_error == Some(true) && !single_text(&missing).contains("project = SECRET"));
    assert_eq!(fixture.request_count("project = SECRET"), 0);
    unconf.close().await.unwrap();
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
    let (mut svc, mut rx) = start_stdio(&fixture, 1).await;

    let disc = custom_call(&svc, "server/discover", json!({})).await;
    assert_eq!(
        (
            &disc["resultType"],
            &disc["capabilities"]["extensions"][EVENTS_EXTENSION]
        ),
        (&json!("complete"), &json!({}))
    );

    let (first, second) = (create_watch(&svc, jql).await, create_watch(&svc, jql).await);
    let expected: Vec<_> = baseline
        .iter()
        .map(|i| json!({"id":i.id,"key":i.key,"summary":i.summary}))
        .collect();
    assert_eq!(first["matches"], json!(expected));
    assert_eq!(second["matches"], first["matches"]);
    let (first_id, second_id) = (
        first["watch_id"].as_str().unwrap(),
        second["watch_id"].as_str().unwrap(),
    );
    assert_ne!(first_id, second_id);

    let reqs = fixture.requests();
    assert!(
        reqs.iter()
            .any(|r| r.query.get("startAt").map(String::as_str) == Some("0"))
    );
    assert!(
        reqs.iter()
            .filter(|r| r.query.get("startAt").map(String::as_str) == Some("100"))
            .count()
            >= 2
    );

    let catalog = custom_call(&svc, "events/list", json!({})).await;
    let desc = &catalog["events"][0];
    assert_eq!(
        (
            &catalog["resultType"],
            catalog["events"].as_array().unwrap().len(),
            &desc["name"],
            &desc["delivery"]
        ),
        (&json!("complete"), 1, &json!(EVENT_NAME), &json!(["push"]))
    );
    assert_eq!(
        desc["inputSchema"]["properties"]["watch_id"]["format"],
        "uuid"
    );
    assert_eq!(
        desc["payloadSchema"]["required"],
        json!(["watch_id", "issue", "matched_at"])
    );
    let issue_schema = &desc["payloadSchema"]["properties"]["issue"];
    assert_eq!(
        (&issue_schema["type"], &issue_schema["required"]),
        (&json!("object"), &json!(["id", "key", "summary"]))
    );
    for p in ["id", "key", "summary"] {
        assert_eq!(issue_schema["properties"][p]["type"], "string");
    }

    let s1 = open_events(&svc, first_id).await;
    let sub1 = next_notification(&mut rx, "notifications/events/active")
        .await
        .subscription_id
        .unwrap();
    let s2 = open_events(&svc, second_id).await;
    let sub2 = next_notification(&mut rx, "notifications/events/active")
        .await
        .subscription_id
        .unwrap();
    assert_ne!(sub1, Value::Null);
    assert_ne!(sub2, Value::Null);
    assert_ne!(sub1, sub2);
    assert_no_event(&mut rx, Duration::from_millis(150)).await;

    let entering = Issue::new("106", "JQL-106", "newly matched");
    let mut added = baseline.clone();
    added.push(entering.clone());
    fixture.set_matches(jql, added);
    let (e1, e2) = (
        next_notification(&mut rx, "notifications/events/event").await,
        next_notification(&mut rx, "notifications/events/event").await,
    );
    assert_ne!(e1.subscription_id, e2.subscription_id);
    for e in [&e1, &e2] {
        if e.subscription_id.as_ref() == Some(&sub1) {
            assert_event(e, first_id, &entering, &sub1);
        } else {
            assert_event(e, second_id, &entering, &sub2);
        }
    }

    let edited = vec![
        Issue::new("1", "JQL-1", "edited baseline"),
        Issue::new("106", "JQL-106", "edited match"),
    ];
    for snapshot in [edited.clone(), edited[..1].to_vec(), edited] {
        let before = fixture.request_count(jql);
        fixture.set_matches(jql, snapshot);
        wait_for_requests(&fixture, jql, before + 2).await;
    }
    assert_no_event(&mut rx, Duration::from_millis(100)).await;
    cancel_events(s1).await;
    cancel_events(s2).await;
    svc.close().await.unwrap();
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
    let (old_jql, next_jql, failed_jql) = (
        "project = OLD",
        "project = REPLACEMENT",
        "project = PRIVATE_REPLACEMENT_FAILURE",
    );
    fixture.set_matches(old_jql, vec![Issue::new("1", "OLD-1", "old baseline")]);
    fixture.set_matches(next_jql, vec![Issue::new("20", "NEW-20", "new baseline")]);
    fixture.set_matches(
        "project = SIBLING",
        vec![Issue::new("10", "SIB-10", "sibling")],
    );
    let (mut svc, mut rx) = start_stdio(&fixture, 1).await;

    let old_id = create_watch(&svc, old_jql).await["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sib_id = create_watch(&svc, "project = SIBLING").await["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let old_stream = open_events(&svc, &old_id).await;
    let old_sub = next_notification(&mut rx, "notifications/events/active")
        .await
        .subscription_id
        .unwrap();

    fixture.fail_next_http(
        failed_jql,
        0,
        "400 Bad Request",
        json!({"errorMessages":[format!("Rejected {failed_jql}")]}),
    );
    let failed = watch_raw(
        &svc,
        json!({"action":"replace","watch_id":old_id,"jql":failed_jql}),
    )
    .await
    .unwrap();
    assert!(failed.is_error == Some(true) && !single_text(&failed).contains(failed_jql));
    assert_eq!(status(&svc, &old_id).await["state"], "watching");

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
    assert_event(
        &next_notification(&mut rx, "notifications/events/event").await,
        &old_id,
        &survived,
        &old_sub,
    );

    let replaced = watch(
        &svc,
        json!({"action":"replace","watch_id":old_id,"jql":next_jql}),
    )
    .await;
    let repl_id = replaced["watch_id"].as_str().unwrap();
    assert_ne!(old_id, repl_id);
    assert_eq!(
        (
            &replaced["replaced_watch_id"],
            &replaced["matches"][0]["id"]
        ),
        (&json!(old_id), &json!("20"))
    );
    let term = next_notification(&mut rx, "notifications/events/terminated").await;
    assert_eq!(
        (
            &term.params["error"]["data"]["reason"],
            term.subscription_id.as_ref()
        ),
        (&json!("watch_replaced"), Some(&old_sub))
    );
    let _ = tokio::time::timeout(WAIT, old_stream.await_response())
        .await
        .unwrap()
        .unwrap();

    fixture.set_matches(
        next_jql,
        vec![
            Issue::new("20", "NEW-20", "edited baseline"),
            Issue::new("21", "NEW-21", "queued before cancel"),
        ],
    );
    assert_eq!(
        wait_for_status(&svc, repl_id, |s| s["pending_events"] == 1).await["seen_issue_ids"],
        2
    );
    let cancelled = watch(&svc, json!({"action":"cancel","watch_id":repl_id})).await;
    assert_eq!(
        (
            &cancelled["state"],
            &cancelled["seen_issue_ids"],
            &cancelled["pending_events"]
        ),
        (&json!("cancelled"), &json!(0), &json!(0))
    );
    assert_eq!(status(&svc, &sib_id).await["state"], "watching");
    let count_after = fixture.request_count(next_jql);
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    assert_eq!(fixture.request_count(next_jql), count_after);

    let recreated = create_watch(&svc, next_jql).await;
    let rec_id = recreated["watch_id"].as_str().unwrap();
    assert_ne!(rec_id, repl_id);
    assert_eq!(recreated["matches"].as_array().unwrap().len(), 2);
    let rec_stream = open_events(&svc, rec_id).await;
    next_notification(&mut rx, "notifications/events/active").await;
    assert_no_event(&mut rx, Duration::from_millis(150)).await;
    cancel_events(rec_stream).await;
    assert_eq!(
        wait_for_status(&svc, rec_id, |s| s["events_stream_active"] == false).await["state"],
        "watching"
    );
    svc.close().await.unwrap();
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
    let (mut svc, mut rx) = start_stdio(&fixture, 1).await;
    let watch_id = create_watch(&svc, jql).await["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let stream = open_events(&svc, &watch_id).await;
    let active = next_notification(&mut rx, "notifications/events/active").await;

    let missed = Issue::new("999", "MISS-999", "appears on early page");
    let mut changed = vec![missed.clone()];
    changed.extend(baseline);
    fixture.set_matches(jql, changed);
    fixture.fail_next_malformed(jql, 100);
    let st = wait_for_status(&svc, &watch_id, |s| s["last_poll_error"].is_string()).await;
    assert_eq!(
        (&st["seen_issue_ids"], &st["pending_events"]),
        (&json!(101), &json!(0))
    );
    assert!(!st.to_string().contains(jql));
    assert_no_event(&mut rx, Duration::from_millis(100)).await;

    let ev = next_notification(&mut rx, "notifications/events/event").await;
    assert_eq!(
        (
            &ev.params["data"]["watch_id"],
            &ev.params["data"]["issue"]["id"],
            &ev.subscription_id
        ),
        (&json!(watch_id), &json!(missed.id), &active.subscription_id)
    );
    cancel_events(stream).await;
    svc.close().await.unwrap();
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
        collision_page(100, baseline.len(), &baseline[100..]),
    );
    let (mut svc, mut rx) = start_stdio(&fixture, 1).await;

    let failed = watch_raw(&svc, json!({"action":"create","jql":jql}))
        .await
        .unwrap();
    let txt = single_text(&failed);
    assert_eq!(failed.is_error, Some(true));
    for w in [
        API_TOKEN,
        jql,
        "collision-private-value",
        "existing-redacted-value",
        "prefix-",
        "matches",
    ] {
        assert!(!txt.contains(w), "{txt}");
    }

    let created = create_watch(&svc, jql).await;
    assert_eq!(created["matches"].as_array().unwrap().len(), baseline.len());
    assert!(
        !created.to_string().contains(API_TOKEN)
            && !created.to_string().contains("collision-private-value")
    );
    let watch_id = created["watch_id"].as_str().unwrap();
    let stream = open_events(&svc, watch_id).await;
    let sub = next_notification(&mut rx, "notifications/events/active")
        .await
        .subscription_id
        .unwrap();

    let missed = Issue::new("999", "MISS-999", "appears on early page");
    let mut changed = vec![missed.clone()];
    changed.extend(baseline.iter().cloned());
    fixture.set_matches(jql, changed.clone());
    fixture.fail_next_http(
        jql,
        100,
        "200 OK",
        collision_page(100, changed.len(), &changed[100..]),
    );

    let st = wait_for_status(&svc, watch_id, |s| s["last_poll_error"].is_string()).await;
    assert_eq!(
        (
            &st["seen_issue_ids"],
            &st["pending_events"],
            &st["last_poll_error"]
        ),
        (
            &json!(baseline.len()),
            &json!(0),
            &json!("Jira search scan failed; will retry")
        )
    );
    for w in [
        API_TOKEN,
        jql,
        "collision-private-value",
        "existing-redacted-value",
        "prefix-",
    ] {
        assert!(!st.to_string().contains(w));
    }
    assert_no_event(&mut rx, Duration::from_millis(100)).await;
    assert_event(
        &next_notification(&mut rx, "notifications/events/event").await,
        watch_id,
        &missed,
        &sub,
    );
    cancel_events(stream).await;
    svc.close().await.unwrap();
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
    let addr = free_loopback_addr();
    let uri = format!("http://{addr}/mcp");
    let mut process: Child = fixture
        .command(1, 5)
        .args(["--bind", &addr.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let (owner, _) = connect_http(&uri).await;
    let watch_id = create_watch(&owner, jql).await["watch_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (monitor, _) = connect_http(&uri).await;
    assert_eq!(status(&monitor, &watch_id).await["state"], "watching");

    let mut s1 = RawHttpSession::connect(&uri).await;
    let disc = s1.request("server/discover", json!({})).await;
    assert_eq!(
        (
            &disc["result"]["resultType"],
            &disc["result"]["capabilities"]["extensions"][EVENTS_EXTENSION]
        ),
        (&json!("complete"), &json!({}))
    );
    assert_eq!(
        s1.request("events/list", json!({})).await["result"]["events"][0]["name"],
        EVENT_NAME
    );

    let (sub1, resp1, _) = active_http_stream(&mut s1, &watch_id).await;
    s1.notify(
        "notifications/cancelled",
        json!({"requestId":sub1,"reason":"end test subscription"}),
    )
    .await;
    assert_eq!(
        status(&monitor, &watch_id).await["events_stream_active"],
        true
    );
    s1.close().await;
    assert_eq!(
        status(&monitor, &watch_id).await["events_stream_active"],
        true
    );
    drop(resp1);
    assert_eq!(
        wait_for_status(&monitor, &watch_id, |s| s["events_stream_active"] == false).await["state"],
        "watching"
    );

    let before = fixture.request_count(jql);
    let issue = Issue::new("51", "HTTP-51", "queued while disconnected");
    fixture.set_matches(jql, vec![issue.clone()]);
    wait_for_requests(&fixture, jql, before + 1).await;
    assert_eq!(
        wait_for_status(&monitor, &watch_id, |s| s["pending_events"] == 1
            && s["events_stream_active"] == false)
        .await["seen_issue_ids"],
        1
    );

    let mut s2 = RawHttpSession::connect(&uri).await;
    assert_eq!(status(&monitor, &watch_id).await["pending_events"], 1);
    let (sub2, mut resp2, mut buf2) = active_http_stream(&mut s2, &watch_id).await;
    let raw_ev = next_sse_json(&mut resp2, &mut buf2).await;
    let ev = ReceivedNotification {
        method: raw_ev["method"].as_str().unwrap().to_owned(),
        subscription_id: raw_ev["params"]["_meta"]
            .get(SUBSCRIPTION_ID)
            .filter(|v| !v.is_null())
            .cloned(),
        params: raw_ev["params"].clone(),
    };
    assert_event(&ev, &watch_id, &issue, &sub2);
    drop(resp2);
    wait_for_status(&monitor, &watch_id, |s| s["events_stream_active"] == false).await;
    s2.close().await;

    let mut s3 = RawHttpSession::connect(&uri).await;
    let (_, stream3, _) = active_http_stream(&mut s3, &watch_id).await;
    assert_eq!(
        status(&monitor, &watch_id).await["events_stream_active"],
        true
    );
    // SAFETY: targets only the production daemon spawned by this test.
    let rc = unsafe { libc::kill(process.id().unwrap() as libc::pid_t, libc::SIGINT) };
    assert_eq!(rc, 0);
    assert!(
        tokio::time::timeout(Duration::from_secs(8), process.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    let polls_at_exit = fixture.request_count(jql);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert_eq!(fixture.request_count(jql), polls_at_exit);
    drop((stream3, s3, monitor, owner));
}
