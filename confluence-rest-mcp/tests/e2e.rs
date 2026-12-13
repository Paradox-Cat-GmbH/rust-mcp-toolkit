//! Production binary + MCP + local HTTPS only. All credentials/content are synthetic.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
#[path = "../../cmd-mcp/tests/support/companion_path.rs"]
mod companion_path;
#[path = "../../cmd-mcp/tests/support/cli_response.rs"]
mod structured_response;
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
    transport::{StreamableHttpClientTransport, TokioChildProcess},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Seek, SeekFrom},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type Client = RunningService<RoleClient, ()>;

async fn code_call(client: &Client, tool: &str, args: Value) -> Value {
    let response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new(tool.to_owned())
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    serde_json::from_str(&response.content[0].as_text().unwrap().text).unwrap()
}

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: Confluence modes expose typed JSON operations without bypassing read policy.
// Flow: launch each mode, inspect tools, query a fixture endpoint and reject unapproved paths and parameters.
#[tokio::test]
async fn tool_modes() {
    let help = command().arg("--help").output().await.unwrap();
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("--tool-mode") && help.contains("direct") && help.contains("codemode"));
    assert!(
        !command()
            .args(["--tool-mode", "invalid"])
            .output()
            .await
            .unwrap()
            .status
            .success()
    );
    for mode in [None, Some("direct")] {
        let mut cmd = command();
        if let Some(mode) = mode {
            cmd.args(["--tool-mode", mode]);
        }
        let mut client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
        let tools = client.peer().list_tools(Default::default()).await.unwrap();
        assert_eq!(
            tools
                .tools
                .iter()
                .map(|t| t.name.as_ref())
                .collect::<Vec<_>>(),
            ["confluence_command"]
        );
        let catalog = call(&client, "confluence_catalog", json!({})).await;
        assert!(catalog["endpoint_count"].is_number());
        assert_eq!(catalog["cli"]["tool"], "confluence_command");
        client.close().await.unwrap();
    }
    let f = Fixture::start().await;
    let mut cmd = f.command(true);
    cmd.args(["--tool-mode", "codemode"]);
    let mut client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    let tools = client.peer().list_tools(Default::default()).await.unwrap();
    let mut names = tools
        .tools
        .iter()
        .map(|t| t.name.as_ref())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names, ["confluence_catalog", "confluence_get"]);
    for (name, keys) in [
        (
            "confluence_catalog",
            &["cli", "endpoint_count", "error"][..],
        ),
        ("confluence_get", &["data", "error"][..]),
    ] {
        let description = tools
            .tools
            .iter()
            .find(|t| t.name == name)
            .unwrap()
            .description
            .as_deref()
            .unwrap();
        for key in keys {
            assert!(description.contains(key), "{description}");
        }
    }
    let catalog = code_call(&client, "confluence_catalog", json!({})).await;
    assert!(catalog["cli"].get("tool").is_none());
    assert_eq!(
        catalog["cli"]["codemode_tools"],
        json!({"catalog":"confluence_catalog", "get":"confluence_get"})
    );
    assert!(!catalog.to_string().contains("confluence_command"));
    assert!(
        client
            .peer()
            .call_tool(
                CallToolRequestParams::new("confluence_command")
                    .with_arguments(serde_json::Map::new())
            )
            .await
            .is_err()
    );
    assert_eq!(
        code_call(
            &client,
            "confluence_catalog",
            json!({"search":"-missing", "limit":1})
        )
        .await["total"],
        0
    );
    let data = code_call(
        &client,
        "confluence_get",
        json!({"path":"/rest/api/content", "query":{"title":"-a=b"}}),
    )
    .await;
    assert!(data["data"].is_object());
    let request = f.requests.lock().unwrap()[0].clone();
    let url = reqwest::Url::parse(&format!(
        "https://localhost{}",
        request.split_whitespace().nth(1).unwrap()
    ))
    .unwrap();
    assert_eq!(
        url.query_pairs().find(|(k, _)| k == "title").unwrap().1,
        "-a=b"
    );
    for args in [
        json!({"path":"/rest/api/user"}),
        json!({"path":"/rest/api/content", "query":{"unknown":"x"}}),
        json!({"path":"/rest/api/content", "query":{"title=bad":"x"}}),
    ] {
        let failure = code_call(&client, "confluence_get", args).await;
        assert!(failure["error"].is_string());
        assert!(failure.get("output").is_none());
    }
    let unknown = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("confluence_get").with_arguments(
                json!({"path":"/rest/api/content","extra":true})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await;
    assert!(unknown.is_err() || unknown.unwrap().is_error == Some(true));
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    client.close().await.unwrap();
}
const OVERFLOW_JSON_PREFIX: &[u8] = br#"{"large":""#;
const OVERFLOW_JSON_TAIL: &[u8] = b"fixture-secret overflow-tail-marker\"}";

async fn wire(client: &Client, tool: &str, args: Value) -> Value {
    let response = tokio::time::timeout(
        Duration::from_secs(120),
        client.peer().call_tool(
            CallToolRequestParams::new("confluence_command").with_arguments(
                structured_response::arguments(tool, args)
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    for item in serde_json::to_value(&response).unwrap()["content"]
        .as_array()
        .unwrap()
    {
        if let Some(text) = item["text"].as_str() {
            assert!(text.len() <= cmd_mcp::OUTPUT_LIMIT);
            assert!(!text.contains("fixture-secret"));
        }
    }
    structured_response::decode(&response).unwrap()
}

async fn call(client: &Client, tool: &str, args: Value) -> Value {
    let result = wire(client, tool, args).await;
    if result.get("error").is_none() {
        assert!(
            result.get("output").is_none(),
            "JSON must not be string-wrapped"
        );
    }
    result
}

fn command() -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_confluence-rest-mcp"));
    command
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_confluence-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .env_remove("CONFLUENCE_API_TOKEN")
        .kill_on_drop(true);
    command
}

struct Fixture {
    root: TempDir,
    site: String,
    requests: Arc<Mutex<Vec<String>>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
impl Fixture {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        std::fs::write(root.path().join("ca.pem"), cert.cert.pem()).unwrap();
        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        let config = tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.cert.der().clone()],
                tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer::from(
                    cert.signing_key.serialize_der(),
                )
                .into(),
            )
            .unwrap();
        let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let local = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let foreign = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!("https://localhost:{}", local.local_addr().unwrap().port());
        let redirect = format!(
            "https://localhost:{}/capture",
            foreign.local_addr().unwrap().port()
        );
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        for listener in [local, foreign] {
            let tls = tls.clone();
            let requests = requests.clone();
            let redirect = redirect.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    let Ok((socket, _)) = listener.accept().await else { break; };
                    let tls = tls.clone();
                    let requests = requests.clone();
                    let redirect = redirect.clone();
                    tokio::spawn(async move {
                        let Ok(mut stream) = tls.accept(socket).await else { return; };
                        let mut bytes = Vec::new();
                        let mut buffer = [0;4096];
                        while !bytes.windows(4).any(|s| s == b"\r\n\r\n") {
                            let Ok(n) = stream.read(&mut buffer).await else { return; };
                            if n == 0 || bytes.len() > 65536 { return; }
                            bytes.extend_from_slice(&buffer[..n]);
                        }
                        let request = String::from_utf8(bytes).unwrap();
                        let target = request.split_whitespace().nth(1).unwrap().to_owned();
                        requests.lock().unwrap().push(request);
                        let url = reqwest::Url::parse(&format!("https://localhost{target}")).unwrap();
                        let query: BTreeMap<_,_> = url.query_pairs().collect();
                        let mode = query.get("title").map(|v| v.as_ref()).unwrap_or("");
                        if mode == "over-limit" {
                            let body_length = cmd_mcp::OUTPUT_LIMIT + 1;
                            let filler_length = body_length - OVERFLOW_JSON_PREFIX.len() - OVERFLOW_JSON_TAIL.len();
                            let header = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {body_length}\r\nConnection: close\r\n\r\n");
                            if stream.write_all(header.as_bytes()).await.is_err()
                                || stream.write_all(OVERFLOW_JSON_PREFIX).await.is_err()
                            {
                                return;
                            }
                            let chunk = [b'x'; 256 * 1024];
                            let mut remaining = filler_length;
                            while remaining > 0 {
                                let size = remaining.min(chunk.len());
                                if stream.write_all(&chunk[..size]).await.is_err() {
                                    return;
                                }
                                remaining -= size;
                            }
                            if stream.write_all(OVERFLOW_JSON_TAIL).await.is_ok() {
                                let _ = stream.shutdown().await;
                            }
                            return;
                        }
                        let mut status = "200 OK";
                        let mut kind = "application/json";
                        let mut extra = String::new();
                        let body = match mode {
                            "redirect" => {status = "302 Found"; extra = format!("Location: {redirect}\r\n"); Vec::new()},
                            "failure" => {status = "403 Forbidden"; br#"{"message":"fixture-secret private-page"}"#.to_vec()},
                            "html" => {kind = "text/html"; b"<html>fixture-secret login</html>".to_vec()},
                            "binary" => {kind = "application/octet-stream"; vec![0,255]},
                            "malformed" => b"{fixture-secret".to_vec(),
                            "escaped" => br#"{"fixture\u002dsecret":["fixture\u002dsecret"]}"#.to_vec(),
                            "key-collision" => br#"{"redactionProbe":{"prefix-fixture-secret-suffix":"collision-private-value","prefix-[REDACTED]-suffix":"existing-redacted-value"},"safe":"success-only-data"}"#.to_vec(),
                            "overflow" => serde_json::to_vec(&json!({"large":"x".repeat(2*1024*1024)})).unwrap(),
                            "retained" => serde_json::to_vec(&json!({"rows":(0..300).map(|i| json!({"index":i,"text":format!("row-λ-{i:03}-{}", "z".repeat(100)),"token":"fixture-secret"})).collect::<Vec<_>>()})).unwrap(),
                            "storage" => serde_json::to_vec(&json!({"body":{"storage":{"value":format!("<p>{}New Features🙂{}</p>", "λ\\\"".repeat(3000), "🙂é\\\"".repeat(1000)),"representation":"storage"}}})).unwrap(),
                            "typed" => serde_json::to_vec(&json!({"rows":[{"id":"00123","text":"first\n\nlast\n","json_string":"{\"a\":1}","boolean_string":"true","empty":"","null":null,"enabled":true,"count":2,"empty_list":[],"empty_map":{},"special:key":"λ🙂"}],"final":"unterminated"})).unwrap(),
                            "slow" => {
                                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{").await;
                                tokio::time::sleep(Duration::from_secs(3)).await; return;
                            },
                            "truncated" => {
                                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{").await;
                                let _ = stream.shutdown().await; return;
                            },
                            _ => serde_json::to_vec(&json!({"results":[{"id":"123","title":"Example","body":{"storage":{"value":"<p>Stored page</p>","representation":"storage"}}},{"id":"124","title":"Example"}],"start":0,"limit":2,"size":2,"token":"fixture-secret"})).unwrap(),
                        };
                        let header = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",body.len());
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(&body).await;
                        let _ = stream.shutdown().await;
                    });
                }
            }));
        }
        Self {
            root,
            site,
            requests,
            tasks,
        }
    }
    fn command(&self, ca: bool) -> tokio::process::Command {
        let mut cmd = command();
        cmd.args(["--confluence-site", &self.site, "--timeout-seconds", "1"])
            .env("CONFLUENCE_API_TOKEN", "fixture-secret")
            .env("HTTPS_PROXY", "http://127.0.0.1:1");
        if ca {
            cmd.arg("--confluence-ca-cert")
                .arg(self.root.path().join("ca.pem"));
        }
        cmd
    }
    async fn client(&self) -> Client {
        ().serve(TokioChildProcess::new(self.command(true)).unwrap())
            .await
            .unwrap()
    }
}

// Requirement: (CONF-001) | specs/confluence/spec.md#requirement-conf-001-read-only-content-access
// Supported reads use fixed-origin HTTPS Bearer authentication and structured queries.
// Scenario: (CONF-001-a) | specs/confluence/spec.md#scenario-supported-reads-and-query-encoding
// Page lookup, body, search, spaces, children, comments and attachment metadata emit GET only.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The Confluence binary supports default stdio transport.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// A production child serves MCP without a bind flag.
// Proves: configured reads and catalog examples preserve result lists and queries without changing authentication or injecting projections.
// Flow: start local TLS fixture and production binary, call supported routes and catalog examples, inspect decoded queries/auth/body/list output and existing history suppression, close MCP.
#[tokio::test]
async fn supported_reads_and_encoding() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let title = "Example λ + & % # / ?";
    let value = call(&c,"confluence_get",json!({"path":"/rest/api/content","query":{"spaceKey":"DEMO","title":title,"type":"page","expand":"body.storage,version","start":"0","limit":"2"}})).await;
    assert_eq!(value["data"]["results"].as_array().unwrap().len(), 2);
    assert_eq!(
        value["data"]["results"][0]["body"]["storage"]["value"],
        "<p>Stored page</p>"
    );
    assert_eq!(value["data"]["token"], "[REDACTED]");
    let cql = r#"space = DEMO AND text ~ "λ & + % \"quoted\"" ORDER BY lastmodified DESC"#;
    for args in [
        json!({"path":"/rest/api/content/123","query":{"expand":"body.storage,space,version"}}),
        json!({"path":"/rest/api/search","query":{"cql":cql,"start":"1","limit":"2","expand":"content.body.storage"}}),
        json!({"path":"/rest/api/space","query":{"spaceKey":"DEMO","limit":"2"}}),
        json!({"path":"/rest/api/space/DEMO","query":{"expand":"description.plain,homepage"}}),
        json!({"path":"/rest/api/content/123/child/page","query":{"limit":"2"}}),
        json!({"path":"/rest/api/content/123/child/comment","query":{"expand":"body.storage","limit":"2"}}),
        json!({"path":"/rest/api/content/123/child/attachment","query":{"filename":"example.pdf","expand":"version","limit":"2"}}),
    ] {
        assert!(call(&c, "confluence_get", args).await["data"].is_object());
    }
    let requests = f.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 8);
    for request in &requests {
        assert!(request.starts_with("GET /rest/api/"));
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer fixture-secret\r\n")
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains("accept: application/json\r\n")
        );
    }
    let parse = |request: &str| {
        reqwest::Url::parse(&format!(
            "https://localhost{}",
            request.split_whitespace().nth(1).unwrap()
        ))
        .unwrap()
    };
    let first = parse(&requests[0]);
    assert_eq!(
        first.query_pairs().find(|(k, _)| k == "title").unwrap().1,
        title
    );
    let search = parse(&requests[2]);
    assert_eq!(
        search.query_pairs().find(|(k, _)| k == "cql").unwrap().1,
        cql
    );
    for i in [1, 2] {
        assert_eq!(
            parse(&requests[i])
                .query_pairs()
                .filter(|(k, _)| k == "updateHistory")
                .collect::<Vec<_>>(),
            vec![("updateHistory".into(), "false".into())]
        );
    }
    // Execute authoritative catalog examples through MCP/HTTPS, including metadata-only calls.
    for path in [
        "/rest/api/content",
        "/rest/api/content/{id}",
        "/rest/api/content/{id}/child/page",
        "/rest/api/content/{id}/child/comment",
        "/rest/api/content/{id}/child/attachment",
        "/rest/api/search",
        "/rest/api/space",
        "/rest/api/space/{spaceKey}",
    ] {
        let detail = call(&c, "confluence_catalog", json!({"path":path})).await;
        let example = &detail["endpoint"]["example"];
        let before = f.requests.lock().unwrap().len();
        assert!(call(&c, "confluence_get", example.clone()).await["data"].is_object());
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), before + 1);
        let url = parse(requests.last().unwrap());
        assert_eq!(url.path(), example["path"].as_str().unwrap());
        let actual: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
        let mut expected: BTreeMap<String, String> =
            serde_json::from_value(example["query"].clone()).unwrap();
        if matches!(path, "/rest/api/content/{id}" | "/rest/api/search") {
            expected.insert("updateHistory".into(), "false".into());
        }
        assert_eq!(
            actual, expected,
            "No new projections or defaults may be injected"
        );
    }
    c.close().await.unwrap();
}

// Requirement: (CONF-001) | specs/confluence/spec.md#requirement-conf-001-read-only-content-access
// Caller-controlled destinations, mutation options and noncatalogued reads fail closed.
// Scenario: (CONF-001-b) | specs/confluence/spec.md#scenario-policy-rejections-before-network
// Unsafe routes, schemas, query options, expansions and pagination never reach HTTPS.
// Proves: only the curated read boundary is callable; methods, bodies, download paths and render/history options cannot bypass it.
// Flow: start local fixture and production MCP, submit route/query/schema bypasses, assert errors and zero server requests, close.
#[tokio::test]
async fn policy_rejections_before_network() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    for path in [
        "https://example.invalid/rest/api/content",
        "//example.invalid/rest/api/content",
        "/rest/api/../content",
        "/rest/api/%63ontent",
        "/rest/api/%252e/content",
        "/rest/api//content",
        "/rest/api/content?limit=1",
        "/rest/api/content#x",
        "/rest/api/content\\1",
        "/rest/api/content/0",
        "/rest/api/content/18446744073709551616",
        "/rest/api/content/search",
        "/rest/api/content/123/move",
        "/rest/api/content/123/child",
        "/rest/api/content/123/child/attachment/456",
        "/rest/api/content/123/restriction",
        "/rest/api/user",
        "/rest/api/settings/systemInfo",
        "/download/attachments/123/file",
        "/pages/viewpage.action",
        "/rest/api/contentbody/convert/view",
    ] {
        assert!(
            call(&c, "confluence_get", json!({"path":path})).await["error"].is_string(),
            "{path}"
        );
    }
    for query in [
        json!({"updateHistory":"true"}),
        json!({"updateHistory":"false"}),
        json!({"UPDATEHISTORY":"false"}),
        json!({"embeddedContentRender":"true"}),
        json!({"expand":"body.view"}),
        json!({"expand":"body.export_view"}),
        json!({"expand":"body.storage,body.view"}),
        json!({"expand":"body.storage "}),
        json!({"expand":""}),
        json!({"limit":"0"}),
        json!({"limit":"201"}),
        json!({"limit":"+1"}),
        json!({"start":"-1"}),
        json!({"start":"4294967296"}),
        json!({"title":"x\n"}),
        json!({"title":"x".repeat(8193)}),
        json!({"unknown":"x"}),
    ] {
        assert!(
            call(
                &c,
                "confluence_get",
                json!({"path":"/rest/api/content","query":query})
            )
            .await["error"]
                .is_string()
        );
    }
    for args in [
        json!({"path":"/rest/api/search"}),
        json!({"path":"/rest/api/search","query":{"cql":" "}}),
        json!({"path":"/rest/api/content/123","query":{"version":"0"}}),
        json!({"path":"/rest/api/space/DEMO","query":{"limit":"1"}}),
    ] {
        assert!(call(&c, "confluence_get", args).await["error"].is_string());
    }
    for extra in [
        json!({"method":"POST"}),
        json!({"method":"PUT"}),
        json!({"method":"DELETE"}),
        json!({"headers":{"Authorization":"bad"}}),
        json!({"token":"bad"}),
        json!({"body":{}}),
        json!({"command":"curl"}),
        json!({"save_as":"file"}),
        json!({"url":"https://example.invalid"}),
    ] {
        let mut args = json!({"path":"/rest/api/content"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let result = call(&c, "confluence_get", args).await;
        assert!(result["error"].is_string(), "{result}");
    }
    assert!(f.requests.lock().unwrap().is_empty());
    c.close().await.unwrap();
}

// Requirement: (CONF-001) | specs/confluence/spec.md#requirement-conf-001-read-only-content-access
// The configured token is redacted from responses and colliding-key results fail closed.
// Scenario: (CONF-001-c) | specs/confluence/spec.md#scenario-transport-secrets-and-response-bounds
// Production TLS responses with colliding redacted keys return no partial data or sensitive diagnostics.
// Requirement: (CONF-003) | specs/confluence/spec.md#requirement-conf-003-complete-response-output
// Oversized successful responses return an explicitly incomplete redacted diagnostic tail.
// Scenario: (CONF-003-b) | specs/confluence/spec.md#scenario-overflow-returns-a-redacted-tail
// A response over 64 MiB reaches EOF with its cause and redacted tail, without partial data.
// Requirement: (CMD-001) | specs/cmd/spec.md#requirement-cmd-001-bounded-timeout-parser
// Confluence REST calls use the configured bounded timeout.
// Scenario: (CMD-001-a) | specs/cmd/spec.md#scenario-valid-timeout-values-are-accepted
// A valid one-second timeout bounds a stalled Confluence request.
// Proves: the production REST path enforces TLS and its configured deadline, rejects redirects and invalid responses, redacts known secrets, withholds colliding-key responses without partial data, preserves the two-MiB success, and reports a >64 MiB response as incomplete with a redacted tail.
// Flow: start the local TLS fixture and one-second production MCP client, exercise response, escaped-secret and key-collision modes, then run the native CLI with a longer deadline against the bounded streamed overflow; assert failure cause, redacted tail, no partial data, exact request count and no redirect traffic, verify TLS trust/name failures, then close clients.
#[tokio::test]
async fn transport_secrets_and_response_bounds() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    for (mode, expected) in [
        ("redirect", "HTTP 302"),
        ("failure", "HTTP 403"),
        ("html", "must return JSON"),
        ("binary", "must return JSON"),
        ("malformed", "malformed JSON"),
        ("key-collision", "credential redaction"),
        ("slow", "deadline"),
        ("truncated", "read failed"),
    ] {
        let result = call(
            &c,
            "confluence_get",
            json!({"path":"/rest/api/content","query":{"title":mode}}),
        )
        .await;
        let Some(message) = result["error"].as_str() else {
            panic!("{mode}: expected a string error, got {result}");
        };
        assert!(
            message.contains(expected) || mode == "slow" && message.contains("timed out"),
            "{mode}: {result}"
        );
        assert!(result.get("data").is_none(), "{mode}: {result}");
        assert!(!result.to_string().contains("fixture-secret"));
        assert!(!result.to_string().contains("private-page"));
        assert!(!result.to_string().contains("Location"));
        if mode == "key-collision" {
            assert!(!result.to_string().contains("prefix-"));
            assert!(!result.to_string().contains("collision-private-value"));
            assert!(!result.to_string().contains("existing-redacted-value"));
            assert!(!result.to_string().contains("success-only-data"));
        }
    }
    let escaped = call(
        &c,
        "confluence_get",
        json!({"path":"/rest/api/content","query":{"title":"escaped"}}),
    )
    .await;
    assert_eq!(escaped["data"]["[REDACTED]"][0], "[REDACTED]");
    let large = call(
        &c,
        "confluence_get",
        json!({"path":"/rest/api/content","query":{"title":"overflow"}}),
    )
    .await;
    assert_eq!(
        large["data"]["large"].as_str().unwrap().len(),
        2 * 1024 * 1024
    );
    let mut native = tokio::process::Command::new(env!("CARGO_BIN_EXE_confluence-cli"));
    native
        .args([
            "--confluence-site",
            &f.site,
            "--timeout-seconds",
            "60",
            "--confluence-ca-cert",
        ])
        .arg(f.root.path().join("ca.pem"))
        .args([
            "get",
            "--path",
            "/rest/api/content",
            "--query",
            "title=over-limit",
        ])
        .env("CONFLUENCE_API_TOKEN", "fixture-secret")
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(
            std::fs::File::create(f.root.path().join("oversized-output.yaml")).unwrap(),
        ))
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let status = tokio::time::timeout(Duration::from_secs(90), native.status())
        .await
        .unwrap()
        .unwrap();
    assert!(!status.success(), "oversized Confluence CLI call succeeded");
    let mut output = std::fs::File::open(f.root.path().join("oversized-output.yaml")).unwrap();
    let mut head = vec![0; 4096];
    output.read_exact(&mut head).unwrap();
    let head = String::from_utf8(head).unwrap();
    output.seek(SeekFrom::End(-8192)).unwrap();
    let mut tail = vec![0; 8192];
    output.read_exact(&mut tail).unwrap();
    let tail = String::from_utf8(tail).unwrap();
    assert!(
        head.contains("Confluence response output limit exceeded"),
        "overflow cause is missing"
    );
    assert!(
        head.contains("body exceeds 64 MiB"),
        "limit cause is missing"
    );
    assert!(
        head.contains("incomplete response tail"),
        "incomplete tail is missing"
    );
    assert!(
        tail.contains("overflow-tail-marker"),
        "tail marker is missing"
    );
    assert!(tail.contains("[REDACTED]"), "tail token was not redacted");
    assert!(
        !head.contains("fixture-secret") && !tail.contains("fixture-secret"),
        "tail leaked the token"
    );
    assert!(
        !head.lines().any(|line| line.starts_with("data:")),
        "overflow returned partial data"
    );
    assert_eq!(f.requests.lock().unwrap().len(), 11);
    assert!(
        !f.requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.contains("/capture"))
    );
    for cmd in [f.command(false), {
        let mut cmd = command();
        cmd.args([
            "--confluence-site",
            &f.site.replace("localhost", "127.0.0.1"),
            "--timeout-seconds",
            "1",
            "--confluence-ca-cert",
        ])
        .arg(f.root.path().join("ca.pem"))
        .env("CONFLUENCE_API_TOKEN", "fixture-secret");
        cmd
    }] {
        let mut client = ().serve(TokioChildProcess::new(cmd).unwrap()).await;
        if let Ok(ref mut client) = client {
            let result = call(
                client,
                "confluence_get",
                json!({"path":"/rest/api/content"}),
            )
            .await;
            assert!(result["error"].as_str().unwrap().contains("TLS"));
            client.close().await.unwrap();
        } else {
            panic!("TLS test server must start before making a request");
        }
    }
    assert_eq!(f.requests.lock().unwrap().len(), 11);
    c.close().await.unwrap();
}

// Requirement: (CONF-002) | specs/confluence/spec.md#requirement-conf-002-offline-progressive-catalog
// Product tools and progressive endpoint guidance are available offline.
// Scenario: (CONF-002-a) | specs/confluence/spec.md#scenario-offline-overview-and-exact-details
// Discovery and all endpoint details need neither credentials nor a site.
// Scenario: (CONF-002-b) | specs/confluence/spec.md#scenario-filtered-pagination-and-invalid-catalog-inputs
// Summary filtering/pagination is bounded and invalid modes fail explicitly.
// Requirement: (CONF-003) | specs/confluence/spec.md#requirement-conf-003-complete-response-output
// Catalog payloads are directly returned as readable structured text.
// Scenario: (CONF-003-c) | specs/confluence/spec.md#scenario-direct-readable-structured-text
// Offline catalog objects are directly parseable without an output string wrapper.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Catalog pages use readable structured fields.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// The offline tool returns YAML fields without a JSON wrapper.
// Proves: the readable offline catalog describes the callable subset and source limitations without claiming live discovery.
// Flow: start catalog-only binary without token, list tools, inspect overview/details and paginated filters, reject malformed requests and GET, close.
#[tokio::test]
async fn offline_progressive_catalog() {
    let mut c = ().serve(TokioChildProcess::new(command()).unwrap()).await.unwrap();
    let tools = c.peer().list_tools(Default::default()).await.unwrap();
    let mut names: Vec<_> = tools.tools.iter().map(|t| t.name.as_ref()).collect();
    names.sort();
    assert_eq!(names, ["confluence_command"]);
    for tool in &tools.tools {
        let description = tool.description.as_deref().unwrap();
        for topic in ["--help", "catalog", "literal", "pinned"] {
            assert!(
                description.contains(topic),
                "{}: missing {topic}",
                tool.name
            );
        }
    }
    for tool in ["read_output", "search_output"] {
        let rejected = c
            .peer()
            .call_tool(CallToolRequestParams::new(tool).with_arguments(serde_json::Map::new()))
            .await;
        assert!(rejected.is_err() || rejected.unwrap().is_error == Some(true));
    }
    let overview = call(&c, "confluence_catalog", json!({})).await;
    assert_eq!(overview["target_version"], "9.2.26");
    assert_eq!(
        overview["source"],
        "https://developer.atlassian.com/server/confluence/rest/v951/intro/"
    );
    assert_eq!(overview["endpoint_count"], 8);
    assert!(
        overview["response_selection"]
            .as_str()
            .unwrap()
            .contains("excerpts")
    );
    assert!(overview["get_example"]["query"].get("expand").is_none());
    assert!(
        overview["reference_kind"]
            .as_str()
            .unwrap()
            .contains("not live")
    );
    let mut offset = 0;
    let mut paths = Vec::new();
    loop {
        let page = call(&c, "confluence_catalog", json!({"limit":2,"offset":offset})).await;
        assert_eq!(page["total"], 8);
        for entry in page["endpoints"].as_array().unwrap() {
            paths.push(entry["path"].as_str().unwrap().to_owned());
        }
        let Some(next) = page["next_offset"].as_u64() else {
            break;
        };
        offset = next;
    }
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), 8);
    for path in paths {
        let details = call(&c, "confluence_catalog", json!({"path":path})).await;
        assert_eq!(details["source"], overview["source"]);
        assert_eq!(details["endpoint"]["method"], "GET");
        assert!(details["endpoint"]["query_parameters"].is_array());
        assert!(details["endpoint"]["safe_expansions"].is_array());
        assert!(details["endpoint"]["example"]["path"].is_string());
        assert!(
            !details["endpoint"]["query_parameters"]
                .as_array()
                .unwrap()
                .contains(&json!("fields"))
        );
        assert!(!details["endpoint"]["guidance"].as_str().unwrap().is_empty());
        if matches!(path.as_str(), "/rest/api/content" | "/rest/api/search") {
            assert!(
                details["endpoint"]["example"]["query"]
                    .get("expand")
                    .is_none()
            );
        }
        if path == "/rest/api/content/{id}" {
            assert_eq!(
                details["endpoint"]["example"]["query"]["expand"],
                "body.storage"
            );
            assert!(
                details["endpoint"]["guidance"]
                    .as_str()
                    .unwrap()
                    .contains("excerpt")
            );
        }
        assert!(
            details["guidance"]
                .as_str()
                .unwrap()
                .contains("body.storage")
        );
    }
    assert_eq!(
        call(&c, "confluence_catalog", json!({"category":"spaces"})).await["total"],
        2
    );
    assert_eq!(
        call(&c, "confluence_catalog", json!({"search":"ATTACHMENT"})).await["total"],
        1
    );
    for args in [
        json!({"limit":0}),
        json!({"limit":51}),
        json!({"offset":9}),
        json!({"search":"x".repeat(257)}),
        json!({"path":"/rest/api/content","search":"x"}),
        json!({"path":"/not-found"}),
    ] {
        assert!(call(&c, "confluence_catalog", args).await["error"].is_string());
    }
    assert!(
        call(&c, "confluence_get", json!({"path":"/rest/api/content"})).await["error"]
            .as_str()
            .unwrap()
            .contains("disabled")
    );
    c.close().await.unwrap();
}

// Requirement: (CONF-003) | specs/confluence/spec.md#requirement-conf-003-complete-response-output
// Complete redacted JSON fields are returned from requested remote pages without refetching.
// Scenario: (CONF-003-a) | specs/confluence/spec.md#scenario-complete-json-without-refetching
// Every returned row and the complete long stored body match the expected fixture payload.
// Scenario: (CONF-003-c) | specs/confluence/spec.md#scenario-direct-readable-structured-text
// REST payloads preserve nested readable fields without an encoded output string.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// REST payloads use readable structured fields while preserving types and multiline strings.
// Scenario: (CMD-014-a) | specs/cmd/spec.md#scenario-typed-values-and-multiline-fields
// Actual production REST data preserves the complete typed tree and physical multiline content.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// The production tool returns YAML fields without a JSON wrapper.
// Proves: complete redacted rows, stored body and typed/multiline JSON equal their fixture payloads as readable structured text, with no refetch or output wrapper.
// Flow: fetch retained rows, stored body and a typed/multiline JSON payload through the production MCP/HTTPS boundary, inspect the returned native YAML stdout, preserve its literal multiline assertions, compare complete decoded values and assert one request per call, close.
#[tokio::test]
async fn complete_response_output() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let full = call(
        &c,
        "confluence_get",
        json!({"path":"/rest/api/content","query":{"title":"retained"}}),
    )
    .await;
    let expected_rows: Vec<_> = (0..300)
        .map(|index| {
            json!({
                "index":index,
                "text":format!("row-λ-{index:03}-{}", "z".repeat(100)),
                "token":"[REDACTED]"
            })
        })
        .collect();
    assert_eq!(full["data"], json!({"rows":expected_rows}));
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    let decoded = call(
        &c,
        "confluence_get",
        json!({"path":"/rest/api/content","query":{"title":"storage"}}),
    )
    .await;
    assert_eq!(
        decoded["data"],
        json!({
            "body": {
                "storage": {
                    "value": format!("<p>{}New Features🙂{}</p>", "λ\\\"".repeat(3000), "🙂é\\\"".repeat(1000)),
                    "representation":"storage"
                }
            }
        })
    );
    assert_eq!(
        f.requests.lock().unwrap().len(),
        2,
        "one remote request per tool call"
    );
    let response = tokio::time::timeout(
        Duration::from_secs(120),
        c.peer().call_tool(
            CallToolRequestParams::new("confluence_command").with_arguments(
                structured_response::arguments(
                    "confluence_get",
                    json!({"path":"/rest/api/content","query":{"title":"typed"}}),
                )
                .as_object()
                .unwrap()
                .clone(),
            ),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let text = response.content[0].as_text().unwrap().text.as_str();
    assert!(text.len() <= cmd_mcp::OUTPUT_LIMIT);
    assert!(!text.contains("fixture-secret"));
    let (_, streams) = text
        .split_once("\n\nstdout:\n")
        .expect("MCP command response contains native CLI stdout");
    let stdout = streams
        .split_once("\n\nstderr:\n")
        .map_or(streams, |(stdout, _)| stdout);
    assert!(stdout.starts_with("data:\n"));
    assert!(stdout.contains("first\n\n"));
    assert!(!stdout.contains("first\\n"));
    let decoded = structured_response::decode(&response).unwrap();
    assert_eq!(
        decoded,
        json!({
            "data": {
                "rows": [{
                    "id":"00123",
                    "text":"first\n\nlast\n",
                    "json_string":"{\"a\":1}",
                    "boolean_string":"true",
                    "empty":"",
                    "null":null,
                    "enabled":true,
                    "count":2,
                    "empty_list":[],
                    "empty_map":{},
                    "special:key":"λ🙂"
                }],
                "final":"unterminated"
            }
        })
    );
    assert_eq!(
        f.requests.lock().unwrap().len(),
        3,
        "one remote request per tool call"
    );
    c.close().await.unwrap();
}

// Requirement: (CONF-004) | specs/confluence/spec.md#requirement-conf-004-startup-and-transports
// Unsafe startup options fail before serving and never print the environment token.
// Scenario: (CONF-004-a) | specs/confluence/spec.md#scenario-startup-validation
// Public binds, unsafe origins, invalid/missing tokens, deadlines and write options are refused.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// The Confluence HTTP listener is always loopback-only.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// Public IPv4 and IPv6 binds fail at startup.
// Proves: Invalid startup options are rejected, and checked site/token rejections omit the literal fixture secret from stderr.
// Flow: run the production binary with invalid flags, sites and token values, assert nonzero exits, and verify fixture-secret is absent from stderr for the site/token cases.
#[tokio::test]
async fn startup_validation() {
    for args in [
        vec!["--bind", "0.0.0.0:8080"],
        vec!["--bind", "[::]:8080"],
        vec!["--write"],
        vec!["--timeout-seconds", "0"],
        vec!["--timeout-seconds", "1801"],
        vec!["--confluence-ca-cert", "missing.pem"],
    ] {
        let result = command().args(args).output().await.unwrap();
        assert!(!result.status.success());
    }
    for site in [
        "http://localhost",
        "https://user:password@localhost",
        "https://localhost/context",
        "https://localhost/?x=y",
        "https://localhost/#x",
        "not-a-url",
    ] {
        let result = command()
            .args(["--confluence-site", site])
            .env("CONFLUENCE_API_TOKEN", "fixture-secret")
            .output()
            .await
            .unwrap();
        assert!(!result.status.success());
        assert!(!String::from_utf8_lossy(&result.stderr).contains("fixture-secret"));
    }
    for token in [
        None,
        Some(""),
        Some("fixture-secret\n"),
        Some("not a token"),
    ] {
        let mut cmd = command();
        cmd.args(["--confluence-site", "https://localhost"]);
        if let Some(token) = token {
            cmd.env("CONFLUENCE_API_TOKEN", token);
        }
        let result = cmd.output().await.unwrap();
        assert!(!result.status.success());
        assert!(!String::from_utf8_lossy(&result.stderr).contains("fixture-secret"));
    }
}

// Requirement: (CONF-004) | specs/confluence/spec.md#requirement-conf-004-startup-and-transports
// Loopback Streamable HTTP serves only the two product tools.
// Scenario: (CONF-004-b) | specs/confluence/spec.md#scenario-http-tools-and-private-sessions
// Two HTTP clients receive complete results without retained handles.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// The shared HTTP transport provides independent client sessions.
// Scenario: (TRANS-002-a) | specs/transport/spec.md#scenario-clients-connect-to-mcp-and-get-private-sessions
// Two clients connect at the production /mcp endpoint.
// Requirement: (CMD-011) | specs/cmd/spec.md#requirement-cmd-011-streamable-http-serving
// Shared HTTP serving creates private client instances.
// Scenario: (CMD-011-a) | specs/cmd/spec.md#scenario-client-connects-and-gets-a-private-session
// Two MCP clients independently drive the loopback production server.
// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: HTTP exposes only product tools and returns complete results in independent sessions.
// Flow: launch TLS fixture and loopback HTTP binary, connect two clients, GET complete data, reject removed tools, inspect catalog, assert one HTTPS request, close and stop child.
#[tokio::test]
async fn http_private_sessions() {
    let f = Fixture::start().await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut child = f
        .command(true)
        .args(["--bind", &addr.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let url = format!("http://{addr}/mcp");
    let mut connected = None;
    for _ in 0..1200 {
        match ().serve(StreamableHttpClientTransport::from_uri(url.clone())).await {
            Ok(client) => {
                connected = Some(client);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
    let mut a = connected.expect("HTTP server started");
    let mut b = ().serve(StreamableHttpClientTransport::from_uri(url)).await.unwrap();
    assert_eq!(
        a.peer()
            .list_tools(Default::default())
            .await
            .unwrap()
            .tools
            .len(),
        1
    );
    assert_eq!(
        b.peer()
            .list_tools(Default::default())
            .await
            .unwrap()
            .tools
            .len(),
        1
    );
    let result = call(&a, "confluence_get", json!({"path":"/rest/api/content"})).await;
    assert!(result.to_string().contains("Stored page"));
    for tool in ["read_output", "search_output"] {
        assert!(
            b.peer()
                .call_tool(CallToolRequestParams::new(tool).with_arguments(serde_json::Map::new()))
                .await
                .is_err()
        );
    }
    assert!(
        call(&b, "confluence_catalog", json!({"category":"spaces"})).await["endpoints"].is_array()
    );
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    a.close().await.unwrap();
    b.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();

    let mut child = f
        .command(true)
        .args(["--bind", &addr.to_string(), "--tool-mode", "codemode"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let url = format!("http://{addr}/mcp");
    let mut client = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match ().serve(StreamableHttpClientTransport::from_uri(url.clone())).await {
                Ok(client) => break client,
                Err(_) => {
                    assert!(child.try_wait().unwrap().is_none());
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            }
        }
    })
    .await
    .expect("Code Mode HTTP server started");
    let mut names: Vec<_> = client
        .peer()
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(names, ["confluence_catalog", "confluence_get"]);
    assert!(
        client
            .peer()
            .call_tool(
                CallToolRequestParams::new("confluence_command")
                    .with_arguments(serde_json::Map::new())
            )
            .await
            .is_err()
    );
    assert!(
        code_call(&client, "confluence_catalog", json!({})).await["endpoint_count"].is_number()
    );
    assert!(
        code_call(
            &client,
            "confluence_get",
            json!({"path":"/rest/api/content"})
        )
        .await["data"]
            .is_object()
    );
    assert!(
        code_call(&client, "confluence_get", json!({"path":"/rest/api/user"})).await["error"]
            .is_string()
    );
    client.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

// Requirement: (CONF-005) | specs/confluence/spec.md#requirement-conf-005-cli-frontends
// Native reads and the MCP adapter use the same domain CLI.
// Scenario: (CONF-005-b) | specs/confluence/spec.md#scenario-preserve-startup-ca-snapshots
// Mutating the original CA file does not retarget a running server's TLS trust.
// Requirement: (CMD-015) | specs/cmd/spec.md#requirement-cmd-015-cli-first-mcp-adapters
// Startup trust material is retained across real CLI subprocesses.
// Scenario: (CMD-015-c) | specs/cmd/spec.md#scenario-pinned-startup-configuration
// A configured adapter retains its startup CA even when the original path changes.
// Proves: published catalog arguments execute through the real CLI-backed adapter with snapshotted TLS trust, and the direct native GET preserves the exact Bearer header, redaction and complete structured result.
// Flow: create the synthetic HTTPS fixture, initialize MCP and obtain catalog CLI args, overwrite the original CA and read through MCP, restore the CA and run native CLI with the same args, compare the complete native result and recorded Authorization header, then close and clean.
#[tokio::test]
async fn native_read_and_pinned_ca_snapshot() {
    let f = Fixture::start().await;
    let mut client = f.client().await;
    let catalog = call(&client, "confluence_catalog", json!({})).await;
    let args = catalog["cli"]["get_args"].clone();
    let ca = f.root.path().join("ca.pem");
    let original = std::fs::read(&ca).unwrap();
    std::fs::write(&ca, "not a certificate").unwrap();
    let result = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("confluence_command")
                .with_arguments(json!({"args":args}).as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    assert_eq!(
        structured_response::decode(&result).unwrap()["data"]["results"][0]["id"],
        "123"
    );
    std::fs::write(&ca, original).unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_confluence-cli"));
    command
        .args([
            "--confluence-site",
            &f.site,
            "--confluence-ca-cert",
            ca.to_str().unwrap(),
        ])
        .args(
            args.as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap()),
        )
        .env("CONFLUENCE_API_TOKEN", "fixture-secret")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(15), command.output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains("fixture-secret"));
    let value: Value = serde_yaml_ng::from_str(&text).unwrap();
    assert_eq!(
        value,
        json!({
            "data": {
                "results": [
                    {"id":"123","title":"Example","body":{"storage":{"value":"<p>Stored page</p>","representation":"storage"}}},
                    {"id":"124","title":"Example"}
                ],
                "start":0,
                "limit":2,
                "size":2,
                "token":"[REDACTED]"
            }
        })
    );
    let requests = f.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    let native_request = &requests[1];
    assert!(
        native_request.starts_with("GET /rest/api/"),
        "native CLI did not issue a REST GET"
    );
    let authorization: Vec<_> = native_request
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .map(|(_, value)| value.trim())
        .collect();
    assert_eq!(authorization, ["Bearer fixture-secret"]);
    client.close().await.unwrap();
}
