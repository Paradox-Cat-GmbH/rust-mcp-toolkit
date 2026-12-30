//! Black-box evidence through the production MCP binary and controlled HTTPS.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

use crate::openapi_fixture::{self, OpenApiFixture};
use rmcp::model::{CallToolRequest, CallToolRequestParams, ClientRequest};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    net::{IpAddr, Ipv6Addr},
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use test_support::{
    git::LinkedWorktree,
    mcp::{self, Client},
    process::{RecordingCompanion, output_text, path_with_companion},
    responses::{cli_arguments, decode_cli},
    tls_mock::{
        MockAction, MockHttpResponse, MockRequest, TlsMockServer, assert_overflow_yaml,
        generate_tls_bundle_with_sans, overflow_stream_action, parse_request_url,
    },
    tool_mode,
};
use tokio::sync::Notify;

const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const OVERFLOW_PREFIX: &[u8] = br#"{"large":""#;
const OVERFLOW_TAIL: &[u8] = b"fixture-secret overflow-tail-marker\"}";

async fn wire_call(client: &Client, name: &str, args: Value) -> Value {
    let result = mcp::call_tool(
        client,
        "jira_command",
        cli_arguments(name, args),
        CALL_TIMEOUT,
    )
    .await;
    decode_cli(&result).unwrap()
}

async fn call(client: &Client, name: &str, args: Value) -> Value {
    let result = wire_call(client, name, args).await;
    if result.get("error").is_none() {
        assert!(
            result.get("output").is_none(),
            "JSON must not be string-wrapped"
        );
    }
    result
}

async fn get(client: &Client, args: Value) -> Value {
    call(client, "jira_get", args).await
}

async fn get_path(client: &Client, path: &str) -> Value {
    get(client, json!({"path":path})).await
}

async fn cat(client: &Client, args: Value) -> Value {
    call(client, "jira_catalog", args).await
}

async fn dl(client: &Client, id: &str, save_as: &str) -> Value {
    get(client, json!({"attachment_id":id,"save_as":save_as})).await
}

fn err_str(val: &Value) -> &str {
    val["error"]
        .as_str()
        .unwrap_or_else(|| panic!("expected error string, got {val}"))
}

async fn call_literal(client: &Client, args: &[&str]) -> Value {
    wire_call(client, "jira_command", json!({"args":args})).await
}

async fn semantic_call(client: &Client, name: &str, args: Value) -> Value {
    mcp::call_json(client, name, args, CALL_TIMEOUT).await
}

async fn run_yaml(cmd: &mut tokio::process::Command) -> Value {
    let out = cmd.output().await.unwrap();
    assert!(out.status.success(), "{}", output_text(&out));
    serde_yaml_ng::from_slice(&out.stdout).unwrap()
}

async fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) {
    tokio::time::timeout(timeout, async {
        while !pred() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

fn spawn_command_call(client: &Client, args: Value) -> tokio::task::JoinHandle<Value> {
    let peer = client.peer().clone();
    tokio::spawn(async move {
        let r = peer
            .call_tool(
                CallToolRequestParams::new("jira_command")
                    .with_arguments(args.as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        decode_cli(&r).unwrap()
    })
}

fn assert_myself_req(req: &str) {
    assert!(
        req.starts_with("GET /rest/api/2/myself HTTP/1.1")
            && req.contains("authorization: Bearer fixture-secret")
            && req.to_ascii_lowercase().contains("x-experimentalapi: true")
    );
}

fn assert_put_req(req: &str, issue: &str) {
    assert!(
        req.starts_with(&format!("PUT /rest/api/2/issue/{issue}/assignee HTTP/1.1"))
            && req.contains("authorization: Bearer fixture-secret")
            && req
                .to_ascii_lowercase()
                .contains("content-type: application/json")
            && !req.to_ascii_lowercase().contains("x-experimentalapi:")
    );
}

async fn rejected_schema(client: &Client, name: &str, args: Value) {
    if name == "jira_get" {
        assert!(get(client, args).await["error"].is_string());
    } else {
        mcp::assert_rejected(client, name, args).await;
    }
}

async fn run_native_catalog(source_url: &str, timeout_seconds: u64) -> std::process::Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"));
    cmd.args(["--openapi-url", source_url, "--timeout-seconds"])
        .arg(timeout_seconds.to_string())
        .arg("catalog")
        .env_remove("JIRA_API_TOKEN")
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("http_proxy", "http://127.0.0.1:1")
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(15), cmd.output())
        .await
        .unwrap()
        .unwrap()
}

#[derive(Clone)]
struct MockResponse {
    status: &'static str,
    content_type: &'static str,
    extra_headers: String,
    body: Vec<u8>,
}

impl MockResponse {
    fn json(status: &'static str, body: Value) -> Self {
        Self::raw(
            status,
            "application/json",
            "",
            serde_json::to_vec(&body).unwrap(),
        )
    }
    fn raw(
        status: &'static str,
        content_type: &'static str,
        extra: impl Into<String>,
        body: Vec<u8>,
    ) -> Self {
        Self {
            status,
            content_type,
            extra_headers: extra.into(),
            body,
        }
    }
    fn no_content() -> Self {
        Self::raw("204 No Content", "application/json", "", Vec::new())
    }
    fn into_action(self) -> MockAction {
        if self.status == "204 No Content" {
            MockAction::Raw(
                format!(
                    "HTTP/1.1 204 No Content\r\nContent-Type: {}\r\n{}Connection: close\r\n\r\n",
                    self.content_type, self.extra_headers
                )
                .into_bytes(),
            )
        } else {
            MockAction::Respond(
                MockHttpResponse::bytes(self.status, self.content_type, self.body)
                    .with_headers(self.extra_headers),
            )
        }
    }
}

struct SharedState {
    identity_response: Mutex<MockResponse>,
    assignment_response: Mutex<MockResponse>,
    stall_identity: AtomicBool,
    stall_assignment: AtomicBool,
    identity_delay: Mutex<Duration>,
    identity_requested: Notify,
    assignment_requested: Notify,
    release_identity: Arc<Notify>,
    release_assignment: Arc<Notify>,
    closed_identity: Arc<Notify>,
    closed_assignment: Arc<Notify>,
    release_download: Arc<Notify>,
    closed_download: Arc<Notify>,
}

struct Fixture {
    root: TempDir,
    server: TlsMockServer,
    rogue: TlsMockServer,
    openapi: OpenApiFixture,
    state: Arc<SharedState>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.state.release_identity.notify_one();
        self.state.release_assignment.notify_one();
    }
}

impl Fixture {
    async fn start() -> Self {
        let openapi = OpenApiFixture::start().await;
        let root = TempDir::new_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        fs::create_dir(root.path().join("downloads")).unwrap();
        let tls = generate_tls_bundle_with_sans(root.path().join("ca.pem"), &["localhost"]);
        let rogue = TlsMockServer::start_sync(tls.acceptor.clone(), |_| {
            MockAction::Respond(MockHttpResponse::text("200 OK", "application/json", "{}"))
        })
        .await;
        let foreign = rogue.site.clone();
        let state = Arc::new(SharedState {
            identity_response: Mutex::new(MockResponse::json(
                "200 OK",
                json!({"name":"fixture-reader","active":true}),
            )),
            assignment_response: Mutex::new(MockResponse::no_content()),
            stall_identity: AtomicBool::new(false),
            stall_assignment: AtomicBool::new(false),
            identity_delay: Mutex::new(Duration::ZERO),
            identity_requested: Notify::new(),
            assignment_requested: Notify::new(),
            release_identity: Arc::new(Notify::new()),
            release_assignment: Arc::new(Notify::new()),
            closed_identity: Arc::new(Notify::new()),
            closed_assignment: Arc::new(Notify::new()),
            release_download: Arc::new(Notify::new()),
            closed_download: Arc::new(Notify::new()),
        });
        let origin_slot: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let origin_ref = Arc::clone(&origin_slot);
        let st = Arc::clone(&state);
        let server = TlsMockServer::start(tls.acceptor, move |req| {
            let origin = origin_ref.lock().unwrap().clone();
            let foreign = foreign.clone();
            let st = Arc::clone(&st);
            Box::pin(async move { handle_jira_request(req, &origin, &foreign, &st).await })
        })
        .await;
        *origin_slot.lock().unwrap() = server.site.clone();
        Self {
            root,
            server,
            rogue,
            openapi,
            state,
        }
    }

    fn site(&self) -> &str {
        &self.server.site
    }
    fn requests(&self) -> Vec<String> {
        self.server.requests()
    }
    fn set_identity(&self, resp: MockResponse) {
        *self.state.identity_response.lock().unwrap() = resp;
    }
    fn set_assignment(&self, resp: MockResponse) {
        *self.state.assignment_response.lock().unwrap() = resp;
    }

    fn command(&self, ca: bool) -> tokio::process::Command {
        self.command_with_timeout(ca, true, 1)
    }

    fn command_with_timeout(
        &self,
        ca: bool,
        explicit_root: bool,
        timeout: u64,
    ) -> tokio::process::Command {
        let dl = explicit_root.then(|| self.root.path().join("downloads"));
        self.command_at(
            ca,
            self.root.path(),
            dl.as_deref(),
            timeout,
            Some(self.openapi.url()),
            false,
        )
    }

    fn command_at(
        &self,
        ca: bool,
        startup_root: &Path,
        download_root: Option<&Path>,
        timeout: u64,
        openapi_url: Option<&str>,
        write: bool,
    ) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
        if let Some(url) = openapi_url {
            cmd.args(["--openapi-url", url]);
        }
        cmd.args(["--jira-site", self.site(), "--timeout-seconds"])
            .arg(timeout.to_string())
            .current_dir(startup_root)
            .env(
                "PATH",
                path_with_companion(env!("CARGO_BIN_EXE_jira-cli"), std::env::var_os("PATH")),
            )
            .env("JIRA_API_TOKEN", "fixture-secret")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .kill_on_drop(true);
        if let Some(dl) = download_root {
            cmd.arg("--download-root").arg(dl);
        }
        if ca {
            cmd.arg("--jira-ca-cert")
                .arg(self.root.path().join("ca.pem"));
        }
        if write {
            cmd.arg("--write");
        }
        cmd
    }

    fn native_cli(&self, with_source: bool, write: bool, timeout: u64) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"));
        if with_source {
            cmd.args(["--openapi-url", self.openapi.url()]);
        } else {
            cmd.arg("--download-root")
                .arg(self.root.path().join("downloads"));
        }
        cmd.args(["--jira-site", self.site(), "--timeout-seconds"])
            .arg(timeout.to_string())
            .arg("--jira-ca-cert")
            .arg(self.root.path().join("ca.pem"))
            .current_dir(self.root.path())
            .env("JIRA_API_TOKEN", "fixture-secret")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .kill_on_drop(true);
        if write {
            cmd.arg("--write");
        }
        cmd
    }

    fn cli_wrapper(
        &self,
        timeout_secs: u64,
        write: bool,
        with_download_root: bool,
    ) -> cmd_mcp::CliWrapper {
        let mut args = vec![
            "--jira-site".into(),
            self.site().to_owned(),
            "--jira-ca-cert".into(),
            self.root
                .path()
                .join("ca.pem")
                .to_string_lossy()
                .into_owned(),
            "--openapi-snapshot".into(),
            "snapshot-placeholder".into(),
            "--timeout-seconds".into(),
            "60".into(),
        ];
        let mut protected = vec![
            "--jira-site",
            "--jira-ca-cert",
            "--openapi-url",
            "--openapi-snapshot",
            "--timeout-seconds",
        ];
        if with_download_root {
            args.extend([
                "--download-root".into(),
                self.root
                    .path()
                    .join("downloads")
                    .to_string_lossy()
                    .into_owned(),
            ]);
            protected.push("--download-root");
        }
        if write {
            args.push("--write".into());
            protected.push("--write");
        }
        cmd_mcp::CliWrapper::from_executable(
            Path::new(env!("CARGO_BIN_EXE_jira-cli")),
            args,
            protected,
            Duration::from_secs(timeout_secs),
            "jira-e2e-wrapper",
        )
        .unwrap()
        .with_environment("JIRA_API_TOKEN", "fixture-secret")
        .with_startup_file(
            "--openapi-snapshot",
            &serde_json::to_vec(&openapi_fixture::synthetic_document()).unwrap(),
        )
        .unwrap()
    }

    async fn client(&self) -> Client {
        mcp::spawn_stdio(self.command(true)).await.unwrap()
    }
    async fn write_client(&self) -> Client {
        mcp::spawn_stdio(self.command_at(
            true,
            self.root.path(),
            Some(&self.root.path().join("downloads")),
            1,
            Some(self.openapi.url()),
            true,
        ))
        .await
        .unwrap()
    }
}

async fn handle_jira_request(
    req: MockRequest,
    origin: &str,
    foreign: &str,
    st: &SharedState,
) -> MockAction {
    let (method, target) = (req.method.as_str(), req.target.as_str());
    if method == "GET"
        && target == "/rest/api/2/myself"
        && st.stall_identity.load(Ordering::Acquire)
    {
        st.identity_requested.notify_one();
        return MockAction::PartialAndWait {
            raw_prefix: Vec::new(),
            raw_suffix: Vec::new(),
            release: Arc::clone(&st.release_identity),
            disconnected: Some(Arc::clone(&st.closed_identity)),
        };
    }
    if method == "PUT"
        && target.starts_with("/rest/api/2/issue/")
        && target.ends_with("/assignee")
        && st.stall_assignment.load(Ordering::Acquire)
    {
        st.assignment_requested.notify_one();
        return MockAction::PartialAndWait {
            raw_prefix: Vec::new(),
            raw_suffix: Vec::new(),
            release: Arc::clone(&st.release_assignment),
            disconnected: Some(Arc::clone(&st.closed_assignment)),
        };
    }
    if method == "GET" && target == "/rest/api/2/priority/response-overflow" {
        return overflow_stream_action(OVERFLOW_PREFIX, OVERFLOW_TAIL);
    }
    if method == "GET" && target == "/rest/api/2/myself" {
        let delay = *st.identity_delay.lock().unwrap();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        return st.identity_response.lock().unwrap().clone().into_action();
    }
    if method == "PUT" && target.starts_with("/rest/api/2/issue/") && target.ends_with("/assignee")
    {
        return st.assignment_response.lock().unwrap().clone().into_action();
    }
    if target.contains("/attachment/") && target.starts_with("/rest/") {
        let id = target.rsplit('/').next().unwrap();
        let content = match id {
            "5" => format!("{foreign}/secure/attachment/5/proof.bin"),
            "6" => format!("{origin}/rest/api/2/myself"),
            "7" => format!("{origin}/secure/attachment/7/a%2fb"),
            "8" => format!("{origin}/secure/attachment/8/a?x=y"),
            _ => format!("{origin}/secure/attachment/{id}/proof.bin"),
        };
        return MockAction::Respond(MockHttpResponse::json(
            "200 OK",
            &json!({"id":id,"content":content}),
        ));
    }
    if target.starts_with("/secure/attachment/2/") {
        let mut raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n".to_vec();
        raw.resize(raw.len() + 25 * 1024 * 1024 + 1, 42);
        return MockAction::Raw(raw);
    }
    if target.starts_with("/secure/attachment/3/") || target.contains("/slow") {
        return MockAction::PartialAndWait {
            raw_prefix: b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 100\r\nConnection: close\r\n\r\npartial".to_vec(),
            raw_suffix: Vec::new(), release: Arc::new(Notify::new()), disconnected: None,
        };
    }
    if target.starts_with("/secure/attachment/4/") {
        return MockAction::Raw(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 100\r\nConnection: close\r\n\r\npartial".to_vec());
    }
    if target.starts_with("/secure/attachment/9/") || target.contains("/redirect-test") {
        return MockAction::Respond(MockHttpResponse::redirect(&format!("{foreign}/capture")));
    }
    if target.starts_with("/secure/attachment/10/") {
        return MockAction::Respond(MockHttpResponse::text(
            "200 OK",
            "text/html",
            "<html>fixture attachment; do not execute</html>",
        ));
    }
    if ["11", "12", "13"]
        .iter()
        .any(|id| target.starts_with(&format!("/secure/attachment/{id}/")))
    {
        let complete = target.starts_with("/secure/attachment/11/");
        let stall_after = target.starts_with("/secure/attachment/13/");
        let len = if complete { 14 } else { 100 };
        return MockAction::PartialAndWait {
            raw_prefix: format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\npartial").into_bytes(),
            raw_suffix: if complete { b"ending!".to_vec() } else { Vec::new() },
            release: if stall_after { Arc::new(Notify::new()) } else { Arc::clone(&st.release_download) },
            disconnected: Some(Arc::clone(&st.closed_download)),
        };
    }
    if target.starts_with("/secure/") || target.contains("/binary") {
        return MockAction::Respond(MockHttpResponse::bytes(
            "200 OK",
            "application/octet-stream",
            vec![0, 1, 2, 255],
        ));
    }
    let resp = if target.contains("/failure") {
        MockHttpResponse::text("403 Forbidden", "application/json", "fixture-secret")
    } else if target.contains("diagnostic-large") {
        MockHttpResponse::json(
            "400 Bad Request",
            &json!({"errorMessages":["validation detail ".repeat(1500)]}),
        )
    } else if target.contains("diagnostic-overflow") {
        MockHttpResponse::bytes(
            "400 Bad Request",
            "application/json",
            vec![b'x'; 64 * 1024 + 1],
        )
    } else if target.contains("diagnostic-html") {
        MockHttpResponse::text(
            "400 Bad Request",
            "text/html",
            "<html>private content fixture-secret</html>",
        )
    } else if target.contains("diagnostic-malformed") {
        MockHttpResponse::text(
            "400 Bad Request",
            "application/json",
            "{broken fixture-secret",
        )
    } else if target.contains("diagnostic") {
        MockHttpResponse::text(
            "400 Bad Request",
            "application/json",
            r#"{"errorMessages":["Unknown function commentedBy; fixture-reader; fixture%2Dreader; fixture\u002dsecret; fixture%2Dsecret; Bearer another-secret; https://user:password@example.org/path?q=private-query"],"errors":{"jql":"Invalid syntax near fixture-reader","maxResults":"Invalid parameter value"},"request":"unrelated-private-data","stackTrace":"withheld"}"#,
        )
    } else if target.contains("/wire-large") {
        MockHttpResponse::bytes("200 OK", "text/plain", vec![b'x'; 2 * 1024 * 1024 + 1])
    } else if target.contains("/retained") {
        MockHttpResponse::json(
            "200 OK",
            &json!({"rows":(0..320).map(|i| json!({"index":i,"displayName":"Fixture User","message":format!("readable-λ-{i:03}-{}", "z".repeat(80)),"secret":"fixture-secret"})).collect::<Vec<_>>(),"fixture-secret":"fixture-secret"}),
        )
    } else if target.contains("/table") {
        MockHttpResponse::json(
            "200 OK",
            &json!({"body":format!("fixture_report:\n|column|{}|\n|value|end|", " ".repeat(20000))}),
        )
    } else if target.contains("/giant") {
        MockHttpResponse::json("200 OK", &json!({"giant":"x".repeat(1_100_000)}))
    } else if target.contains("/large") {
        MockHttpResponse::json("200 OK", &json!({"large":"λ🚀".repeat(7000)}))
    } else if target.contains("/key-collision") {
        MockHttpResponse::text(
            "200 OK",
            "application/json",
            r#"{"redactionProbe":{"prefix-fixture-secret-suffix":"collision-private-value","prefix-[REDACTED]-suffix":"existing-redacted-value"},"safe":"success-only-data"}"#,
        )
    } else if target.contains("/escaped") {
        MockHttpResponse::text(
            "200 OK",
            "application/json",
            r#"{"token":"fixture\u002dsecret","fixture\u002dsecret":"fixture\u002dsecret"}"#,
        )
    } else if target.contains("/malformed") {
        MockHttpResponse::text("200 OK", "application/json", "{broken")
    } else if target.contains("/text") {
        MockHttpResponse::text("200 OK", "text/plain", "hello fixture-secret")
    } else if target.starts_with("/rest/api/2/search?")
        && target.contains("fields=summary")
        && target.contains("maxResults=100")
    {
        MockHttpResponse::json(
            "200 OK",
            &json!({"startAt":0,"maxResults":100,"total":0,"issues":[]}),
        )
    } else {
        MockHttpResponse::json(
            "200 OK",
            &json!({"key":"TEST-123","summary":"fixture-secret","startAt":0,"maxResults":1}),
        )
    };
    MockAction::Respond(resp)
}

async fn send_cancellable_command(
    client: &Client,
    args: Value,
) -> rmcp::service::RequestHandle<rmcp::RoleClient> {
    let params = CallToolRequestParams::new("jira_command")
        .with_arguments(args.as_object().unwrap().clone());
    client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(params)),
            Default::default(),
        )
        .await
        .unwrap()
}

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// Documented routes and queries are authorized subject to fixed safety boundaries.
// Scenario: (JIRA-009-d) | specs/jira/spec.md#scenario-hostile-document-cannot-broaden-policy
// Dynamic endpoint tools respect write-only shadowing and the safety denylist.
// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Codemode exposes typed endpoint operations with the same authorization boundaries.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Generated schemas accept scalar arguments and calls retain policy checks.
// Proves: configured GET tools reach the fixed Jira server while blocked and write-only paths do not.
// Flow: start a custom OpenAPI fixture and codemode daemon, inspect tools, and call permitted and blocked endpoints.
#[tokio::test]
async fn dynamic_openapi_routes_and_tools() {
    let f = Fixture::start().await;
    assert!(
        output_text(&run_native_catalog(f.openapi.url(), 10).await)
            .contains("callable_endpoint_count: 181")
    );

    f.openapi.replace_document(json!({
        "openapi":"3.0.1","info":{"title":"Custom","version":"1"},
        "paths":{
            "/rest/api/3/widgets/{id}":{"get":{"operationId":"fetchWidget","parameters":[{"in":"path","name":"id","required":true,"schema":{"type":"string"}},{"in":"query","name":"view","required":true,"schema":{"type":"string"}}]}},
            "/rest/api/3/widgets/delete":{"post":{}},
            "/rest/agile/1.0/board":{"get":{"operationId":"listBoards"}},
            "/rest/api/2/search":{"get":{"operationId":"search_1","parameters":[{"in":"query","name":"jql","schema":{"type":"string"}},{"in":"query","name":"maxResults","schema":{"type":"integer","minimum":1,"maximum":100,"default":50}},{"in":"query","name":"bigLimit","schema":{"type":"integer","maximum":1e18}}]}},
            "/rest/api/2/applicationrole/{key}":{"get":{"operationId":"get_4"}},
            "/rest/api/2/issue/{issueIdOrKey}/properties/{propertyKey}":{"get":{"operationId":"getProperty"}},
            "/rest/api/2/comment/{commentId}/properties/{propertyKey}":{"get":{"operationId":"getProperty"}},
            "/rest/api/2/alpha":{"get":{"operationId":"getFoo"}},
            "/rest/api/2/beta":{"get":{"operationId":"get_foo"}},
            "/rest/api/2/a":{"get":{"operationId":"get"}},
            "/rest/api/2/z":{"get":{"operationId":"a"}},
            "/rest/api/2/{resource}":{"get":{"operationId":"readResource"}},
            "/rest/api/3/admin/{action}":{"get":{"operationId":"readAdmin"}},
            "/rest/api/3/scalars":{"get":{"operationId":"readScalars","parameters":[
                {"in":"query","name":"list","required":true,"description":"parameter description","schema":{"type":"array","items":{"type":"string"},"description":"schema description"}},
                {"in":"query","name":"identifier","required":true,"schema":{"$ref":"#/components/schemas/Identifier"}},
                {"in":"query","name":"choice","schema":{"type":"string","enum":["a","b"],"description":"fallback"}},
                {"in":"query","name":"invalid","schema":{"type":"string","enum":["a",null],"oneOf":[{"$ref":"#/components/schemas/Identifier"}]}},
                {"in":"query","name":"whole","schema":{"type":"integer","enum":[1,2]}},
                {"in":"query","name":"fraction","schema":{"type":"integer","enum":[1,1.5]}},
                {"in":"query","name":"flag","schema":{"type":"boolean","enum":[true,false]}},
                {"in":"query","name":"amount","schema":{"type":"number","enum":[1,1.5]}},
                {"in":"query","name":"object","schema":{"type":"object","properties":{"id":{"$ref":"#/components/schemas/Identifier"}}}}
            ]}}
        },
        "components":{"schemas":{"Identifier":{"type":"string"}}}
    }));
    let mut cmd = f.command(true);
    cmd.args(["--tool-mode", "codemode"]);
    let client = mcp::spawn_stdio(cmd).await.unwrap();
    let tools = mcp::list_tools(&client).await;
    let names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
    for present in [
        "jira_fetch_widget",
        "jira_list_boards",
        "jira_search",
        "jira_applicationrole_by_key",
        "jira_issue_properties_by_property_key",
        "jira_comment_properties_by_property_key",
        "jira_alpha",
        "jira_beta",
        "jira_a",
        "jira_read_jira_a",
    ] {
        assert!(names.contains(&present), "missing {present} in {names:?}");
    }
    for absent in [
        "jira_search_1",
        "jira_get_4",
        "jira_get_property",
        "jira_get_property_2",
        "jira_get_foo",
        "jira_a_2",
        "jira_get",
        "jira_catalog",
        "jira_command",
        "jira_admin_start",
        "jira_screens",
    ] {
        assert!(!names.contains(&absent), "unexpected {absent} in {names:?}");
    }
    let search_props = &tools
        .iter()
        .find(|t| t.name == "jira_search")
        .unwrap()
        .input_schema["properties"];
    assert_eq!(
        search_props["maxResults"],
        json!({"type":"integer","minimum":1,"maximum":100,"default":50})
    );
    assert_eq!(
        search_props["bigLimit"],
        json!({"type":"integer","maximum":1e18})
    );
    let scalar_schema = serde_json::to_value(
        &tools
            .iter()
            .find(|t| t.name == "jira_read_scalars")
            .unwrap()
            .input_schema,
    )
    .unwrap();
    let sp = &scalar_schema["properties"];
    assert_eq!(
        sp["list"],
        json!({"type":"string","description":"parameter description"})
    );
    assert_eq!(sp["identifier"], json!({"type":"string"}));
    assert_eq!(
        sp["choice"],
        json!({"type":"string","enum":["a","b"],"description":"fallback"})
    );
    assert_eq!(sp["invalid"], json!({"type":"string"}));
    assert_eq!(sp["whole"], json!({"type":"integer","enum":[1,2]}));
    assert_eq!(sp["fraction"], json!({"type":"integer"}));
    assert_eq!(sp["flag"], json!({"type":"boolean","enum":[true,false]}));
    assert_eq!(sp["amount"], json!({"type":"number","enum":[1,1.5]}));
    assert_eq!(sp["object"], json!({"type":"string"}));
    assert!(!scalar_schema.to_string().contains("$ref"));

    mcp::assert_rejected(&client, "jira_fetch_widget", json!({})).await;
    let before = f.requests().len();
    for (name, args) in [
        ("jira_fetch_widget", json!({"id":"delete","view":"x"})),
        ("jira_read_resource", json!({"resource":"email-templates"})),
        ("jira_read_resource", json!({"resource":"screens"})),
        ("jira_read_admin", json!({"action":"start"})),
        ("jira_read_admin", json!({"action":"apply-changes"})),
    ] {
        assert!(semantic_call(&client, name, args).await["error"].is_string());
    }
    assert_eq!(f.requests().len(), before);

    assert!(
        semantic_call(
            &client,
            "jira_read_scalars",
            json!({"list":"one,two","identifier":"abc"})
        )
        .await["error"]
            .is_null()
    );
    assert!(
        semantic_call(&client, "jira_read_admin", json!({"action":"status"})).await["error"]
            .is_null()
    );
    let _ = semantic_call(
        &client,
        "jira_fetch_widget",
        json!({"id":"123","view":"one two"}),
    )
    .await;
    let reqs = f.requests();
    for expected in [
        "GET /rest/api/3/scalars?identifier=abc&list=one%2Ctwo",
        "GET /rest/api/3/admin/status ",
        "GET /rest/api/3/widgets/123?view=one+two",
    ] {
        assert!(
            reqs.iter().any(|r| r.contains(expected)),
            "missing {expected} in {reqs:?}"
        );
    }
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Typed calls preserve read-only policy and encoding.
// Scenario: (JIRA-001-e) | specs/jira/spec.md#scenario-strict-read-only-execution-policy
// Unknown routes are rejected before contacting Jira.
// Requirement: (JIRA-003) | specs/jira/spec.md#requirement-jira-003-progressive-catalog
// Codemode exposes source-derived endpoint tools rather than the direct adapter.
// Scenario: (JIRA-003-b) | specs/jira/spec.md#scenario-search-and-exact-endpoint-details
// Discovered endpoint tools enforce the same GET safety policy and startup write gate.
// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: Jira mode-specific tools expose typed JSON and downloads while retaining read and write policies.
// Flow: launch each mode against TLS, inspect tools, invoke fixture operations, and reject requests outside startup policy.
#[tokio::test]
async fn semantic_tool_mode_and_policies() {
    tool_mode::verify_startup(env!("CARGO_BIN_EXE_jira-rest-mcp"));

    let f = Fixture::start().await;
    for (mode, write) in [
        (None, false),
        (Some("direct"), false),
        (Some("codemode"), false),
        (Some("codemode"), true),
    ] {
        let mut cmd = f.command(true);
        if let Some(m) = mode {
            cmd.args(["--tool-mode", m]);
        }
        if write {
            cmd.arg("--write");
        }
        let client = mcp::spawn_stdio(cmd).await.unwrap();
        let tools = mcp::list_tools(&client).await;
        let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
        names.sort();
        if mode != Some("codemode") {
            assert_eq!(names, ["jira_command", "jira_jql_watch"]);
            assert_eq!(cat(&client, json!({})).await["cli"]["tool"], "jira_command");
            assert!(get_path(&client, "/rest/api/2/issue/TEST-123").await["data"].is_object());
            continue;
        }
        for name in [
            "jira_issue_by_issue_id_or_key",
            "jira_download_attachment",
            "jira_jql_watch",
        ] {
            assert!(names.iter().any(|n| n == name));
        }
        assert_eq!(names.iter().any(|n| n == "jira_assign_self"), write);
        let mut desc_checks: Vec<(&str, &[&str])> = vec![
            (
                "jira_download_attachment",
                &["filename", "path", "bytes", "error"],
            ),
            (
                "jira_jql_watch",
                &["watch_id", "state", "matches", "plain text"],
            ),
        ];
        if write {
            desc_checks.push((
                "jira_assign_self",
                &["issue", "accepted", "message", "error"],
            ));
        }
        for (name, keys) in desc_checks {
            let desc = tools
                .iter()
                .find(|t| t.name == name)
                .unwrap()
                .description
                .as_deref()
                .unwrap();
            for k in keys {
                assert!(desc.contains(k), "{desc}");
            }
        }
        let mut removed = vec!["jira_command", "jira_get", "jira_catalog"];
        if !write {
            removed.push("jira_assign_self");
        }
        for name in removed {
            let err = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new(name).with_arguments(
                        json!({"issue":"TEST-123","args":[]})
                            .as_object()
                            .unwrap()
                            .clone(),
                    ),
                )
                .await
                .unwrap_err();
            assert!(err.to_string().contains("Unknown tool"));
        }
        assert_eq!(
            semantic_call(
                &client,
                "jira_issue_by_issue_id_or_key",
                json!({"issueIdOrKey":"TEST-123","fields":"summary"})
            )
            .await["data"]["key"],
            "TEST-123"
        );
        let before = f.requests().len();
        let denied = semantic_call(
            &client,
            "jira_issue_by_issue_id_or_key",
            json!({"issueIdOrKey":"../assignee"}),
        )
        .await;
        assert!(denied["error"].is_string() && denied.get("output").is_none());
        assert_eq!(f.requests().len(), before);
        mcp::assert_rejected(
            &client,
            "jira_issue_by_issue_id_or_key",
            json!({"issueIdOrKey":"TEST-123","extra":true}),
        )
        .await;

        let downloaded = semantic_call(
            &client,
            "jira_download_attachment",
            json!({"attachment_id":"1","save_as":if write {"second.bin"} else {"first.bin"}}),
        )
        .await;
        assert_eq!(downloaded["bytes"], 4);
        assert!(downloaded["filename"].is_string() && downloaded["path"].is_string());
        let bad_dl = semantic_call(
            &client,
            "jira_download_attachment",
            json!({"attachment_id":"1","save_as":"../escape"}),
        )
        .await;
        assert!(bad_dl["error"].is_string() && bad_dl.get("output").is_none());
        if write {
            let assigned =
                semantic_call(&client, "jira_assign_self", json!({"issue":"TEST-123"})).await;
            assert_eq!(
                (&assigned["accepted"], &assigned["issue"]),
                (&json!(true), &json!("TEST-123"))
            );
            assert!(assigned["message"].is_string());
            let failed =
                semantic_call(&client, "jira_assign_self", json!({"issue":"../bad"})).await;
            assert!(failed["error"].is_string() && failed.get("output").is_none());
        }
        let watch = semantic_call(
            &client,
            "jira_jql_watch",
            json!({"action":"create","jql":"project = TEST"}),
        )
        .await;
        assert!(
            watch["watch_id"].is_string()
                && watch["state"].is_string()
                && watch["matches"].is_array()
        );
        assert_eq!(
            semantic_call(
                &client,
                "jira_jql_watch",
                json!({"action":"cancel","watch_id":watch["watch_id"]})
            )
            .await["state"],
            "cancelled"
        );
    }
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// GET is authenticated internally and arguments cannot override its boundary.
// Scenario: (JIRA-001-a) | specs/jira/spec.md#scenario-bearer-get-and-query-encoding
// A real TLS endpoint observes the internally supplied Bearer token and encoded query.
// Scenario: (JIRA-001-b) | specs/jira/spec.md#scenario-url-and-schema-escapes-fail-closed
// Invalid paths and caller headers/methods are rejected before network access.
// Scenario: (JIRA-001-c) | specs/jira/spec.md#scenario-redirects-tls-and-secrets-are-contained
// Redirect targets are not contacted, untrusted TLS fails, and colliding redacted keys withhold partial results.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// Jira uses the shared default stdio boundary.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The production binary is launched without --bind.
// Proves: real MCP GET is fixed-origin, Bearer-authenticated and read-only; colliding credential-redacted keys withhold the complete result without exposing keys, values or partial data.
// Flow: launch TLS fixtures and production server, GET, reject bypasses, exercise redirect/TLS/secret and collision handling, inspect logs and close.
#[tokio::test]
async fn get_isolation_and_authentication() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let val = call(&c, "jira_get", json!({"path":"/rest/api/2/issue/TEST-123","query":{"fields":"summary,status","properties":"a & b=https://evil/#x"}})).await;
    assert_eq!(
        (&val["data"]["key"], &val["data"]["summary"]),
        (&json!("TEST-123"), &json!("[REDACTED]"))
    );
    let req = &f.requests()[0];
    assert!(
        req.starts_with("GET ")
            && req.contains("properties=a+%26+b%3Dhttps%3A%2F%2Fevil%2F%23x")
            && req.contains("authorization: Bearer fixture-secret")
            && !req.to_ascii_lowercase().contains("x-experimentalapi:")
    );

    for path in [
        "https://evil/rest/api/2/myself",
        "//evil/rest/api/2/myself",
        "/rest/api/3/myself",
        "/rest/api/2/../myself",
        "/rest/api/2/%2e%2e/myself",
        "/rest/api/2/%252e/myself",
        "/rest/api/2/a?x=y",
        "/rest/api/2/a#x",
        "/rest/api/2/a\\b",
        "/rest/api/2//a",
        "/secure/attachment/1/file",
    ] {
        assert!(call(&c, "jira_get", json!({"path":path})).await["error"].is_string());
    }
    for extra in [
        json!({"method":"POST"}),
        json!({"headers":{"Authorization":"bad"}}),
        json!({"token":"bad"}),
        json!({"url":"https://evil"}),
    ] {
        let mut args = json!({"path":"/rest/api/2/myself"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        rejected_schema(&c, "jira_get", args).await;
    }
    for args in [
        json!({}),
        json!({"path":"/rest/api/2/myself","save_as":"file"}),
        json!({"path":"/rest/api/2/myself","attachment_id":"1","save_as":"file"}),
        json!({"attachment_id":"1","save_as":"file","query":{"fields":"summary"}}),
    ] {
        assert!(call(&c, "jira_get", args).await["error"].is_string());
    }
    assert_eq!(f.requests().len(), 1);
    for (path, key) in [
        ("/rest/api/2/issue/TEST-123", "updateHistory"),
        ("/rest/api/2/user/duplicated/count", "flush"),
        ("/rest/api/2/user/duplicated/list", "flush"),
        ("/rest/api/2/issue/TEST-123", "UPDATEHISTORY"),
    ] {
        for value in ["true", "TRUE", "1", "yes", "", " false "] {
            assert!(
                call(&c, "jira_get", json!({"path":path,"query":{(key):value}})).await["error"]
                    .as_str()
                    .unwrap()
                    .contains("Read-only GET")
            );
        }
    }
    assert_eq!(f.requests().len(), 1);
    assert!(
        get(
            &c,
            json!({"path":"/rest/api/2/issue/TEST-123","query":{"updateHistory":"false"}})
        )
        .await["data"]
            .is_object()
    );
    assert!(f.requests()[1].contains("updateHistory=false"));
    for path in ["redirect-test", "failure"] {
        let v = get_path(&c, &format!("/rest/api/2/priority/{path}")).await;
        assert!(v["error"].is_string() && !v.to_string().contains("fixture-secret"));
    }
    for path in ["escaped", "text"] {
        let v = get_path(&c, &format!("/rest/api/2/priority/{path}"))
            .await
            .to_string();
        assert!(!v.contains("fixture-secret") && v.contains("[REDACTED]"));
    }
    let col = get_path(&c, "/rest/api/2/priority/key-collision").await;
    assert!(col["error"].is_string() && col.get("data").is_none());
    let col_txt = col.to_string();
    for w in [
        "fixture-secret",
        "prefix-",
        "collision-private-value",
        "existing-redacted-value",
        "success-only-data",
    ] {
        assert!(!col_txt.contains(w));
    }
    assert!(f.rogue.requests().is_empty());
    let mut untrusted = mcp::spawn_stdio(f.command(false)).await.unwrap();
    assert!(get_path(&untrusted, "/rest/api/2/myself").await["error"].is_string());
    untrusted.close().await.unwrap();
    c.close().await.unwrap();
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Only the pinned documented read surface can reach the Jira HTTP boundary.
// Scenario: (JIRA-001-e) | specs/jira/spec.md#scenario-strict-read-only-execution-policy
// Mutating/ambiguous GETs, unknown/write-only routes and parameter/method overrides fail before HTTP.
// Proves: rejected write attempts emit no requests, while permitted operations emit GET only.
// Flow: launch loopback TLS fixture, try unsafe methods/routes/queries, assert no traffic, perform supported reads and inspect every wire request.
#[tokio::test]
async fn strict_read_only_policy() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    for path in [
        "/rest/api/2/unknown-read",
        "/rest/api/2/issue/archive",
        "/rest/api/2/issue/bulk",
        "/rest/api/2/issue/TEST-123/archive",
        "/rest/api/2/issue/TEST-123/notify",
        "/rest/api/2/screens/addToDefault/summary",
        "/rest/api/2/worklog/list",
        "/rest/api/2/settings/baseUrl",
        "/rest/api/2/cluster/zdu/start",
        "/rest/api/2/email-templates",
        "/rest/api/2/screens",
    ] {
        let res = call(&c, "jira_get", json!({"path":path})).await;
        assert!(res["error"].is_string(), "{path}");
        if path == "/rest/api/2/email-templates" {
            assert_eq!(
                res["error"],
                "This GET creates a ZIP file on the Jira server; blocked by the read-only policy."
            );
        } else if path == "/rest/api/2/screens" {
            assert_eq!(
                res["error"],
                "Upstream GET description/responses describe adding a field; ambiguous remote mutation is blocked."
            );
        }
    }
    for method in [
        "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT", "GET",
    ] {
        rejected_schema(
            &c,
            "jira_get",
            json!({"path":"/rest/api/2/issue/TEST-123","method":method}),
        )
        .await;
    }
    for key in [
        "_method",
        "method",
        "os_authType",
        "unknown",
        "flush",
        "updatehistory",
    ] {
        assert!(
            call(
                &c,
                "jira_get",
                json!({"path":"/rest/api/2/issue/TEST-123","query":{(key):"false"}})
            )
            .await["error"]
                .is_string()
        );
    }
    for extra in [
        json!({"body":{"fields":{"summary":"changed"}}}),
        json!({"command":"curl"}),
        json!({"headers":{"X-HTTP-Method-Override":"DELETE"}}),
    ] {
        let mut args = json!({"path":"/rest/api/2/issue/TEST-123"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        rejected_schema(&c, "jira_get", args).await;
    }
    assert!(f.requests().is_empty());
    for args in [
        json!({"path":"/rest/api/2/issue/TEST-123","query":{"updateHistory":"false"}}),
        json!({"path":"/rest/api/2/search","query":{"jql":"project = TEST","startAt":"0","maxResults":"1"}}),
        json!({"path":"/rest/api/2/user/duplicated/count","query":{"flush":"false"}}),
        json!({"path":"/rest/api/2/user/duplicated/list","query":{"flush":"FALSE"}}),
        json!({"path":"/rest/api/2/priority/123"}),
    ] {
        assert!(call(&c, "jira_get", args).await["data"].is_object());
    }
    let reqs = f.requests();
    assert_eq!(reqs.len(), 5);
    assert!(
        reqs.iter()
            .all(|r| r.starts_with("GET ") && !r.contains("x-http-method-override"))
    );
    c.close().await.unwrap();
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// REST responses exceeding 16 MiB fail explicitly with a redacted diagnostic tail.
// Scenario: (JIRA-001-d) | specs/jira/spec.md#scenario-response-bounds-and-pagination-guidance
// Oversized bodies report incompleteness and cause while invalid/stalled responses fail safely.
// Requirement: (JIRA-005) | specs/jira/spec.md#requirement-jira-005-complete-response-output
// REST overflow returns an explicitly incomplete diagnostic tail rather than partial data.
// Scenario: (JIRA-005-b) | specs/jira/spec.md#scenario-overflow-returns-a-redacted-tail
// Oversized response diagnostics retain a redacted tail within the bounded result.
// Requirement: (CMD-001) | specs/cmd/spec.md#requirement-cmd-001-bounded-timeout-parser
// Jira uses the shared timeout parser.
// Scenario: (CMD-001-a) | specs/cmd/spec.md#scenario-valid-timeout-values-are-accepted
// One second is accepted and bounds a stalled HTTP body.
// Proves: invalid bodies fail explicitly, a configured deadline bounds a stalled response, later valid reads succeed, and an oversized HTTPS response yields an explicit incomplete error with a redacted tail and no partial data.
// Flow: issue binary, malformed, stalled and valid-search GETs through the production adapter, then request a streamed >16 MiB JSON response through the native CLI with a longer deadline; assert the overflow cause, redacted tail, no token/partial data and exact request count, close the MCP client.
#[tokio::test]
async fn response_limits_and_guidance() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    for path in ["binary", "slow", "malformed"] {
        let started = tokio::time::Instant::now();
        let v = get_path(&c, &format!("/rest/api/2/priority/{path}")).await;
        assert!(v["error"].is_string() && v.to_string().len() < 32768);
        if path == "slow" {
            assert!(
                err_str(&v).contains("timed out") && started.elapsed() < Duration::from_secs(4)
            );
        }
    }
    assert!(get(&c, json!({"path":"/rest/api/2/search","query":{"startAt":"0","maxResults":"1","fields":"key"}})).await["data"].is_object());

    let out_path = f.root.path().join("oversized-output.yaml");
    let status = tokio::time::timeout(
        Duration::from_secs(90),
        f.native_cli(true, false, 60)
            .args(["get", "--path", "/rest/api/2/priority/response-overflow"])
            .stdin(Stdio::null())
            .stdout(Stdio::from(fs::File::create(&out_path).unwrap()))
            .stderr(Stdio::null())
            .status(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!status.success());
    assert_overflow_yaml(
        &out_path,
        "Jira response output limit exceeded",
        "fixture-secret",
    );
    assert_eq!(f.requests().len(), 5);
    c.close().await.unwrap();
}

// Requirement: (JIRA-005) | specs/jira/spec.md#requirement-jira-005-complete-response-output
// Complete redacted response data is returned in the originating call.
// Scenario: (JIRA-005-a) | specs/jira/spec.md#scenario-complete-json-without-refetching
// Row extent and redaction, complete Unicode and table strings, and request counts are checked without auxiliary inspection.
// Scenario: (JIRA-005-c) | specs/jira/spec.md#scenario-direct-readable-structured-text
// REST payloads contain nested JSON values without an encoded output string.
// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Large successful REST responses remain complete below the safety ceiling.
// Scenario: (JIRA-001-d) | specs/jira/spec.md#scenario-response-bounds-and-pagination-guidance
// A valid large response is returned without presentation truncation.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// REST payloads use readable structured fields and literal multiline values.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// The production tool returns YAML text without a JSON wrapper.
// Proves: row extent and redaction plus complete large Unicode and table strings arrive as readable text after one remote request per call.
// Flow: fetch rows, Unicode text and a whitespace-heavy table, assert non-JSON text, row-count/redaction checks, exact complete Unicode/table strings and request counts, close.
#[tokio::test]
async fn complete_response_output() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let res = get_path(&c, "/rest/api/2/priority/retained").await;
    assert!(!res.to_string().contains("fixture-secret"));
    assert_eq!(res["data"]["rows"].as_array().unwrap().len(), 320);
    assert_eq!(res["data"]["[REDACTED]"], "[REDACTED]");
    assert_eq!(f.requests().len(), 1);
    assert_eq!(
        get_path(&c, "/rest/api/2/priority/large").await["data"]["large"],
        "λ🚀".repeat(7000)
    );
    assert_eq!(
        get_path(&c, "/rest/api/2/priority/table").await["data"]["body"],
        format!(
            "fixture_report:\n|column|{}|\n|value|end|",
            " ".repeat(20000)
        )
    );
    assert_eq!(f.requests().len(), 3);
    c.close().await.unwrap();
}

// Requirement: (JIRA-002) | specs/jira/spec.md#requirement-jira-002-confined-downloads
// Attachment mode obtains a content URL from REST metadata, not the caller.
// Scenario: (JIRA-002-a) | specs/jira/spec.md#scenario-metadata-to-confined-file
// Bytes/private mode are correct; root replacement fails without a misleading saved path.
// Scenario: (JIRA-002-b) | specs/jira/spec.md#scenario-destination-and-content-url-escapes-are-rejected
// Unsafe names/IDs/content URLs, redirects, symlinks and overwrites fail safely.
// Scenario: (JIRA-002-c) | specs/jira/spec.md#scenario-partial-downloads-are-cleaned-up
// Unknown-length overflow, truncation and deadline failures remove partial files.
// Requirement: (JIRA-005) | specs/jira/spec.md#requirement-jira-005-complete-response-output
// Download metadata is directly returned as readable structured text.
// Scenario: (JIRA-005-c) | specs/jira/spec.md#scenario-direct-readable-structured-text
// Successful downloads have direct typed metadata rather than a JSON string wrapper.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Download metadata uses readable structured fields.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// The production tool returns YAML metadata without a JSON wrapper.
// Proves: Data Center downloads remain bounded, fixed-origin and descriptor-confined with readable metadata.
// Flow: download via metadata, verify file/mode, attempt URL and filesystem escapes, fail streams and replace root pathname.
#[tokio::test]
async fn attachment_mode_safety() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let root = f.root.path().join("downloads");
    let val = dl(&c, "1", "proof.bin").await;
    assert_eq!(
        val,
        json!({"filename":"proof.bin","path":root.join("proof.bin"),"bytes":4})
    );
    assert_eq!(fs::read(root.join("proof.bin")).unwrap(), [0, 1, 2, 255]);
    assert_eq!(
        fs::metadata(root.join("proof.bin"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(
        f.requests()[0].contains("GET /rest/api/2/attachment/1 ")
            && f.requests()[1].contains("GET /secure/attachment/1/proof.bin ")
    );

    let outside = f.root.path().join("outside");
    fs::write(&outside, "keep").unwrap();
    symlink(&outside, root.join("link")).unwrap();
    for name in [
        "proof.bin",
        "link",
        "../outside",
        "/tmp/file",
        "a/b",
        "a\\b",
        ".",
        "..",
        "",
        "x:y",
    ] {
        assert!(dl(&c, "1", name).await["error"].is_string());
    }
    for id in ["0", "-1", "https://evil", "../1", "1?x=y"] {
        assert!(dl(&c, id, "safe.bin").await["error"].is_string());
    }
    for id in ["2", "3", "4", "5", "6", "7", "8", "9"] {
        let name = format!("failed-{id}");
        assert!(dl(&c, id, &name).await["error"].is_string());
        assert!(!root.join(name).exists());
    }
    assert!(f.rogue.requests().is_empty());
    assert_eq!(fs::read_to_string(outside).unwrap(), "keep");
    // SAFETY: geteuid has no pointer arguments or preconditions.
    if unsafe { libc::geteuid() } != 0 {
        fs::set_permissions(&root, fs::Permissions::from_mode(0o500)).unwrap();
        let denied = dl(&c, "1", "denied.bin").await;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            err_str(&denied).contains("permission denied") && !root.join("denied.bin").exists()
        );
    }
    fs::rename(&root, f.root.path().join("pinned")).unwrap();
    symlink(f.root.path(), &root).unwrap();
    assert!(err_str(&dl(&c, "1", "pinned.bin").await).contains("root pathname changed"));
    assert!(
        !f.root.path().join("pinned/pinned.bin").exists()
            && !f.root.path().join("pinned.bin").exists()
    );
    assert!(f.requests().iter().all(|r| r.starts_with("GET ")));
    c.close().await.unwrap();
}

// Requirement: (JIRA-002) | specs/jira/spec.md#requirement-jira-002-confined-downloads
// Roots are resolved and pinned at startup, not selected by the client.
// Scenario: (JIRA-002-d) | specs/jira/spec.md#scenario-startup-cwd-default-and-explicit-override
// A .git-file linked worktree is the omitted startup root; explicit roots still override it and replacement cannot redirect writes.
// Proves: attachment downloads go only beneath the linked-worktree startup root or explicit override, with existing descriptor pinning intact.
// Flow: create a real linked worktree, launch production fixture servers with default/explicit roots, verify private bytes under only the selected directory, reject collisions, replace the pinned worktree path and verify cleanup.
#[tokio::test]
async fn default_download_root_and_override() {
    let f = Fixture::start().await;
    let wt_parent = TempDir::new().unwrap();
    let wt = wt_parent.path().join("linked");
    let repo = f.root.path().join("main-checkout");
    let _linked = LinkedWorktree::create_at(&repo, &wt);
    assert!(wt.join(".git").is_file());

    let mut default =
        mcp::spawn_stdio(f.command_at(true, &wt, None, 1, Some(f.openapi.url()), false))
            .await
            .unwrap();
    let res = dl(&default, "10", "default.html").await;
    let path = wt.canonicalize().unwrap().join("default.html");
    assert_eq!(res["path"], path.to_str().unwrap());
    assert_eq!(res["bytes"], fs::metadata(&path).unwrap().len());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::read(&path).unwrap(),
        b"<html>fixture attachment; do not execute</html>"
    );
    assert!(
        !f.root.path().join("default.html").exists()
            && !repo.join("default.html").exists()
            && !f.root.path().join("downloads/default.html").exists()
    );
    assert!(err_str(&dl(&default, "1", "default.html").await).contains("already exists"));

    let mut explicit = f.client().await;
    assert_eq!(
        dl(&explicit, "1", "override.bin").await["path"],
        f.root
            .path()
            .join("downloads/override.bin")
            .to_str()
            .unwrap()
    );
    assert!(!f.root.path().join("override.bin").exists());
    explicit.close().await.unwrap();

    let parent = TempDir::new().unwrap();
    let moved = parent.path().join("moved");
    fs::rename(&wt, &moved).unwrap();
    symlink(parent.path(), &wt).unwrap();
    assert!(err_str(&dl(&default, "1", "pinned.bin").await).contains("root pathname changed"));
    assert!(!moved.join("pinned.bin").exists() && !parent.path().join("pinned.bin").exists());
    default.close().await.unwrap();
}

// Requirement: (JIRA-002) | specs/jira/spec.md#requirement-jira-002-confined-downloads
// Saved-path verification and cleanup must not act on a known replacement.
// Scenario: (JIRA-002-e) | specs/jira/spec.md#scenario-destination-replacement-during-streaming
// Replacing the basename during success, truncation or cancellation does not produce misleading success or remove replacement data.
// Proves: download completion checks the created file's identity and cleanup leaves known replacement files/symlinks untouched.
// Flow: pause real HTTPS streams after file creation, replace destinations with a symlink/file, complete/truncate/time out requests, verify errors and preserved replacement data, close servers.
#[tokio::test]
async fn destination_replacement_during_streaming() {
    let f = Fixture::start().await;
    let root = f.root.path().join("downloads");
    let outside = f.root.path().join("outside");
    fs::write(&outside, "keep outside").unwrap();
    for id in ["11", "12", "13"] {
        let mut client =
            mcp::spawn_stdio(f.command_with_timeout(true, true, if id == "13" { 1 } else { 10 }))
                .await
                .unwrap();
        let task = spawn_command_call(
            &client,
            cli_arguments("jira_get", json!({"attachment_id":id,"save_as":"race.bin"})),
        );
        let path = root.join("race.bin");
        wait_until(Duration::from_secs(5), || {
            fs::metadata(&path).is_ok_and(|m| m.len() >= 7)
        })
        .await;
        fs::rename(&path, root.join(format!("moved-{id}"))).unwrap();
        if id == "11" {
            symlink(&outside, &path).unwrap();
        } else {
            fs::write(&path, "keep replacement").unwrap();
        }
        f.state.release_download.notify_one();
        let res = tokio::time::timeout(Duration::from_secs(15), task)
            .await
            .unwrap()
            .unwrap();
        assert!(res["error"].is_string(), "{res}");
        if id == "11" {
            assert!(err_str(&res).contains("destination changed"));
            assert!(
                fs::symlink_metadata(&path)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), "keep outside");
        } else {
            assert_eq!(fs::read_to_string(&path).unwrap(), "keep replacement");
        }
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep outside");
        fs::remove_file(&path).unwrap();
        client.close().await.unwrap();
    }
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Jira validation details are sanitized before returning the complete result.
// Scenario: (JIRA-001-f) | specs/jira/spec.md#scenario-sanitized-validation-diagnostics
// Structured errors distinguish unknown functions/syntax/parameters without exposing credentials or echoed literals.
// Proves: The initial failing search returns redacted details after exactly one request; later JQL and response-body variants are checked for nonrecursive/bounded rendering, diagnostic retention, or safe unknown-cause errors.
// Flow: launch the TLS fixture and production MCP, issue the initial failing search and assert its redacted diagnostics plus one recorded request, then exercise later JQL and large/overflow/HTML/malformed responses using their focused assertions before closing.
#[tokio::test]
async fn sanitized_validation_diagnostics() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let res = wire_call(&c, "jira_get", json!({"path":"/rest/api/2/search","query":{"jql":"issue in commentedBy(\"fixture-reader\") AND text ~ \"diagnostic\""}})).await;
    assert!(res["error"].as_str().unwrap().contains("HTTP 400"));
    let full = res.to_string();
    for ok in [
        "Unknown function commentedBy",
        "Invalid syntax",
        "Invalid parameter",
    ] {
        assert!(full.contains(ok));
    }
    for sec in [
        "fixture-secret",
        "fixture%2Dsecret",
        "another-secret",
        "password",
        "fixture-reader",
        "fixture%2Dreader",
        "private-query",
        "unrelated-private-data",
        "stackTrace",
    ] {
        assert!(!full.contains(sec), "{sec}");
    }
    assert_eq!(f.requests().len(), 1);
    let ext = call(&c, "jira_get", json!({"path":"/rest/api/2/search","query":{"jql":"issueFunction in commented(\"by fixture-reader after 2026-01-01\") AND key = diagnostic"}})).await;
    assert!(
        !ext.to_string().contains("fixture-reader")
            && ext["error"]
                .as_str()
                .unwrap()
                .contains("Unknown function commentedBy")
    );
    let short = call(&c, "jira_get", json!({"path":"/rest/api/2/search","query":{"jql":"text ~ \"diagnostic\" AND text ~ \"R\" AND text ~ \"REDACTED\""}})).await.to_string();
    assert!(!short.contains("[[") && short.len() < 4096);
    assert!(
        err_str(&get_path(&c, "/rest/api/2/priority/diagnostic-large").await).len() > 16 * 1024
    );
    for suffix in ["overflow", "html", "malformed"] {
        let r = get_path(&c, &format!("/rest/api/2/priority/diagnostic-{suffix}")).await;
        assert!(
            err_str(&r).contains("cause unknown")
                && !r.to_string().contains("fixture-secret")
                && !r.to_string().contains("private content")
        );
    }
    c.close().await.unwrap();
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Structured JQL travels as data with one HTTP encoding pass.
// Scenario: (JIRA-001-a) | specs/jira/spec.md#scenario-bearer-get-and-query-encoding
// Quotes, backslashes, Unicode and reserved characters survive the production GET boundary.
// Requirement: (JIRA-003) | specs/jira/spec.md#requirement-jira-003-progressive-catalog
// Endpoint guidance distinguishes minimal projections, deployment discovery, JQL, pagination and chronology.
// Scenario: (JIRA-003-c) | specs/jira/spec.md#scenario-endpoint-specific-query-and-inspection-guidance
// Exact endpoints disclose projections/defaults, separate JQL/REST sorting, workflow, discovery limits and diagnostics.
// Proves: agents receive local endpoint guidance and documented examples/plain JQL reach Jira unchanged, without injected defaults.
// Flow: launch fixture and production MCP, inspect issue/search/comments/discovery/user guidance, execute examples and escaped JQL, verify decoded requests and an unprojected legacy call, close.
#[tokio::test]
async fn query_guidance_and_encoding() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let search = call(&c, "jira_catalog", json!({"path":"/rest/api/2/search"})).await;
    assert!(
        search["version_kind"]
            .as_str()
            .unwrap()
            .contains("metadata only")
    );
    let g = &search["guidance"];
    assert!(
        g["parameters_vs_jql"]
            .as_str()
            .unwrap()
            .contains("ORDER BY")
    );
    assert_eq!(
        g["latest_tickets_commented_by_user"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    for p in ["updateAuthor", "created", "latest", "visibility"] {
        assert!(
            g["latest_tickets_commented_by_user"]
                .to_string()
                .contains(p)
        );
    }
    assert!(
        g["functions"].as_str().unwrap().contains("unconfirmed")
            && g["extension_date_identity_limits"]
                .as_str()
                .unwrap()
                .contains("remain unproved")
    );
    assert_eq!(g["extension_date_examples"].as_array().unwrap().len(), 2);
    assert!(
        g["diagnostics"].as_str().unwrap().contains("cause unknown")
            && g["cost_and_completeness"]
                .as_str()
                .unwrap()
                .contains("does NOT expose POST")
    );
    assert_eq!(
        call(
            &c,
            "jira_catalog",
            json!({"path":"/rest/api/2/issue/{issueIdOrKey}/comment"})
        )
        .await["guidance"]["example"]["query"]["orderBy"],
        "-created"
    );
    for path in [
        "/rest/api/2/serverInfo",
        "/rest/api/2/jql/autocompletedata",
        "/rest/api/2/jql/autocompletedata/suggestions",
        "/rest/api/2/user/search",
    ] {
        assert!(call(&c, "jira_catalog", json!({"path":path})).await["guidance"].is_object());
    }
    assert!(f.requests().is_empty());

    let jql =
        r#"project = TEST AND text ~ "λ + & % \"quoted\" \\ path" ORDER BY updated DESC, key ASC"#;
    get(&c, json!({"path":"/rest/api/2/search","query":{"jql":jql,"fields":"key,updated","maxResults":"1","startAt":"0"}})).await;
    let qp: BTreeMap<_, _> = parse_request_url(&f.requests()[0])
        .query_pairs()
        .into_owned()
        .collect();
    assert_eq!(
        (
            qp["jql"].as_str(),
            qp["fields"].as_str(),
            qp["startAt"].as_str()
        ),
        (jql, "key,updated", "0")
    );

    let issue = cat(&c, json!({"path":"/rest/api/2/issue/{issueIdOrKey}"})).await;
    let sel = issue["guidance"]["response_selection"].as_str().unwrap();
    for t in [
        "fields",
        "expand",
        "*all",
        "*navigable",
        "comment",
        "changelog",
    ] {
        assert!(sel.contains(t));
    }
    assert_eq!(
        issue["guidance"]["projections"].as_array().unwrap().len(),
        6
    );
    assert!(
        g["response_selection"]
            .as_str()
            .unwrap()
            .contains("maxResults")
            && g["counts"]
                .as_str()
                .unwrap()
                .contains("cannot establish an exact total")
    );

    let custom = cat(&c, json!({"path":"/rest/api/2/customFields"})).await;
    let mut examples = issue["guidance"]["examples"].as_array().unwrap().clone();
    examples.extend([
        g["identification_example"].clone(),
        g["count_fallback_example"].clone(),
        custom["guidance"]["example"].clone(),
        json!({"path":"/rest/api/2/issue/TEST-123"}),
    ]);
    for ex in examples {
        let before = f.requests().len();
        assert!(get(&c, ex.clone()).await["data"].is_object());
        let reqs = f.requests();
        assert_eq!(reqs.len(), before + 1);
        let url = parse_request_url(reqs.last().unwrap());
        assert_eq!(url.path(), ex["path"].as_str().unwrap());
        let actual: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
        let expected: BTreeMap<String, String> =
            serde_json::from_value(ex.get("query").cloned().unwrap_or(json!({}))).unwrap();
        assert_eq!(actual, expected);
    }
    c.close().await.unwrap();
}

// Requirement: (JIRA-003) | specs/jira/spec.md#requirement-jira-003-progressive-catalog
// Catalog-only Jira startup exposes the command adapter without Jira credentials and uses a configured documentation source.
// Scenario: (JIRA-003-a) | specs/jira/spec.md#scenario-catalog-overview
// Catalog-only discovery returns the scoped overview and minimal request guidance after one bounded source fetch.
// Scenario: (JIRA-003-b) | specs/jira/spec.md#scenario-search-and-exact-endpoint-details
// Documented GET summaries paginate and exact templates disclose source parameters/examples and safety status.
// Requirement: (JIRA-005) | specs/jira/spec.md#requirement-jira-005-complete-response-output
// Catalog payloads are directly returned as readable structured text.
// Scenario: (JIRA-005-c) | specs/jira/spec.md#scenario-direct-readable-structured-text
// Configured-source catalog objects are directly parseable without an output string wrapper.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Catalog pages use readable structured fields.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// The source-backed tool returns YAML fields without a JSON wrapper.
// Proves: progressive documentation is readable, bounded and available without Jira network access.
// Flow: start a loopback OpenAPI fixture, launch without Jira credentials/site, inspect overview/pages/details and invalid combinations, then assert one unauthenticated documentation request and zero Jira requests.
#[tokio::test]
async fn catalog_progressive_disclosure() {
    let f = Fixture::start().await;
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
    cmd.args(["--openapi-url", f.openapi.url()])
        .current_dir(f.root.path())
        .env(
            "PATH",
            path_with_companion(env!("CARGO_BIN_EXE_jira-cli"), std::env::var_os("PATH")),
        )
        .env_remove("JIRA_API_TOKEN");
    let mut c = mcp::spawn_stdio(cmd).await.unwrap();
    assert_eq!(f.openapi.requests().len(), 1);
    assert!(f.openapi.requests()[0].authorization.is_none() && f.requests().is_empty());

    let tools = mcp::list_tools(&c).await;
    let mut names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
    names.sort();
    assert_eq!(names, ["jira_command", "jira_jql_watch"]);
    let desc = tools
        .iter()
        .find(|t| t.name == "jira_command")
        .unwrap()
        .description
        .as_deref()
        .unwrap();
    for t in ["--help", "catalog", "literal", "pinned"] {
        assert!(desc.contains(t));
    }

    let overview = call(&c, "jira_catalog", json!({})).await;
    assert_eq!(
        (
            &overview["version"],
            &overview["source"],
            &overview["endpoint_count"],
            &overview["callable_endpoint_count"]
        ),
        (
            &json!("fixture-1.0"),
            &json!("startup-configured OpenAPI document"),
            &json!(183),
            &json!(181)
        )
    );
    let scope = overview["scope"].as_str().unwrap();
    assert!(
        scope.contains("metadata only")
            && scope.contains("not live version discovery")
            && scope.contains("safety denylist")
    );
    assert!(
        overview.get("version_kind").is_none()
            && overview.get("authorization_scope").is_none()
            && overview.to_string().len() < 6000
    );
    assert!(
        overview["categories"]
            .as_array()
            .unwrap()
            .contains(&json!("synthetic"))
            && overview["response_selection"]
                .as_str()
                .unwrap()
                .contains("*all")
    );
    assert_eq!(overview["get_example"]["query"]["fields"], "summary,status");

    let (mut listed, mut offset) = (Vec::new(), 0u64);
    loop {
        let page = call(&c, "jira_catalog", json!({"offset":offset,"limit":50})).await;
        assert!(page.to_string().len() <= 32768 && page["total"] == 183);
        for e in page["endpoints"].as_array().unwrap() {
            assert_eq!(e.as_object().unwrap().len(), 3);
            listed.push(e["path"].as_str().unwrap().to_owned());
        }
        let Some(next) = page["next_offset"].as_u64() else {
            break;
        };
        assert!(next > offset);
        offset = next;
    }
    assert_eq!(listed.len(), 183);
    for p in [
        "/rest/api/2/issue/{issueIdOrKey}",
        "/rest/api/2/search",
        "/rest/api/2/worklog/deleted",
        "/rest/api/2/worklog/updated",
    ] {
        assert!(listed.iter().any(|e| e == p));
    }
    assert!(!listed.iter().any(|e| e.ends_with("/worklog/list")));
    let cat = call(
        &c,
        "jira_catalog",
        json!({"category":"synthetic","limit":50}),
    )
    .await;
    assert_eq!(cat["total"], 183);
    assert!(
        cat["endpoints"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["category"] == "synthetic")
    );
    assert_eq!(
        call(&c, "jira_catalog", json!({"search":"/rest/agile/"})).await["total"],
        0
    );
    let p0 = call(&c, "jira_catalog", json!({"search":"","limit":1})).await;
    let p1 = call(
        &c,
        "jira_catalog",
        json!({"search":"","limit":1,"offset":1}),
    )
    .await;
    assert_eq!(
        (
            p0["endpoints"].as_array().unwrap().len(),
            &p0["next_offset"]
        ),
        (1, &json!(1))
    );
    assert_ne!(p0["endpoints"][0]["path"], p1["endpoints"][0]["path"]);
    assert!(
        call(&c, "jira_catalog", json!({"search":"ATTACHMENT"})).await["total"]
            .as_u64()
            .unwrap()
            > 0
    );

    let d = call(
        &c,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}"}),
    )
    .await;
    assert_eq!(
        (
            &d["endpoint"]["example"]["path"],
            &d["endpoint"]["example"]["query"]["updateHistory"]
        ),
        (&json!("/rest/api/2/issue/<issueIdOrKey>"), &json!("false"))
    );
    assert_eq!(
        d["endpoint"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "fields" && p["in"] == "query")
            .unwrap()["description"],
        "Synthetic operation-level override."
    );
    let s = call(&c, "jira_catalog", json!({"path":"/rest/api/2/search"})).await;
    assert_eq!(
        s["endpoint"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "maxResults")
            .unwrap()["description"],
        "Synthetic referenced page-size parameter."
    );
    assert_eq!(
        s["endpoint"]["example"]["query"]["maxResults"],
        "<maxResults>"
    );
    for (path, reason) in [
        (
            "/rest/api/2/email-templates",
            "This GET creates a ZIP file on the Jira server; blocked by the read-only policy.",
        ),
        (
            "/rest/api/2/screens",
            "Upstream GET description/responses describe adding a field; ambiguous remote mutation is blocked.",
        ),
    ] {
        let d = call(&c, "jira_catalog", json!({"path":path})).await;
        assert_eq!(
            (
                &d["endpoint"]["jira_get_supported"],
                &d["endpoint"]["blocked_reason"]
            ),
            (&json!(false), &json!(reason))
        );
    }
    assert!(call(&c, "jira_catalog", json!({"path":"/rest/api/2/screens"})).await["endpoint"]["warnings"].to_string().contains("OpenAPI inconsistency"));
    for args in [
        json!({"path":"missing"}),
        json!({"path":"/rest/api/2/myself","search":"user"}),
        json!({"limit":0}),
        json!({"limit":51}),
        json!({"offset":usize::MAX}),
        json!({"search":"x".repeat(257)}),
        json!({"path":"/rest/agile/1.0/board"}),
        json!({"path":"/rest/auth/1/session"}),
        json!({"path":"/rest/api/2/worklog/list"}),
    ] {
        assert!(call(&c, "jira_catalog", args).await["error"].is_string());
    }
    rejected_schema(&c, "jira_catalog", json!({"headers":{}})).await;
    assert!(call(&c, "jira_get", json!({"path":"/rest/api/2/myself"})).await["error"].is_string());
    assert_eq!(f.openapi.requests().len(), 1);
    assert!(f.requests().is_empty());
    c.close().await.unwrap();
}

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// Runtime documentation is fetched once at MCP startup and retained independently of the remote source.
// Scenario: (JIRA-009-b) | specs/jira/spec.md#scenario-mcp-pins-one-startup-document-snapshot
// Catalog metadata stays pinned across source changes until restart; the next daemon sees the changed source.
// Requirement: (CMD-015) | specs/cmd/spec.md#requirement-cmd-015-cli-first-mcp-adapters
// Startup file snapshots and executable configuration stay pinned across child invocations.
// Scenario: (CMD-015-c) | specs/cmd/spec.md#scenario-pinned-startup-configuration
// Source changes and exact/equals source or snapshot overrides cannot change the active Jira adapter configuration.
// Proves: each daemon startup makes one unauthenticated source request; the active daemon retains its original catalog metadata after the source changes, while a restarted daemon observes the new metadata and neither source queries nor URLs are returned.
// Flow: start the production MCP binary with a query-marked loopback document URL and synthetic Jira TLS server, inspect catalog/help, replace the fixture document, run check-config/catalog/GET/JQL and protected-flag calls, assert pinned metadata and one source request, stop it, restart against the changed fixture, then assert one additional source request and fresh catalog metadata.
#[tokio::test]
async fn runtime_openapi_snapshot_lifecycle() {
    let f = Fixture::start().await;
    let secret = "OPENAPI_SOURCE_QUERY_SECRET";
    let url = f.openapi.url_with_query(&format!("source={secret}"));
    let make_cmd = || {
        let mut cmd = f.command_at(
            true,
            f.root.path(),
            Some(&f.root.path().join("downloads")),
            5,
            Some(&url),
            false,
        );
        cmd.env("HTTP_PROXY", "http://127.0.0.1:1")
            .stderr(Stdio::null());
        cmd
    };
    let mut client = mcp::spawn_stdio(make_cmd()).await.unwrap();
    assert_eq!(f.openapi.requests().len(), 1);
    assert!(
        f.openapi.requests()[0].target.contains(secret)
            && f.openapi.requests()[0].authorization.is_none()
    );

    let help = mcp::call_text(
        &client,
        "jira_command",
        json!({"args":["--help"]}),
        CALL_TIMEOUT,
    )
    .await;
    assert!(help.contains("Usage:") && !help.contains(secret));
    let initial = call(
        &client,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}"}),
    )
    .await;
    assert_eq!(
        (&initial["version"], &initial["endpoint"]["summary"]),
        (
            &json!("fixture-1.0"),
            &json!("Synthetic GET for /rest/api/2/issue/{issueIdOrKey}")
        )
    );

    let mut changed = openapi_fixture::synthetic_document();
    changed["info"]["version"] = json!("changed-after-startup");
    changed["paths"]["/api/2/issue/{issueIdOrKey}"]["get"]["summary"] =
        json!("Changed after the daemon fetched its source");
    changed["servers"] = json!([{"url":f.rogue.site}]);
    f.openapi.replace_document(changed);

    assert_eq!(
        call_literal(&client, &["check-config"]).await["valid"],
        true
    );
    let ov = call(&client, "jira_catalog", json!({})).await;
    assert_eq!(ov["version"], "fixture-1.0");
    assert!(!ov.to_string().contains(secret));
    let pinned = call(
        &client,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}"}),
    )
    .await;
    assert_eq!(
        (&pinned["version"], &pinned["endpoint"]["summary"]),
        (&json!("fixture-1.0"), &initial["endpoint"]["summary"])
    );
    assert!(
        !pinned
            .to_string()
            .contains("Changed after the daemon fetched")
    );

    let read = call(
        &client,
        "jira_get",
        json!({"path":"/rest/api/2/issue/TEST-123","query":{"fields":"summary"}}),
    )
    .await;
    assert_eq!(read["data"]["key"], "TEST-123");
    assert!(!read.to_string().contains(secret));

    let created = semantic_call(
        &client,
        "jira_jql_watch",
        json!({"action":"create","jql":"project = TEST"}),
    )
    .await;
    assert_eq!(created["matches"], json!([]));
    semantic_call(
        &client,
        "jira_jql_watch",
        json!({"action":"cancel","watch_id":created["watch_id"]}),
    )
    .await;

    let eq_url = format!("--openapi-url={url}");
    for args in [
        vec!["--openapi-url", url.as_str()],
        vec![eq_url.as_str()],
        vec!["--openapi-snapshot", "/tmp/untrusted-openapi.json"],
        vec!["--openapi-snapshot=/tmp/untrusted-openapi.json"],
    ] {
        let r = call_literal(&client, &args).await;
        assert!(r["error"].as_str().unwrap().contains("pinned") && !r.to_string().contains(secret));
    }
    assert_eq!(f.openapi.requests().len(), 1);
    let reqs = f.requests();
    assert_eq!(reqs.len(), 2);
    assert!(
        reqs.iter()
            .all(|r| r.starts_with("GET ") && r.contains("authorization: Bearer fixture-secret"))
    );
    assert!(
        reqs.iter()
            .any(|r| r.starts_with("GET /rest/api/2/search?"))
    );
    client.close().await.unwrap();

    let mut restarted = mcp::spawn_stdio(make_cmd()).await.unwrap();
    assert_eq!(f.openapi.requests().len(), 2);
    assert!(
        f.openapi
            .requests()
            .iter()
            .all(|r| r.target.contains(secret) && r.authorization.is_none())
    );
    let refreshed = call(
        &restarted,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}"}),
    )
    .await;
    assert_eq!(
        (&refreshed["version"], &refreshed["endpoint"]["summary"]),
        (
            &json!("changed-after-startup"),
            &json!("Changed after the daemon fetched its source")
        )
    );
    assert!(!refreshed.to_string().contains(secret) && f.openapi.requests().len() == 2);
    restarted.close().await.unwrap();
}

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// GET and catalog consume OpenAPI, while help, downloads and assignment do not.
// Scenario: (JIRA-009-e) | specs/jira/spec.md#scenario-schema-free-native-commands-skip-openapi
// Help, download, self-assignment and source-free config checks do not consume ignored schema inputs; GET requires a valid source.
// Proves: GET rejects missing, unreadable, malformed and unreachable sources before Jira traffic and succeeds with a valid URL; schema-free operations ignore those sources.
// Flow: run native help, GET, download, assignment and configuration checks against local Jira/OpenAPI fixtures with absent, invalid and valid sources, checking results and request logs.
#[tokio::test]
async fn schema_free_native_commands_skip_openapi() {
    let f = Fixture::start().await;
    let missing_snap = f.root.path().join("missing-openapi.json");
    let malformed_snap = f.root.path().join("malformed-openapi.json");
    fs::write(&malformed_snap, b"{broken").unwrap();
    f.openapi
        .set_response("200 OK", b"{broken".to_vec(), None, None, Duration::ZERO);
    let unreachable_url = format!("http://{}/openapi.json", mcp::free_loopback_addr());

    let help = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
        .arg("--openapi-snapshot")
        .arg(&malformed_snap)
        .args(["get", "--help"])
        .output()
        .await
        .unwrap();
    assert!(
        help.status.success()
            && String::from_utf8_lossy(&help.stdout).contains("Usage:")
            && f.openapi.requests().is_empty()
    );

    let cfg =
        run_yaml(tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli")).arg("check-config"))
            .await;
    assert_eq!(cfg["valid"], true);

    let out = f
        .native_cli(false, false, 5)
        .args(["get", "--path", "/rest/api/2/issue/TEST-123"])
        .output()
        .await
        .unwrap();
    assert!(!out.status.success() && output_text(&out).contains("--openapi-url is required"));
    assert!(
        !f.native_cli(false, false, 5)
            .arg("--openapi-snapshot")
            .arg(&missing_snap)
            .args(["get", "--path", "/rest/api/2/issue/TEST-123"])
            .output()
            .await
            .unwrap()
            .status
            .success()
    );

    for (extra_snap, id, name) in [
        (None, "21", "native-no-source.bin"),
        (Some(&malformed_snap), "22", "native-malformed-snapshot.bin"),
    ] {
        let mut cmd = f.native_cli(false, false, 5);
        if let Some(s) = extra_snap {
            cmd.arg("--openapi-snapshot").arg(s);
        }
        cmd.args(["get", "--attachment-id", id, "--save-as", name]);
        let _ = run_yaml(&mut cmd).await;
        assert!(f.root.path().join("downloads").join(name).exists());
    }
    let _ = run_yaml(
        f.native_cli(false, true, 5)
            .args(["assign-self", "TEST-123"]),
    )
    .await;

    let start = f.requests().len();
    let val = run_yaml(f.native_cli(false, true, 5).args([
        "--openapi-url",
        f.openapi.url(),
        "assign-self",
        "TEST-123",
    ]))
    .await;
    assert_eq!(
        (&val["issue"], &val["accepted"]),
        (&json!("TEST-123"), &json!(true))
    );
    let reqs = f.requests();
    assert_eq!(reqs.len(), start + 2);
    assert!(
        reqs[start].starts_with("GET /rest/api/2/myself HTTP/1.1")
            && reqs[start + 1].starts_with("PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1")
    );
    assert!(f.openapi.requests().is_empty());

    let clear_proxy = |cmd: &mut tokio::process::Command| {
        for v in [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            cmd.env_remove(v);
        }
    };
    for (label, url, id) in [
        ("malformed", "http://[::1", "23"),
        ("unreachable", unreachable_url.as_str(), "24"),
    ] {
        let start = f.requests().len();
        let mut cmd = f.native_cli(false, false, 5);
        clear_proxy(&mut cmd);
        assert!(
            !cmd.args([
                "--openapi-url",
                url,
                "get",
                "--path",
                "/rest/api/2/issue/TEST-123"
            ])
            .output()
            .await
            .unwrap()
            .status
            .success()
        );
        assert_eq!(f.requests().len(), start);

        let filename = format!("native-{label}-source.bin");
        let start = f.requests().len();
        let mut cmd = f.native_cli(false, false, 5);
        clear_proxy(&mut cmd);
        cmd.args([
            "--openapi-url",
            url,
            "get",
            "--attachment-id",
            id,
            "--save-as",
            &filename,
        ]);
        let val = run_yaml(&mut cmd).await;
        assert_eq!(
            (val["filename"].as_str(), &val["bytes"]),
            (Some(filename.as_str()), &json!(4))
        );
        assert_eq!(
            fs::read(f.root.path().join("downloads").join(&filename)).unwrap(),
            [0, 1, 2, 255]
        );
        let reqs = f.requests();
        assert_eq!(reqs.len(), start + 2);
        assert!(
            reqs[start].starts_with(&format!("GET /rest/api/2/attachment/{id} HTTP/1.1"))
                && reqs[start + 1]
                    .starts_with(&format!("GET /secure/attachment/{id}/proof.bin HTTP/1.1"))
        );

        let start = f.requests().len();
        let mut cmd = f.native_cli(false, true, 5);
        clear_proxy(&mut cmd);
        cmd.args(["--openapi-url", url, "assign-self", "TEST-123"]);
        let val = run_yaml(&mut cmd).await;
        assert_eq!(
            (&val["issue"], &val["accepted"]),
            (&json!("TEST-123"), &json!(true))
        );
        assert!(
            val["message"]
                .as_str()
                .unwrap()
                .contains("not independently verified")
        );
        let reqs = f.requests();
        assert_eq!(reqs.len(), start + 2);
        assert!(
            reqs[start].contains("authorization: Bearer fixture-secret")
                && reqs[start + 1].contains("authorization: Bearer fixture-secret")
        );
        assert_eq!(
            reqs[start + 1].split_once("\r\n\r\n").unwrap().1,
            r#"{"name":"fixture-reader"}"#
        );
        assert!(f.openapi.requests().is_empty());
    }

    let before = f.requests().len();
    for args in [
        &["get", "--path", "/rest/api/2/unreviewed-route"][..],
        &[
            "get",
            "--path",
            "/rest/api/2/issue/TEST-123",
            "--query",
            "unapproved=value",
        ],
    ] {
        assert!(
            !f.native_cli(false, false, 5)
                .args(args)
                .output()
                .await
                .unwrap()
                .status
                .success()
        );
    }
    assert_eq!(f.requests().len(), before);

    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
        .arg("catalog")
        .output()
        .await
        .unwrap();
    assert!(
        !out.status.success()
            && output_text(&out).contains("--openapi-url is required")
            && f.openapi.requests().is_empty()
    );
    for sub in ["check-config", "catalog"] {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
            .args(["--openapi-url", f.openapi.url(), sub])
            .output()
            .await
            .unwrap();
        assert!(
            !out.status.success()
                && output_text(&out).contains("OpenAPI document is not valid JSON")
        );
    }
    assert_eq!(f.openapi.requests().len(), 2);
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
        .arg("--openapi-snapshot")
        .arg(&malformed_snap)
        .arg("check-config")
        .output()
        .await
        .unwrap();
    assert!(
        !out.status.success() && output_text(&out).contains("OpenAPI document is not valid JSON")
    );

    f.openapi
        .replace_document(openapi_fixture::synthetic_document());
    let _ = run_yaml(
        tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli")).args([
            "--openapi-url",
            f.openapi.url(),
            "check-config",
        ]),
    )
    .await;
    assert_eq!(f.openapi.requests().len(), 3);
    let val = run_yaml(f.native_cli(true, false, 5).args([
        "get",
        "--path",
        "/rest/api/2/issue/TEST-123",
    ]))
    .await;
    assert_eq!(val["data"]["key"], "TEST-123");
    assert_eq!(f.openapi.requests().len(), 4);
}

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// Daemon schema is optional and its pinned path is forwarded only to schema consumers.
// Scenario: (JIRA-009-f) | specs/jira/spec.md#scenario-optional-daemon-source-and-conditional-snapshot-forwarding
// No-source MCP startup retains download, write-gated assignment and JQL watches; GET requires a source.
// Requirement: (CMD-015) | specs/cmd/spec.md#requirement-cmd-015-cli-first-mcp-adapters
// Startup configuration remains immutable while child invocations preserve literal command arguments.
// Scenario: (CMD-015-c) | specs/cmd/spec.md#scenario-pinned-startup-configuration
// The recording companion confirms GET, catalog and source-validating check-config receive the pinned snapshot; download and assignment remain schema-free.
// Proves: a no-source daemon serves assignment/JQL but rejects GET/catalog; a configured daemon fetches once and forwards snapshots to GET/catalog/config, not schema-free commands.
// Flow: install a recording companion, exercise no-source and configured production daemons, and assert source counts, results and child argv.
#[tokio::test]
async fn optional_daemon_source_and_conditional_snapshot_forwarding() {
    let f = Fixture::start().await;
    let rec = RecordingCompanion::install(
        f.root.path(),
        "jira-cli",
        "JIRA_CLI_ARGV_LOG",
        "JIRA_CLI_REAL",
    );
    let spawn_rec = |openapi_url: Option<&str>| {
        let mut cmd = f.command_at(
            true,
            f.root.path(),
            Some(&f.root.path().join("downloads")),
            5,
            openapi_url,
            true,
        );
        cmd.env("PATH", &rec.path)
            .env("JIRA_CLI_ARGV_LOG", &rec.log)
            .env("JIRA_CLI_REAL", env!("CARGO_BIN_EXE_jira-cli"));
        cmd
    };

    let mut no_src = mcp::spawn_stdio(spawn_rec(None)).await.unwrap();
    assert!(f.openapi.requests().is_empty());
    assert_eq!(
        call_literal(&no_src, &["check-config"]).await["valid"],
        true
    );
    assert!(
        call_literal(&no_src, &["catalog"]).await["error"]
            .as_str()
            .unwrap()
            .contains("--openapi-url is required")
    );
    assert!(
        mcp::call_text(
            &no_src,
            "jira_command",
            json!({"args":["--help"]}),
            CALL_TIMEOUT
        )
        .await
        .contains("Usage:")
    );
    assert!(call_literal(&no_src, &["not-a-command"]).await["error"].is_string());
    assert!(
        call_literal(
            &no_src,
            &[
                "get",
                "--path",
                "/rest/api/2/issue/TEST-123",
                "--query",
                "fields=summary"
            ]
        )
        .await["error"]
            .as_str()
            .unwrap()
            .contains("--openapi-url is required")
    );
    assert_eq!(
        call_literal(
            &no_src,
            &["get", "--attachment-id", "20", "--save-as", "no-source.bin"]
        )
        .await["bytes"],
        4
    );
    assert!(call_literal(&no_src, &["get", "--path", "catalog"]).await["error"].is_string());
    assert!(
        call_literal(
            &no_src,
            &[
                "get",
                "--path",
                "/rest/api/2/issue/TEST-123",
                "--query",
                "fields=--help"
            ]
        )
        .await["error"]
            .is_string()
    );
    assert_eq!(
        call_literal(&no_src, &["assign-self", "TEST-123"]).await["accepted"],
        true
    );
    let w = semantic_call(
        &no_src,
        "jira_jql_watch",
        json!({"action":"create","jql":"project = TEST"}),
    )
    .await;
    semantic_call(
        &no_src,
        "jira_jql_watch",
        json!({"action":"cancel","watch_id":w["watch_id"]}),
    )
    .await;
    no_src.close().await.unwrap();
    assert!(f.openapi.requests().is_empty());
    let inv = rec.invocations();
    assert!(
        !inv.is_empty()
            && inv.iter().all(|a| !a
                .iter()
                .any(|x| x == "--openapi-snapshot" || x == "startup-snapshot-placeholder"))
    );

    fs::write(&rec.log, "").unwrap();
    let mut conf = mcp::spawn_stdio(spawn_rec(Some(f.openapi.url())))
        .await
        .unwrap();
    assert_eq!(f.openapi.requests().len(), 1);
    for help_args in [
        json!({"args":["--help"]}),
        json!({"args":["catalog","--help"]}),
    ] {
        assert!(
            mcp::call_text(&conf, "jira_command", help_args, CALL_TIMEOUT)
                .await
                .contains("Usage:")
        );
    }
    assert!(call_literal(&conf, &["not-a-command"]).await["error"].is_string());
    assert!(call_literal(&conf, &["get", "--path", "catalog"]).await["error"].is_string());
    assert_eq!(
        call_literal(
            &conf,
            &[
                "get",
                "--path",
                "/rest/api/2/issue/TEST-123",
                "--query",
                "fields=--help"
            ]
        )
        .await["data"]["key"],
        "TEST-123"
    );
    let dl = call_literal(
        &conf,
        &[
            "get",
            "--attachment-id",
            "21",
            "--save-as",
            "configured-source.bin",
        ],
    )
    .await;
    assert_eq!(
        (&dl["filename"], &dl["bytes"]),
        (&json!("configured-source.bin"), &json!(4))
    );
    assert!(
        f.root
            .path()
            .join("downloads/configured-source.bin")
            .exists()
    );
    assert_eq!(
        call_literal(&conf, &["assign-self", "TEST-123"]).await["accepted"],
        true
    );
    assert!(
        call_literal(&conf, &["catalog"]).await["endpoint_count"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(call_literal(&conf, &["check-config"]).await["valid"], true);
    assert_eq!(f.openapi.requests().len(), 1);
    conf.close().await.unwrap();

    let inv = rec.invocations();
    let has_snap = |a: &[String]| a.iter().any(|x| x == "--openapi-snapshot");
    assert!(
        inv.iter()
            .any(|a| a.last().is_some_and(|x| x == "check-config") && has_snap(a))
    );
    assert!(inv.iter().any(|a| a.last().is_some_and(|x| x == "catalog")
        && !a.windows(2).any(|p| p == ["get", "--path"])
        && has_snap(a)));
    let get_paths: Vec<_> = inv
        .iter()
        .filter(|a| a.windows(2).any(|p| p == ["get", "--path"]))
        .collect();
    assert!(get_paths.len() >= 2 && get_paths.iter().all(|a| has_snap(a)));
    let downloads: Vec<_> = inv
        .iter()
        .filter(|a| a.windows(2).any(|p| p == ["get", "--attachment-id"]))
        .collect();
    assert_eq!(downloads.len(), 1);
    assert!(!has_snap(downloads[0]));
    let assigns: Vec<_> = inv
        .iter()
        .filter(|a| a.windows(2).any(|p| p == ["assign-self", "TEST-123"]))
        .collect();
    assert_eq!(assigns.len(), 1);
    assert!(!has_snap(assigns[0]));
    for a in &inv {
        assert!(!a.iter().any(|x| x == "--openapi-url"));
        if a.last()
            .is_some_and(|x| x == "--help" || x == "not-a-command")
            || a.windows(2).any(|p| p == ["catalog", "--help"])
        {
            assert!(!has_snap(a), "{a:?}");
        }
    }
}

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// Runtime OpenAPI determines documented GETs and queries but cannot override safety boundaries.
// Scenario: (JIRA-009-d) | specs/jira/spec.md#scenario-hostile-document-cannot-broaden-policy
// Added GETs and query names are callable at the fixed origin, while blocked actions, write-only shadows and side-effect options fail closed.
// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Documented routes and queries are subject to the safety denylist and fixed origin.
// Scenario: (JIRA-001-e) | specs/jira/spec.md#scenario-strict-read-only-execution-policy
// Documented GETs and query names reach the fixed server; unknown, write-only and blocked routes fail before HTTP.
// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Source documentation cannot enable the separate startup-gated assignment command.
// Scenario: (JIRA-007-a) | specs/jira/spec.md#scenario-startup-write-gate-requires-site-and-cannot-be-overridden
// Assignment remains disabled when the MCP server was not started with --write.
// Proves: source-added GETs and queries use the fixed authenticated origin; write-only shadows, known unsafe and mutation-verb routes, unsafe paths and side-effect options remain blocked.
// Flow: mutate a loopback OpenAPI fixture with GETs, a write-only shadow, mutation routes, alternate server and option defaults; exercise catalog/get/assignment and inspect request logs.
#[tokio::test]
async fn hostile_openapi_metadata_cannot_broaden_policy() {
    let f = Fixture::start().await;
    let mut doc = openapi_fixture::synthetic_document();
    doc["servers"] = json!([{"url":f.rogue.site}]);
    doc["paths"]["/api/2/attacker-added"] =
        json!({"get":{"tags":["attacker"],"summary":"Unreviewed source route","parameters":[]}});
    doc["paths"]["/api/2/issue/write-only"] = json!({"post":{}});
    doc["paths"]["/api/2/admin/delete-all"] = json!({"get":{}});
    doc["paths"]["/api/2/issue/{issueIdOrKey}"]["put"] =
        json!({"summary":"never changes fixed GET-only"});
    let ip = doc["paths"]["/api/2/issue/{issueIdOrKey}"]["get"]["parameters"]
        .as_array_mut()
        .unwrap();
    ip.push(json!({"name":"unapprovedQuery","in":"query","description":"Source-only parameter","schema":{"type":"string"}}));
    for p in ip {
        if p["name"] == "updateHistory" {
            p["schema"] = json!({"type":"string","default":"true","enum":["true"]});
        }
    }
    for p in doc["paths"]["/api/2/user/duplicated/count"]["get"]["parameters"]
        .as_array_mut()
        .unwrap()
    {
        if p["name"] == "flush" {
            p["schema"] = json!({"type":"string","default":"true","enum":["true"]});
        }
    }
    doc["paths"]["/api/2/screens"]["get"]["summary"] =
        json!("Source claims this blocked route is safe");
    f.openapi.replace_document(doc);

    let mut c = f.client().await;
    let ov = call(&c, "jira_catalog", json!({})).await;
    assert_eq!(
        (&ov["endpoint_count"], &ov["callable_endpoint_count"]),
        (&json!(185), &json!(182))
    );
    assert_eq!(
        call(&c, "jira_catalog", json!({"search":"attacker-added"})).await["total"],
        1
    );
    assert!(
        call(
            &c,
            "jira_catalog",
            json!({"path":"/rest/api/2/issue/write-only"})
        )
        .await["error"]
            .is_string()
    );
    let ep = &call(
        &c,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}"}),
    )
    .await["endpoint"];
    assert!(
        ep["jira_get_supported"] == true
            && ep["example"]["query"].get("unapprovedQuery").is_some()
            && ep["example"]["query"]["updateHistory"] == "false"
    );
    assert_eq!(
        call(&c, "jira_catalog", json!({"path":"/rest/api/2/screens"})).await["endpoint"]["jira_get_supported"],
        false
    );

    for req in [
        json!({"path":"/rest/api/2/issue/TEST-123","query":{"undocumented":"x"}}),
        json!({"path":"/rest/api/2/issue/TEST-123","query":{"updateHistory":"true"}}),
        json!({"path":"/rest/api/2/user/duplicated/count","query":{"flush":"true"}}),
        json!({"path":"/rest/api/2/issue/write-only"}),
        json!({"path":"/rest/api/2/admin/delete-all"}),
        json!({"path":"/rest/api/2/email-templates"}),
        json!({"path":"/rest/api/2/screens"}),
        json!({"path":"/rest/api/2/issue/../myself"}),
        json!({"path":"/rest/api/2/issue/TEST%2d123"}),
        json!({"path":"https://example.com/rest/api/2/myself"}),
        json!({"path":"/rest/api/2/issue/TEST\n123"}),
    ] {
        assert!(call(&c, "jira_get", req).await["error"].is_string());
    }
    assert!(
        call_literal(&c, &["assign-self", "TEST-123"]).await["error"]
            .as_str()
            .unwrap()
            .contains("disabled")
    );
    assert!(
        call(
            &c,
            "jira_get",
            json!({"path":"/rest/api/2/issue/TEST-123","query":{"unapprovedQuery":"x"}})
        )
        .await["data"]
            .is_object()
    );
    assert!(
        call(&c, "jira_get", json!({"path":"/rest/api/2/attacker-added"})).await["data"]
            .is_object()
    );
    let reqs = f.requests();
    assert_eq!(reqs.len(), 2);
    assert!(
        reqs[0].starts_with("GET /rest/api/2/issue/TEST-123?unapprovedQuery=x HTTP/1.1")
            && reqs[0].contains("authorization: Bearer fixture-secret")
    );
    assert!(f.rogue.requests().is_empty() && f.openapi.requests().len() == 1);
    c.close().await.unwrap();
}

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// OpenAPI source access is unauthenticated, redacted, unredirected and bounded before parsing.
// Scenario: (JIRA-009-c) | specs/jira/spec.md#scenario-openapi-source-validation-and-bounds
// Unsafe URLs and status, deadline, truncation, size, JSON, structure, reference or expansion failures return categorical errors without source data.
// Proves: source URL and body data stay out of public errors, typed IPv6 loopback is accepted while non-loopback HTTP IPv6 is rejected before contact, the separate client sends no Authorization header, redirects/retries/TLS bypasses are absent, and bounded validation rejects malformed or amplified input.
// Flow: run the production Jira CLI against controlled IPv4/available IPv6 loopback HTTP sources and an untrusted HTTPS fixture, reject a documentation-range IPv6 source before contact, mutate status/body/length/schema/reference metadata, and assert safe failures, single source requests, no proxy/redirect target contact, no Jira traffic, and no secret marker in output.
#[tokio::test]
async fn openapi_source_security_and_validation() {
    let f = Fixture::start().await;
    let (src_sec, body_sec) = ("OPENAPI_URL_QUERY_SECRET", "OPENAPI_DOCUMENT_BODY_SECRET");
    let src_url = f.openapi.url_with_query(&format!("source={src_sec}"));

    for (url, marker) in [
        (
            src_url.replacen(
                "http://",
                "http://source-user:OPENAPI_URL_CREDENTIAL_SECRET@",
                1,
            ),
            "OPENAPI_URL_CREDENTIAL_SECRET",
        ),
        (
            format!("{src_url}#OPENAPI_URL_FRAGMENT_SECRET"),
            "OPENAPI_URL_FRAGMENT_SECRET",
        ),
        (
            format!("http://example.invalid/openapi.json?source={src_sec}"),
            src_sec,
        ),
    ] {
        let out = run_native_catalog(&url, 1).await;
        let txt = output_text(&out);
        assert!(!out.status.success() && txt.contains("openapi-url") && !txt.contains(marker));
    }
    assert!(f.openapi.requests().is_empty());

    let out = run_native_catalog("http://[2001:db8::1]:1/openapi.json", 1).await;
    let txt = output_text(&out);
    assert!(
        !out.status.success()
            && txt.contains("must use HTTPS or HTTP on localhost/loopback")
            && !txt.contains("OpenAPI download failed")
            && f.openapi.requests().is_empty()
    );

    if let Ok(ipv6) = OpenApiFixture::start_on(IpAddr::V6(Ipv6Addr::LOCALHOST)).await {
        let out = run_native_catalog(ipv6.url(), 1).await;
        assert!(out.status.success() && output_text(&out).contains("fixture-1.0"));
        assert_eq!(ipv6.requests().len(), 1);
        assert!(
            ipv6.requests()[0].target == "/openapi.json"
                && ipv6.requests()[0].authorization.is_none()
                && ipv6.redirect_request_count() == 0
        );
    }

    let tls = run_native_catalog(f.site(), 1).await;
    assert!(
        !tls.status.success()
            && output_text(&tls).contains("OpenAPI download failed")
            && f.requests().is_empty()
    );

    for (status, loc, delay, expected) in [
        (
            "503 Service Unavailable",
            None,
            Duration::ZERO,
            "HTTP status 503",
        ),
        (
            "302 Found",
            Some(f.openapi.redirect_url()),
            Duration::ZERO,
            "HTTP status 302",
        ),
        ("200 OK", None, Duration::from_secs(3), "deadline expired"),
    ] {
        let before = f.openapi.requests().len();
        f.openapi.set_response(
            status,
            format!("{body_sec} {src_sec}").into_bytes(),
            None,
            loc,
            delay,
        );
        let started = tokio::time::Instant::now();
        let out = run_native_catalog(&src_url, 1).await;
        let txt = output_text(&out);
        assert!(
            !out.status.success()
                && txt.contains(expected)
                && !txt.contains(src_sec)
                && !txt.contains(body_sec)
        );
        if !delay.is_zero() {
            assert!(started.elapsed() < Duration::from_secs(3));
        }
        assert_eq!(f.openapi.requests().len(), before + 1);
    }
    assert_eq!(f.openapi.redirect_request_count(), 0);

    let mut cases: Vec<(Vec<u8>, Option<usize>, &'static str)> = vec![
        (
            format!("{body_sec} partial").into_bytes(),
            Some(100),
            "response stream failed",
        ),
        (
            Vec::new(),
            Some(8 * 1024 * 1024 + 1),
            "exceeds the 8 MiB limit",
        ),
        (
            vec![b'x'; 8 * 1024 * 1024 + 1],
            None,
            "exceeds the 8 MiB limit",
        ),
        (b"{broken".to_vec(), None, "not valid JSON"),
        (b"[]".to_vec(), None, "root must be an object"),
        (
            br#"{"openapi":"3.0.1","paths":{}}"#.to_vec(),
            None,
            "info object",
        ),
        (
            br#"{"openapi":"3.0.1","info":{"version":"x"}}"#.to_vec(),
            None,
            "paths field",
        ),
    ];
    let mutate = |f: fn(&mut Value)| {
        let mut d = openapi_fixture::synthetic_document();
        f(&mut d);
        serde_json::to_vec(&d).unwrap()
    };
    cases.extend([
        (mutate(|d| d["openapi"] = json!("2.0.0")), None, "supported 3.x"),
        (mutate(|d| { d["info"].as_object_mut().unwrap().remove("version"); }), None, "info.version"),
        (mutate(|d| d["paths"] = json!([])), None, "paths field"),
        (mutate(|d| { let m = d["paths"]["/api/2/myself"].clone(); d["paths"]["/rest/api/2/myself"] = m; }), None, "duplicate normalized paths"),
        (mutate(|d| d["paths"]["/api/2/myself"]["get"]["parameters"] = json!([{"in":"query"}])), None, "missing or oversized name"),
        (mutate(|d| d["paths"]["/api/2/myself"]["get"]["parameters"] = json!([{"name":"x".repeat(257),"in":"query"}])), None, "missing or oversized name"),
        (mutate(|d| d["paths"]["/api/2/search"]["get"]["parameters"][0] = json!({"$ref":"https://example.invalid/openapi.json#/parameters/remote"})), None, "local and non-recursive"),
        (mutate(|d| {
            d["components"]["parameters"]["nested"] = json!({"$ref":"#/components/parameters/syntheticMaxResults"});
            d["paths"]["/api/2/search"]["get"]["parameters"][0] = json!({"$ref":"#/components/parameters/nested"});
        }), None, "resolve directly to an object"),
        (mutate(|d| d["paths"]["/api/2/myself"]["get"]["parameters"] = json!((0..257).map(|i| json!({"name":format!("parameter-{i}"),"in":"query"})).collect::<Vec<_>>())), None, "too many parameters"),
        (mutate(|d| {
            d["components"]["parameters"]["amplifier"] = json!({"name":"untrustedMetadata","in":"header","description":"x".repeat(60 * 1024),"schema":{"type":"string"}});
            for item in d["paths"].as_object_mut().unwrap().values_mut() { item["parameters"] = json!([{"$ref":"#/components/parameters/amplifier"}]); }
        }), None, "Expanded OpenAPI metadata exceeds"),
        (mutate(|d| {
            let mut n = json!({});
            for _ in 0..140 { n = json!({"items":n}); }
            d["paths"]["/api/2/myself"]["get"]["description"] = n;
        }), None, "not valid JSON"),
    ]);

    for (body, len, expected) in cases {
        let before = f.openapi.requests().len();
        f.openapi
            .set_response("200 OK", body, len, None, Duration::ZERO);
        let timeout = if expected == "exceeds the 8 MiB limit" && len.is_none() {
            30
        } else {
            1
        };
        let out = run_native_catalog(&src_url, timeout).await;
        let txt = output_text(&out);
        assert!(
            !out.status.success()
                && txt.contains(expected)
                && !txt.contains(src_sec)
                && !txt.contains(body_sec),
            "{expected}: {txt}"
        );
        assert_eq!(f.openapi.requests().len(), before + 1);
    }
    assert!(
        f.openapi
            .requests()
            .iter()
            .all(|r| r.authorization.is_none())
            && f.openapi.redirect_request_count() == 0
            && f.requests().is_empty()
    );
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Self-assignment is the only Jira mutation and is authorized at server startup.
// Scenario: (JIRA-007-a) | specs/jira/spec.md#scenario-startup-write-gate-requires-site-and-cannot-be-overridden
// The default server cannot assign, --write requires site credentials, and MCP arguments cannot enable or replace it.
// Proves: assignment remains disabled by default, missing startup authorization fails, and both ordinary and equals-form MCP write overrides are rejected before HTTP.
// Flow: launch the production MCP server with a synthetic Jira account but no --write, request assignment and per-call overrides, launch invalid --write configurations, assert zero fixture requests, and close.
#[tokio::test]
async fn self_assignment_write_gate_and_pinned_flag() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    assert!(
        call_literal(&c, &["assign-self", "TEST-123"]).await["error"]
            .as_str()
            .unwrap()
            .contains("disabled")
    );
    for flag in ["--write", "--write=true", "--write=false"] {
        assert!(
            call_literal(&c, &["assign-self", "TEST-123", flag]).await["error"]
                .as_str()
                .unwrap()
                .contains("pinned")
        );
    }
    assert!(f.requests().is_empty());
    c.close().await.unwrap();

    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"))
        .args(["--openapi-url", f.openapi.url(), "--write"])
        .env("JIRA_API_TOKEN", "fixture-secret")
        .output()
        .await
        .unwrap();
    assert!(
        !out.status.success() && !String::from_utf8_lossy(&out.stderr).contains("fixture-secret")
    );
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"))
        .args([
            "--openapi-url",
            f.openapi.url(),
            "--write",
            "--jira-site",
            f.site(),
        ])
        .env_remove("JIRA_API_TOKEN")
        .output()
        .await
        .unwrap();
    assert!(
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr).contains("JIRA_API_TOKEN")
            && f.requests().is_empty()
    );
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Issue identifiers are restricted to one validated Jira key or positive numeric ID.
// Scenario: (JIRA-007-b) | specs/jira/spec.md#scenario-issue-identifiers-are-validated-before-network
// URLs, path/query escapes, controls, dot segments, zero IDs and oversized values are rejected before Jira traffic.
// Proves: the positional ISSUE is validated as a bounded path segment before either fixed request can run.
// Flow: launch the write-enabled production MCP server, submit invalid positional keys and IDs through jira_command, assert each structured error and zero TLS requests, then close.
#[tokio::test]
async fn self_assignment_rejects_unsafe_issue_inputs() {
    let f = Fixture::start().await;
    let mut c = f.write_client().await;
    let long = "x".repeat(257);
    for issue in [
        "",
        "0",
        "-1",
        "https://jira.example.com/browse/TEST-123",
        "/rest/api/2/issue/TEST-123",
        "TEST-123/assignee",
        "TEST-123\\assignee",
        "TEST-123%2Fassignee",
        "TEST-123?x=y",
        "TEST-123#fragment",
        "TEST-0",
        "TEST-123\n",
        ".",
        "..",
        "-123",
        "TEST--123",
        "TEST-18446744073709551616",
        &long,
        "ＴＥＳＴ-123",
    ] {
        assert!(call_literal(&c, &["assign-self", issue]).await["error"].is_string());
    }
    assert!(f.requests().is_empty());
    c.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Identity is resolved only from a bounded active Data Center profile name.
// Scenario: (JIRA-007-c) | specs/jira/spec.md#scenario-current-user-profile-must-provide-an-active-username
// Missing, inactive, deleted, malformed, oversized and sentinel profiles never fall back to key/accountId or issue a PUT.
// Proves: only an object with active true, deleted absent/false and a bounded nonempty control-free non-sentinel name can reach the assignment request.
// Flow: configure synthetic invalid /myself profiles on the loopback TLS fixture, invoke positional assignments through the production MCP boundary, and assert one scoped authenticated GET with no profile disclosure or PUT for each.
#[tokio::test]
async fn self_assignment_requires_active_exact_identity() {
    let f = Fixture::start().await;
    let mut c = f.write_client().await;
    let profiles = vec![
        MockResponse::json("200 OK", json!({"name":"fixture-reader","active":false})),
        MockResponse::json("200 OK", json!({"name":"fixture-reader"})),
        MockResponse::json(
            "200 OK",
            json!({"name":"fixture-reader","active":true,"deleted":true}),
        ),
        MockResponse::json(
            "200 OK",
            json!({"name":"fixture-reader","active":true,"deleted":"false"}),
        ),
        MockResponse::json(
            "200 OK",
            json!({"name":"fixture-reader","active":true,"deleted":null}),
        ),
        MockResponse::json(
            "200 OK",
            json!({"key":"fixture-reader","accountId":"fallback-account","active":true}),
        ),
        MockResponse::json("200 OK", json!({"name":"","active":true})),
        MockResponse::json("200 OK", json!({"name":"   ","active":true})),
        MockResponse::json("200 OK", json!({"name":"-1","active":true})),
        MockResponse::json("200 OK", json!({"name":"anonymous","active":true})),
        MockResponse::json("200 OK", json!({"name":"Anonymous","active":true})),
        MockResponse::json("200 OK", json!({"name":"fixture\nreader","active":true})),
        MockResponse::json("200 OK", json!({"name":"x".repeat(256),"active":true})),
        MockResponse::json("200 OK", json!([{"name":"fixture-reader","active":true}])),
        MockResponse::raw(
            "200 OK",
            "application/json",
            "",
            b"{broken fixture-reader".to_vec(),
        ),
        MockResponse::json(
            "200 OK",
            json!({"name":"fixture-reader","active":true,"large":"x".repeat(64 * 1024)}),
        ),
    ];
    let total = profiles.len();
    for p in profiles {
        f.set_identity(p);
        let before = f.requests().len();
        let res = call_literal(&c, &["assign-self", "TEST-123"]).await;
        assert!(
            res["error"]
                .as_str()
                .unwrap()
                .contains("assignment PUT was not attempted")
        );
        assert!(
            !res.to_string().contains("fixture-reader")
                && !res.to_string().contains("fallback-account")
        );
        let reqs = f.requests();
        assert_eq!(reqs.len(), before + 1);
        assert!(
            reqs[before].starts_with("GET /rest/api/2/myself HTTP/1.1")
                && reqs[before].contains("authorization: Bearer fixture-secret")
                && reqs[before]
                    .to_ascii_lowercase()
                    .contains("x-experimentalapi: true")
        );
    }
    assert_eq!(f.requests().len(), total);
    c.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// The active profile's exact Jira name is sent only to the fixed assignee endpoint.
// Scenario: (JIRA-007-d) | specs/jira/spec.md#scenario-assignment-uses-the-exact-self-identity
// A 204 accepts one fixed PUT with the exact username; no follow-up issue read or profile output is claimed.
// Proves: native CLI and MCP both perform only GET /myself then PUT /issue/{ISSUE}/assignee with the fixed JSON name body and scoped experimental header.
// Flow: execute a native jira-cli assignment and a literal jira_command assignment against the HTTPS fixture, inspect each request pair, exact bodies, results, redaction and request count, then close.
#[tokio::test]
async fn self_assignment_uses_fixed_wire_contract() {
    let f = Fixture::start().await;
    f.set_identity(MockResponse::json(
        "200 OK",
        json!({"name":"MiXeD_Fixture-λ","active":true,"deleted":false}),
    ));
    let out = f
        .native_cli(true, true, 10)
        .args(["assign-self", "TEST-123"])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let val: Value = serde_yaml_ng::from_str(&text).unwrap();
    assert_eq!(
        (&val["issue"], &val["accepted"]),
        (&json!("TEST-123"), &json!(true))
    );
    assert!(
        val["message"]
            .as_str()
            .unwrap()
            .contains("not independently verified")
            && !text.contains("MiXeD_Fixture-λ")
            && !text.contains("fixture-secret")
    );

    let mut c = f.write_client().await;
    let res = call_literal(&c, &["assign-self", "987654"]).await;
    assert_eq!(
        (&res["issue"], &res["accepted"]),
        (&json!("987654"), &json!(true))
    );
    assert!(!res.to_string().contains("MiXeD_Fixture-λ"));

    let reqs = f.requests();
    assert_eq!(reqs.len(), 4);
    for (idx, issue) in [(0, "TEST-123"), (2, "987654")] {
        assert_myself_req(&reqs[idx]);
        assert_put_req(&reqs[idx + 1], issue);
        assert_eq!(
            reqs[idx + 1].split_once("\r\n\r\n").unwrap().1,
            r#"{"name":"MiXeD_Fixture-λ"}"#
        );
    }
    assert!(f.rogue.requests().is_empty());
    c.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Jira assignment diagnostics are selected, bounded and redacted without following redirects.
// Scenario: (JIRA-007-e) | specs/jira/spec.md#scenario-assignment-errors-are-bounded-and-redacted
// HTTP 400/401/404/redirect errors hide private values; server/non-204 success outcomes are never claimed as accepted.
// Proves: Tested HTTP 400/401/404/302/500 assignment errors omit selected private values and never follow redirects; HTTP 200 is rejected by the only-204 acceptance rule, and a prewrite identity failure reports that no PUT occurred.
// Flow: start the controlled write-enabled fixture and call assignment through production MCP for 400/401/404/302/500 responses, asserting selected-secret removal and request/redirect counts; separately reject unexpected 200 under the HTTP-204 rule, verify prewrite 401 makes no PUT, then close.
#[tokio::test]
async fn self_assignment_sanitizes_remote_failures() {
    let f = Fixture::start().await;
    let mut c = f.write_client().await;
    let body = serde_json::to_vec(&json!({"errorMessages":["Rejected TEST-123 for fixture-reader; fixture-secret"],"errors":{"assignee":"fixture-reader on TEST-123: fixture-secret"},"unrelated":"unrelated-private-data","stackTrace":"withheld"})).unwrap();
    for (status, expected) in [
        ("400 Bad Request", "HTTP 400"),
        ("401 Unauthorized", "HTTP 401"),
        ("404 Not Found", "HTTP 404"),
        ("302 Found", "HTTP 302"),
        ("500 Internal Server Error", "HTTP 500"),
    ] {
        let extra = if status == "302 Found" {
            format!("Location: {}/capture\r\n", f.rogue.site)
        } else {
            String::new()
        };
        f.set_assignment(MockResponse::raw(
            status,
            "application/json",
            extra,
            body.clone(),
        ));
        let before = f.requests().len();
        let err = call_literal(&c, &["assign-self", "TEST-123"]).await["error"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(err.contains(expected) && err.contains("Rejected"), "{err}");
        if status == "500 Internal Server Error" {
            assert!(err.contains("outcome is uncertain") && err.contains("may have succeeded"));
        }
        for s in [
            "TEST-123",
            "fixture-reader",
            "fixture-secret",
            "unrelated-private-data",
            "stackTrace",
            &f.rogue.site,
        ] {
            assert!(!err.contains(s), "{s}: {err}");
        }
        let reqs = f.requests();
        assert_eq!(reqs.len(), before + 2);
        assert!(
            reqs[before].starts_with("GET /rest/api/2/myself HTTP/1.1")
                && reqs[before + 1].starts_with("PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1")
                && f.rogue.requests().is_empty()
        );
    }
    f.set_assignment(MockResponse::json(
        "200 OK",
        json!({"name":"fixture-reader"}),
    ));
    let before = f.requests().len();
    assert!(
        call_literal(&c, &["assign-self", "TEST-123"]).await["error"]
            .as_str()
            .unwrap()
            .contains("only HTTP 204 confirms acceptance")
    );
    assert_eq!(f.requests().len(), before + 2);

    f.set_identity(MockResponse::json(
        "401 Unauthorized",
        json!({"errorMessages":["Cannot resolve TEST-123; fixture-secret"]}),
    ));
    let before = f.requests().len();
    let err = call_literal(&c, &["assign-self", "TEST-123"]).await["error"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        err.contains("assignment PUT was not attempted")
            && err.contains("HTTP 401")
            && !err.contains("TEST-123")
            && !err.contains("fixture-secret")
    );
    assert_eq!(f.requests().len(), before + 1);
    c.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// One deadline covers identity lookup and assignment without retries.
// Scenario: (JIRA-007-f) | specs/jira/spec.md#scenario-write-deadlines-distinguish-prewrite-and-uncertain-outcomes
// A current-user timeout confirms no PUT, while a stalled started PUT reports an uncertain possibly-succeeded outcome once.
// Proves: the combined operation distinguishes prewrite failure from a potentially applied write and never retries either stage.
// Flow: stall /myself and then the assignee PUT on the controlled TLS fixture, invoke each operation through a one-second write-enabled MCP process, inspect timeout results and every captured request, release fixture handlers, and close.
#[tokio::test]
async fn self_assignment_deadlines_are_stage_aware() {
    let f = Fixture::start().await;
    f.state.stall_identity.store(true, Ordering::Release);
    let mut pre = f.write_client().await;
    let wait = f.state.identity_requested.notified();
    tokio::pin!(wait);
    wait.as_mut().enable();
    let task = spawn_command_call(&pre, json!({"args":["assign-self","TEST-123"]}));
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .unwrap();
    let res = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap();
    let err = err_str(&res);
    assert!(
        err.contains("assignment PUT was not attempted") && !err.contains("outcome is uncertain"),
        "{err}"
    );
    assert_eq!(f.requests().len(), 1);
    assert!(f.requests()[0].starts_with("GET /rest/api/2/myself HTTP/1.1"));
    f.state.release_identity.notify_one();
    pre.close().await.unwrap();

    f.state.stall_identity.store(false, Ordering::Release);
    f.state.stall_assignment.store(true, Ordering::Release);
    *f.state.identity_delay.lock().unwrap() = Duration::from_millis(500);
    let mut post = f.write_client().await;
    let before = f.requests().len();
    let wait = f.state.assignment_requested.notified();
    tokio::pin!(wait);
    wait.as_mut().enable();
    let started = tokio::time::Instant::now();
    let task = spawn_command_call(&post, json!({"args":["assign-self","TEST-123"]}));
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .unwrap();
    let res = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap();
    let err = err_str(&res);
    assert!(started.elapsed() < Duration::from_millis(1500));
    assert!(
        err.contains("outcome is uncertain")
            && err.contains("may have succeeded")
            && err.contains("Do not retry blindly"),
        "{err}"
    );
    let reqs = f.requests();
    assert_eq!(reqs.len(), before + 2);
    assert!(
        reqs[before].starts_with("GET /rest/api/2/myself HTTP/1.1")
            && reqs[before + 1].starts_with("PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1")
    );
    f.state.release_assignment.notify_one();
    post.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Cancelling after Jira observes the assignment PUT closes the active request.
// Scenario: (JIRA-007-g) | specs/jira/spec.md#scenario-cancellation-and-transport-interruption-preserve-assignment-uncertainty
// An actual MCP cancellation closes the PUT stream and never submits a second assignment request.
// Proves: cancellation of an in-flight production assignment is bounded, closes the TLS stream, and does not replay the PUT.
// Flow: start the production write-enabled MCP process and stalled TLS fixture, cancel an MCP request only after the fixture has read the complete PUT, observe stream closure, count exact requests and close the client.
#[tokio::test]
async fn self_assignment_mcp_cancellation_closes_submitted_put() {
    let f = Fixture::start().await;
    f.state.stall_assignment.store(true, Ordering::Release);
    let mut client = mcp::spawn_stdio(f.command_at(
        true,
        f.root.path(),
        Some(&f.root.path().join("downloads")),
        60,
        Some(f.openapi.url()),
        true,
    ))
    .await
    .unwrap();
    let handle =
        send_cancellable_command(&client, json!({"args":["assign-self","TEST-123"]})).await;
    tokio::time::timeout(
        Duration::from_secs(5),
        f.state.assignment_requested.notified(),
    )
    .await
    .unwrap();
    let t0 = tokio::time::Instant::now();
    tokio::time::timeout(
        Duration::from_secs(5),
        handle.cancel(Some("stop assignment request".into())),
    )
    .await
    .unwrap()
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), f.state.closed_assignment.notified())
        .await
        .unwrap();
    assert!(t0.elapsed() < Duration::from_secs(5));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let reqs = f.requests();
    assert_eq!(reqs.len(), 2);
    assert!(
        reqs[0].starts_with("GET /rest/api/2/myself HTTP/1.1")
            && reqs[1].starts_with("PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1")
    );
    assert_eq!(reqs.iter().filter(|r| r.starts_with("PUT ")).count(), 1);
    client.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// The production CLI preserves assignment stage information when cancellation is captured.
// Scenario: (JIRA-007-g) | specs/jira/spec.md#scenario-cancellation-and-transport-interruption-preserve-assignment-uncertainty
// Prewrite cancellation says no PUT; cancellation after a received PUT warns that it may have succeeded and must be inspected before retry.
// Proves: production CLI output distinguishes cancellation before and after the assignment write and exits within bounded cleanup.
// Flow: launch jira-cli with the shared cooperative cancel-file marker, set it while the TLS fixture stalls /myself and after it reads the PUT, capture output and request counts, and close fixture streams.
#[tokio::test]
async fn self_assignment_cli_cancellation_reports_stage() {
    let f = Fixture::start().await;
    for postwrite in [false, true] {
        f.state.stall_identity.store(!postwrite, Ordering::Release);
        f.state.stall_assignment.store(postwrite, Ordering::Release);
        let before = f.requests().len();
        let marker = tempfile::NamedTempFile::new().unwrap();
        let child = f
            .native_cli(true, true, 60)
            .args(["assign-self", "TEST-123"])
            .env("RUST_MCP_CANCEL_FILE", marker.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let task = tokio::spawn(child.wait_with_output());
        let (req_notify, closed_notify) = if postwrite {
            (&f.state.assignment_requested, &f.state.closed_assignment)
        } else {
            (&f.state.identity_requested, &f.state.closed_identity)
        };
        tokio::time::timeout(Duration::from_secs(5), req_notify.notified())
            .await
            .unwrap();
        marker.as_file().set_len(1).unwrap();
        tokio::time::timeout(Duration::from_secs(5), closed_notify.notified())
            .await
            .unwrap();
        let out = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!out.status.success());
        let txt = String::from_utf8_lossy(&out.stdout);
        let reqs = f.requests();
        if postwrite {
            for w in [
                "outcome is uncertain",
                "may have succeeded",
                "Do not retry blindly",
                "inspect the issue before retrying",
            ] {
                assert!(txt.contains(w), "{w}: {txt}");
            }
            assert_eq!(reqs.len(), before + 2);
            assert!(
                reqs[before].starts_with("GET /rest/api/2/myself HTTP/1.1")
                    && reqs[before + 1]
                        .starts_with("PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1")
            );
        } else {
            assert!(
                txt.contains("no assignment PUT was attempted")
                    && !txt.contains("outcome is uncertain"),
                "{txt}"
            );
            assert_eq!(reqs.len(), before + 1);
            assert!(reqs[before].starts_with("GET /rest/api/2/myself HTTP/1.1"));
        }
    }
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// A transport interruption after Jira receives a PUT is uncertain and is not replayed.
// Scenario: (JIRA-007-g) | specs/jira/spec.md#scenario-cancellation-and-transport-interruption-preserve-assignment-uncertainty
// Closing the HTTP/1 TLS fixture after the complete PUT produces an uncertain result and exactly one PUT.
// Proves: a real connection loss after request submission does not cause the fixed Jira client to replay the write.
// Flow: run the production jira-cli through CliWrapper, let the HTTP/1 fixture read the full assignment PUT and close without a response, capture the uncertain transport error, assert one PUT and stop the fixture.
#[tokio::test]
async fn self_assignment_transport_interruption_is_not_replayed() {
    let f = Fixture::start().await;
    f.state.stall_assignment.store(true, Ordering::Release);
    let wrapper = f.cli_wrapper(60, true, false);
    let args = vec!["assign-self".into(), "TEST-123".into()];
    let task = tokio::spawn(async move { wrapper.run(&args, None).await });
    tokio::time::timeout(
        Duration::from_secs(5),
        f.state.assignment_requested.notified(),
    )
    .await
    .unwrap();
    f.state.release_assignment.notify_one();
    let out = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    for w in [
        "outcome is uncertain",
        "may have succeeded",
        "Do not retry blindly",
        "transport failed after starting",
    ] {
        assert!(out.contains(w), "{w}: {out}");
    }
    let reqs = f.requests();
    assert_eq!(reqs.len(), 2);
    assert!(
        reqs[0].starts_with("GET /rest/api/2/myself HTTP/1.1")
            && reqs[1].starts_with("PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1")
    );
    assert_eq!(reqs.iter().filter(|r| r.starts_with("PUT ")).count(), 1);
}

// Requirement: (JIRA-004) | specs/jira/spec.md#requirement-jira-004-startup-and-transport
// Invalid security configuration is rejected before serving.
// Scenario: (JIRA-004-a) | specs/jira/spec.md#scenario-invalid-startup-fails-closed
// Public binds, unsafe origins, invalid tokens/roots and --write without required site credentials fail before serving.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// Jira is loopback-only in every mode.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// Public IPv4 and IPv6 binds fail.
// Proves: Rejected startup configurations exit before serving without echoing the tested token values to stderr.
// Flow: launch the production server with public binds, unsafe sites, --write without a site, missing/invalid tokens and invalid roots; assert nonzero exits and that tested token values are absent from stderr.
#[tokio::test]
async fn startup_rejections() {
    let f = Fixture::start().await;
    for args in [
        vec!["--bind", "0.0.0.0:8080"],
        vec!["--bind", "[::]:8080"],
        vec!["--write"],
        vec!["--jira-site", "http://jira.example.org"],
        vec!["--jira-site", "https://user:pass@jira.example.org"],
        vec!["--jira-site", "https://jira.example.org/path"],
        vec!["--jira-site", "https://jira.example.org?x=y"],
        vec!["--jira-site", "https://jira.example.org#x"],
        vec!["--download-root", "."],
    ] {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"))
            .args(["--openapi-url", f.openapi.url()])
            .args(args)
            .env("JIRA_API_TOKEN", "fixture-secret")
            .output()
            .await
            .unwrap();
        assert!(
            !out.status.success()
                && !String::from_utf8_lossy(&out.stderr).contains("fixture-secret")
        );
    }
    for token in [None, Some(""), Some("bad\nsecret")] {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
        cmd.args([
            "--openapi-url",
            f.openapi.url(),
            "--jira-site",
            "https://jira.example.org",
        ]);
        match token {
            Some(t) => {
                cmd.env("JIRA_API_TOKEN", t);
            }
            None => {
                cmd.env_remove("JIRA_API_TOKEN");
            }
        }
        let out = cmd.output().await.unwrap();
        assert!(
            !out.status.success() && !String::from_utf8_lossy(&out.stderr).contains("bad\nsecret")
        );
    }
    let roots = TempDir::new().unwrap();
    let file = roots.path().join("not-directory");
    fs::write(&file, "keep").unwrap();
    for root in [file, roots.path().join("missing")] {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"))
            .args([
                "--openapi-url",
                f.openapi.url(),
                "--jira-site",
                "https://jira.example.org",
                "--download-root",
            ])
            .arg(root)
            .env("JIRA_API_TOKEN", "fixture-secret")
            .output()
            .await
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && err.contains("download root")
                && !err.contains("fixture-secret")
        );
    }
}

// Requirement: (JIRA-004) | specs/jira/spec.md#requirement-jira-004-startup-and-transport
// Streamable HTTP exposes only the product tools.
// Scenario: (JIRA-004-b) | specs/jira/spec.md#scenario-http-clients-use-the-two-tool-surface
// Two clients receive complete results through independent HTTP sessions.
// Requirement: (CMD-011) | specs/cmd/spec.md#requirement-cmd-011-streamable-http-serving
// Shared HTTP serving creates client sessions.
// Scenario: (CMD-011-a) | specs/cmd/spec.md#scenario-client-connects-and-gets-a-private-session
// Both clients independently drive the real /mcp endpoint.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// The production Jira server serves /mcp.
// Scenario: (TRANS-002-a) | specs/transport/spec.md#scenario-clients-connect-to-mcp-and-get-private-sessions
// Two clients drive distinct shared-transport sessions.
// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: HTTP returns complete results and removed tools cannot be invoked.
// Flow: connect two clients, request data and catalog, reject removed tools, assert one remote request, close and stop server.
#[tokio::test]
async fn http_complete_results() {
    let f = Fixture::start().await;
    let (mut first, second, child) =
        mcp::spawn_http_pair(f.command(true), Duration::from_secs(30)).await;
    assert_eq!(
        mcp::tool_names(&first).await,
        ["jira_command", "jira_jql_watch"]
    );
    assert!(
        get(
            &first,
            json!({"path":"/rest/api/2/mypermissions","query":{}})
        )
        .await["data"]
            .is_object()
    );
    assert!(cat(&second, json!({})).await["categories"].is_array());
    for tool in ["read_output", "search_output"] {
        rejected_schema(&second, tool, json!({})).await;
    }
    assert_eq!(f.requests().len(), 1);
    first.close().await.unwrap();
    mcp::stop_http(second, child).await;

    let mut cmd = f.command(true);
    cmd.args(["--tool-mode", "codemode"]);
    let (_, client, child) = mcp::spawn_http(cmd, Duration::from_secs(30)).await;
    let names = mcp::tool_names(&client).await;
    for tool in [
        "jira_mypermissions",
        "jira_download_attachment",
        "jira_jql_watch",
    ] {
        assert!(names.iter().any(|n| n == tool));
    }
    for tool in [
        "jira_command",
        "jira_catalog",
        "jira_get",
        "jira_assign_self",
    ] {
        assert!(!names.iter().any(|n| n == tool));
        let err = client
            .peer()
            .call_tool(CallToolRequestParams::new(tool).with_arguments(serde_json::Map::new()))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Unknown tool"));
    }
    assert!(semantic_call(&client, "jira_mypermissions", json!({})).await["data"].is_object());
    mcp::stop_http(client, child).await;
}

// Requirement: (JIRA-006) | specs/jira/spec.md#requirement-jira-006-cli-frontends
// Writer subprocesses retain cancellation cleanup and replacement protection.
// Scenario: (JIRA-006-b) | specs/jira/spec.md#scenario-cancel-writer-cli-safely
// Cancelling active downloads removes owned partials, preserves replacements and permits later downloads.
// Requirement: (CMD-015) | specs/cmd/spec.md#requirement-cmd-015-cli-first-mcp-adapters
// MCP cancellation cooperatively stops a writer before forced termination.
// Scenario: (CMD-015-e) | specs/cmd/spec.md#scenario-cooperative-writer-cancellation
// Actual cancellation notifications stop active native writes and retain subsequent usability.
// Proves: cancellation of a real CLI-backed download closes the response promptly, cleans the owned partial destination, does not delete a replacement, and leaves later commands usable.
// Flow: start synthetic HTTPS/MCP, begin stalled downloads, observe partial files, optionally replace one basename, cancel request handles, observe closed TLS streams and safe filesystem state, complete another download, close and clean fixtures.
#[tokio::test]
async fn cancel_active_cli_download_safely() {
    let f = Fixture::start().await;
    let mut client = mcp::spawn_stdio(f.command_with_timeout(true, true, 60))
        .await
        .unwrap();
    let root = f.root.path().join("downloads");
    for replacement in [false, true] {
        let filename = if replacement {
            "cancel-replaced.bin"
        } else {
            "cancel-owned.bin"
        };
        let path = root.join(filename);
        let handle = send_cancellable_command(
            &client,
            json!({"args":["get","--attachment-id","12","--save-as",filename]}),
        )
        .await;
        wait_until(Duration::from_secs(10), || {
            fs::metadata(&path).is_ok_and(|m| m.len() >= 7)
        })
        .await;
        if replacement {
            fs::rename(&path, root.join("moved-partial.bin")).unwrap();
            fs::write(&path, "keep replacement").unwrap();
        }
        handle
            .cancel(Some("stop approved download".into()))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), f.state.closed_download.notified())
            .await
            .unwrap();
        if replacement {
            assert_eq!(fs::read_to_string(&path).unwrap(), "keep replacement");
        } else {
            wait_until(Duration::from_secs(5), || !path.exists()).await;
        }
    }
    assert_eq!(dl(&client, "1", "after-cancel.bin").await["bytes"], 4);
    assert_eq!(
        fs::read(root.join("after-cancel.bin")).unwrap(),
        [0, 1, 2, 255]
    );
    client.close().await.unwrap();
}

// Requirement: (CMD-015) | specs/cmd/spec.md#requirement-cmd-015-cli-first-mcp-adapters
// All parent execution cancellation triggers retain native writer cleanup.
// Scenario: (CMD-015-f) | specs/cmd/spec.md#scenario-dropped-callers-and-parent-deadlines
// Dropping the actual wrapper future and its independent deadline stop an active production CLI safely.
// Proves: caller-future drop and parent-only process deadlines cooperatively clean owned download files before forced termination and leave the same wrapper usable.
// Flow: configure the product wrapper around the production Jira CLI and synthetic HTTPS, observe stalled partial files, abort one caller and independently expire another parent deadline while HTTP remains live, assert closed streams/cleanup/status, download again and clean fixtures.
#[tokio::test]
async fn dropped_caller_and_parent_deadline_cleanup() {
    let f = Fixture::start().await;
    let root = f.root.path().join("downloads");
    for deadline in [false, true] {
        let wrapper = Arc::new(f.cli_wrapper(if deadline { 1 } else { 60 }, false, true));
        wrapper.check_configuration().await.unwrap();
        let filename = if deadline {
            "parent-deadline.bin"
        } else {
            "dropped-caller.bin"
        };
        let path = root.join(filename);
        let running = Arc::clone(&wrapper);
        let args = vec![
            "get".into(),
            "--attachment-id".into(),
            "12".into(),
            "--save-as".into(),
            filename.into(),
        ];
        let task = tokio::spawn(async move { running.run(&args, None).await });
        wait_until(Duration::from_secs(10), || {
            fs::metadata(&path).is_ok_and(|m| m.len() >= 7)
        })
        .await;
        if deadline {
            let res = tokio::time::timeout(Duration::from_secs(7), task)
                .await
                .unwrap()
                .unwrap();
            assert!(
                res.contains("status: timed_out")
                    && res.contains("exit_code: 1")
                    && !res.contains("forced termination"),
                "{res}"
            );
        } else {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        }
        tokio::time::timeout(Duration::from_secs(5), f.state.closed_download.notified())
            .await
            .unwrap();
        wait_until(Duration::from_secs(5), || !path.exists()).await;
        let recovered = if deadline {
            "recovered-deadline.bin"
        } else {
            "recovered-drop.bin"
        };
        let res = wrapper
            .run(
                &[
                    "get".into(),
                    "--attachment-id".into(),
                    "1".into(),
                    "--save-as".into(),
                    recovered.into(),
                ],
                None,
            )
            .await;
        assert!(res.starts_with("exit_code: 0"), "{res}");
        assert_eq!(fs::read(root.join(recovered)).unwrap(), [0, 1, 2, 255]);
    }
}
