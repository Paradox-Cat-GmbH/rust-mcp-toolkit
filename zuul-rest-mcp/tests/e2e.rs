//! Production binary/MCP/local HTTPS boundary. No live sites or real credentials.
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

async fn assert_direct_tool_modes() {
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
            ["zuul_command"]
        );
        let catalog = call(&client, "zuul_catalog", json!({})).await;
        assert_eq!(catalog["cli"]["tool"], "zuul_command");
        client.close().await.unwrap();
    }
}

fn assert_zuul_builds_schema(tools: &[rmcp::model::Tool]) {
    let builds_tool = tools
        .iter()
        .find(|t| t.name == "zuul_tenant_builds")
        .unwrap();
    let props = &serde_json::to_value(&builds_tool.input_schema).unwrap()["properties"];
    assert_eq!(props["limit"]["type"], json!("integer"));
    assert_eq!(props["limit"]["minimum"], json!(1));
    assert_eq!(props["limit"]["maximum"], json!(200));
    assert_eq!(props["skip"]["type"], json!("integer"));
    for flag in ["complete", "final", "held", "voting"] {
        assert_eq!(props[flag]["type"], json!("boolean"), "{flag}");
    }
    assert!(props["tenant"]["description"].is_string());
}

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: Zuul modes expose typed JSON operations without bypassing read policy.
// Flow: launch each mode, inspect tools, query a fixture endpoint and reject unapproved requests.
#[tokio::test]
async fn tool_modes() {
    assert_direct_tool_modes().await;
    let f = Fixture::start().await;
    let mut cmd = f.command(true, true, 1);
    cmd.args(["--tool-mode", "codemode"]);
    let mut client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    let tools = client.peer().list_tools(Default::default()).await.unwrap();
    let mut names = tools
        .tools
        .iter()
        .map(|t| t.name.as_ref())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names.len(), 10);
    assert!(names.contains(&"zuul_tenant_builds"));
    for name in ["zuul_command", "zuul_catalog", "zuul_get"] {
        assert!(
            client
                .peer()
                .call_tool(CallToolRequestParams::new(name))
                .await
                .is_err()
        );
    }
    assert_zuul_builds_schema(&tools.tools);

    let data = code_call(
        &client,
        "zuul_tenant_builds",
        json!({"tenant":"example", "job_name":"-a=b","limit": 2,"skip": 0,"complete": true,"voting": false}),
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
        url.query_pairs().find(|(k, _)| k == "job_name").unwrap().1,
        "-a=b"
    );
    assert_eq!(
        url.query_pairs().find(|(k, _)| k == "limit").unwrap().1,
        "2"
    );
    assert_eq!(
        url.query_pairs().find(|(k, _)| k == "complete").unwrap().1,
        "true"
    );
    assert_eq!(
        url.query_pairs().find(|(k, _)| k == "voting").unwrap().1,
        "false"
    );
    let data = code_call(
        &client,
        "zuul_tenant_project_by_project",
        json!({"tenant":"example", "project":"org/repo"}),
    )
    .await;
    assert!(data["data"].is_object());
    assert!(f.requests.lock().unwrap()[1].contains("/api/tenant/example/project/org/repo"));
    let failure = code_call(
        &client,
        "zuul_tenant_project_by_project",
        json!({"tenant":"example", "project":"org/promote"}),
    )
    .await;
    assert!(failure["error"].is_string());
    for args in [json!({"unknown":"x"}), json!({"x=y":"z"})] {
        assert!(
            client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("zuul_tenants")
                        .with_arguments(args.as_object().unwrap().clone())
                )
                .await
                .is_err()
        );
    }
    assert_eq!(f.requests.lock().unwrap().len(), 2);
    client.close().await.unwrap();
}

fn command() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_zuul-rest-mcp"));
    cmd.env_remove("ZUUL_API_TOKEN")
        .env_remove("GERRIT_USERNAME")
        .env_remove("GERRIT_HTTP_PASSWORD")
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_zuul-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .kill_on_drop(true);
    cmd
}

async fn call(c: &Client, tool: &str, args: Value) -> Value {
    let response = tokio::time::timeout(
        Duration::from_secs(120),
        c.peer().call_tool(
            CallToolRequestParams::new("zuul_command").with_arguments(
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
            assert!(!text.starts_with('{'), "Readable YAML, not embedded JSON");
        }
    }
    structured_response::decode(&response).unwrap()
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
                        let mode = query.get("job_name").map(|v| v.as_ref()).unwrap_or("");
                        let mut status = "200 OK";
                        let mut kind = "application/json";
                        let mut extra = String::new();
                        let body = match mode {
                            "redirect" => { status = "302 Found"; extra = format!("Location: {redirect}\r\n"); Vec::new() },
                            "failure" => { status = "403 Forbidden"; br#"{"message":"fixture-secret private-data"}"#.to_vec() },
                            "html" => { kind = "text/html"; b"<html>login</html>".to_vec() },
                            "binary" => { kind = "application/octet-stream"; vec![0,255] },
                            "malformed" => b"{fixture-secret".to_vec(),
                            "escaped" => br#"{"fixture\u002dsecret":["fixture\u002dsecret"]}"#.to_vec(),
                            "key-collision" => br#"{"redactionProbe":{"prefix-fixture-secret-suffix":"collision-private-value","prefix-[REDACTED]-suffix":"existing-redacted-value"},"safe":"success-only-data"}"#.to_vec(),
                            "large" => serde_json::to_vec(&json!({"text": "λ🙂\n".repeat(100_000), "rows": (0..300).collect::<Vec<_>>()})).unwrap(),
                            "slow" | "truncated" => {
                                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{").await;
                                if mode == "slow" { tokio::time::sleep(Duration::from_secs(3)).await; }
                                let _ = stream.shutdown().await;
                                return;
                            },
                            _ => serde_json::to_vec(&json!({"rows":[{"uuid":"abc"},{"uuid":"def"}],"token":"fixture-secret","log_url":redirect})).unwrap(),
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
    fn command(&self, token: bool, ca: bool, timeout: u64) -> tokio::process::Command {
        let mut cmd = command();
        cmd.args([
            "--zuul-site",
            &self.site,
            "--timeout-seconds",
            &timeout.to_string(),
        ])
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("ALL_PROXY", "http://127.0.0.1:1");
        if token {
            cmd.env("ZUUL_API_TOKEN", "fixture-secret");
        }
        if ca {
            cmd.arg("--zuul-ca-cert")
                .arg(self.root.path().join("ca.pem"));
        }
        cmd
    }
    async fn client(&self) -> Client {
        ().serve(TokioChildProcess::new(self.command(true, true, 1)).unwrap())
            .await
            .unwrap()
    }
}

// Requirement: (ZUUL-001) | specs/zuul/spec.md#requirement-zuul-001-safe-read-access
// Safe reads are fixed-origin HTTPS GETs with optional startup Bearer authentication.
// Scenario: (ZUUL-001-a) | specs/zuul/spec.md#scenario-allowed-reads-and-authentication
// Every catalog example emits one authenticated GET and query values are encoded once.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// Zuul supports the shared default stdio transport.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// A production child serves tools without a bind flag.
// Proves: catalog examples, namespaced projects, query filters and auth stay within the fixed GET boundary without link fetching.
// Flow: start TLS fixture and real stdio binary, execute every catalog example, inspect HTTP targets/query/auth and complete redacted data, then verify anonymous reads and close clients.
#[tokio::test]
async fn allowed_reads_and_authentication() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let catalog = call(&c, "zuul_catalog", json!({"limit":50})).await;
    for endpoint in catalog["endpoints"].as_array().unwrap() {
        let detail = call(&c, "zuul_catalog", json!({"path":endpoint["path"]})).await;
        let args = detail["endpoint"]["example"].clone();
        let result = call(&c, "zuul_get", args).await;
        assert_eq!(result["data"]["rows"].as_array().unwrap().len(), 2);
        assert_eq!(result["data"]["token"], "[REDACTED]");
    }
    let project = "org/repo λ + & % # / ?";
    assert!(call(&c, "zuul_get", json!({"path":"/api/tenant/example/builds", "query":{"project":project,"limit":"2","skip":"1"}})).await["data"].is_object());
    let requests = f.requests.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        11,
        "one request per call, no links or auto-pagination"
    );
    for request in &requests {
        assert!(request.starts_with("GET /api/"));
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
        assert!(!request.contains("/capture"));
    }
    let url = reqwest::Url::parse(&format!(
        "https://localhost{}",
        requests.last().unwrap().split_whitespace().nth(1).unwrap()
    ))
    .unwrap();
    assert_eq!(
        url.query_pairs().find(|(k, _)| k == "project").unwrap().1,
        project
    );
    assert!(
        requests
            .iter()
            .any(|r| r.starts_with("GET /api/tenant/example/project/org/repo "))
    );
    c.close().await.unwrap();
    // Anonymous mode: fixture response does not echo a credential in this call.
    let mut anonymous =
        ().serve(TokioChildProcess::new(f.command(false, true, 2)).unwrap())
            .await
            .unwrap();
    let result = call(
        &anonymous,
        "zuul_get",
        json!({"path":"/api/tenant/example/builds","query":{"job_name":"large"}}),
    )
    .await;
    assert_eq!(result["data"]["rows"].as_array().unwrap().len(), 300);
    assert!(
        !f.requests
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .to_ascii_lowercase()
            .contains("authorization:")
    );
    anonymous.close().await.unwrap();
}

// Requirement: (ZUUL-001) | specs/zuul/spec.md#requirement-zuul-001-safe-read-access
// Unsafe routes, queries and caller overrides fail before backend HTTP.
// Scenario: (ZUUL-001-b) | specs/zuul/spec.md#scenario-rejection-before-network
// The registered command adapter rejects unsupported inputs without contacting Zuul.
// Proves: the real registered adapter rejects unsafe reads and every caller override before HTTPS; none of the rejections comes from an unregistered legacy MCP tool.
// Flow: launch the local TLS fixture and production stdio binary, submit path/query cases and override objects through zuul_command, assert CLI rejection and zero HTTP requests, close.
#[tokio::test]
async fn rejection_before_network() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    for path in [
        "https://example.invalid/api/tenants",
        "//example.invalid/api/tenants",
        "/api/../tenants",
        "/api/%74enants",
        "/api/tenants?x=y",
        "/api/tenants#x",
        "/api//tenants",
        "/api/tenants/",
        "/api/tenants\\x",
        "/api/tenant/example/promote",
        "/api/tenant/example/autohold",
        "/api/tenant/example/project/org/repo/dequeue",
        "/api/tenant/example/project/org/repo/DEQUEUE",
        "/api/tenant/example/project/org/repo/enqueue",
        "/api/tenant/example/project/org/repo/%64equeue",
        "/api/tenant/example/project/org%2Frepo%2Fdequeue",
        "/api/tenant/example/project/org/../repo",
        "/api/tenant/example/project/org/%252e%252e/repo",
        "/api/tenant/example/build/abc/artifacts",
        "/api/tenant/example/builds/abc",
        "/api/tenant/example/unknown",
        "/logs/file",
    ] {
        assert!(
            call(&c, "zuul_get", json!({"path":path})).await["error"].is_string(),
            "{path}"
        );
    }
    for query in [
        json!({"unknown":"x"}),
        json!({"limit":"0"}),
        json!({"limit":"201"}),
        json!({"limit":"+1"}),
        json!({"skip":"-1"}),
        json!({"idx_min":"4294967296"}),
        json!({"project":"x\n"}),
        json!({"project":"x".repeat(8193)}),
    ] {
        assert!(
            call(
                &c,
                "zuul_get",
                json!({"path":"/api/tenant/example/builds","query":query})
            )
            .await["error"]
                .is_string()
        );
    }
    assert!(
        call(
            &c,
            "zuul_get",
            json!({"path":"/api/tenants","query":{"limit":"1"}})
        )
        .await["error"]
            .is_string()
    );
    for extra in [
        json!({"method":"POST"}),
        json!({"method":"GET"}),
        json!({"headers":{"Authorization":"bad"}}),
        json!({"body":{}}),
        json!({"token":"bad"}),
        json!({"username":"user"}),
        json!({"url":"https://example.invalid"}),
        json!({"save_as":"file"}),
    ] {
        let mut args = json!({"path":"/api/tenants"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let result = call(&c, "zuul_get", args).await;
        let error = result["error"]
            .as_str()
            .unwrap_or_else(|| panic!("{result}"));
        assert!(error.contains("unexpected argument"), "{error}");
        assert!(
            !error.to_ascii_lowercase().contains("unknown tool"),
            "{error}"
        );
    }
    assert!(f.requests.lock().unwrap().is_empty());
    c.close().await.unwrap();
}

// Requirement: (ZUUL-001) | specs/zuul/spec.md#requirement-zuul-001-safe-read-access
// TLS, redirects and invalid responses fail without disclosing secrets.
// Scenario: (ZUUL-001-c) | specs/zuul/spec.md#scenario-transport-and-secret-protection
// Redirects, colliding redacted keys, error bodies, malformed/non-JSON/truncated/stalled bodies and bad TLS are handled safely.
// Requirement: (CMD-001) | specs/cmd/spec.md#requirement-cmd-001-bounded-timeout-parser
// Zuul accepts a valid startup timeout through the shared parser.
// Scenario: (CMD-001-a) | specs/cmd/spec.md#scenario-valid-timeout-values-are-accepted
// A stalled response is stopped by the configured one-second deadline.
// Proves: the HTTPS production path retains certificate/hostname verification, avoids redirects, redacts escaped tokens, withholds colliding-key responses without partial data and enforces the configured deadline.
// Flow: serve synthetic failure and key-collision modes over TLS, call real MCP with a one-second timeout, assert deadline and secret-free results, verify no redirect traffic and TLS trust/name failures, close clients.
#[tokio::test]
async fn transport_and_secret_protection() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    for (mode, expected) in [
        ("redirect", "HTTP 302"),
        ("failure", "HTTP 403"),
        ("html", "must return JSON"),
        ("binary", "must return JSON"),
        ("malformed", "malformed JSON"),
        ("key-collision", "credential redaction"),
        ("slow", "timed out"),
        ("truncated", "read failed"),
    ] {
        let result = call(
            &c,
            "zuul_get",
            json!({"path":"/api/tenant/example/builds","query":{"job_name":mode}}),
        )
        .await;
        let message = result["error"].as_str().unwrap();
        assert!(
            message.contains(expected) || mode == "slow" && message.contains("deadline"),
            "{mode}: {result}"
        );
        assert!(!message.contains("private-data") && !message.contains("Location"));
        assert!(result.get("data").is_none(), "{mode}: {result}");
        if mode == "key-collision" {
            assert!(!result.to_string().contains("prefix-"));
            assert!(!result.to_string().contains("collision-private-value"));
            assert!(!result.to_string().contains("existing-redacted-value"));
            assert!(!result.to_string().contains("success-only-data"));
        }
    }
    let result = call(
        &c,
        "zuul_get",
        json!({"path":"/api/tenant/example/builds","query":{"job_name":"escaped"}}),
    )
    .await;
    assert_eq!(result["data"]["[REDACTED]"][0], "[REDACTED]");
    assert_eq!(f.requests.lock().unwrap().len(), 9);
    for cmd in [f.command(true, false, 1), {
        let mut wrong = command();
        wrong
            .args([
                "--zuul-site",
                &f.site.replace("localhost", "127.0.0.1"),
                "--zuul-ca-cert",
            ])
            .arg(f.root.path().join("ca.pem"))
            .args(["--timeout-seconds", "1"])
            .env("ZUUL_API_TOKEN", "fixture-secret");
        wrong
    }] {
        let mut bad = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
        assert!(
            call(&bad, "zuul_get", json!({"path":"/api/tenants"})).await["error"]
                .as_str()
                .unwrap()
                .contains("TLS")
        );
        bad.close().await.unwrap();
    }
    assert_eq!(f.requests.lock().unwrap().len(), 9);
    c.close().await.unwrap();
}

// Requirement: (ZUUL-002) | specs/zuul/spec.md#requirement-zuul-002-offline-catalog
// Offline discovery documents exactly the safe execution subset.
// Scenario: (ZUUL-002-a) | specs/zuul/spec.md#scenario-progressive-offline-discovery
// Overview, filtered pages and exact details work without site/token; invalid modes fail.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Catalog output uses the shared readable structured format.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// Production catalog fields decode directly from readable YAML.
// Proves: The single zuul_command MCP tool forwards native catalog and get commands; offline discovery is paginated and explicit about reference limitations.
// Flow: start the unconfigured production child, assert only zuul_command is listed, issue catalog overview/pages/details/filters and invalid catalog requests through the adapter, send a disabled get request, then close.
#[tokio::test]
async fn progressive_offline_discovery() {
    let mut c = ().serve(TokioChildProcess::new(command()).unwrap()).await.unwrap();
    let mut names: Vec<_> = c
        .peer()
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .into_iter()
        .map(|t| t.name.into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["zuul_command"]);
    let overview = call(&c, "zuul_catalog", json!({})).await;
    assert_eq!(overview["endpoint_count"], 10);
    assert!(
        overview["reference_kind"]
            .as_str()
            .unwrap()
            .contains("not live")
    );
    assert!(
        overview["security"]
            .as_str()
            .unwrap()
            .contains("administrative GETs")
    );
    let mut paths = Vec::new();
    let mut offset = 0;
    loop {
        let page = call(&c, "zuul_catalog", json!({"offset":offset,"limit":3})).await;
        for e in page["endpoints"].as_array().unwrap() {
            paths.push(e["path"].as_str().unwrap().to_owned());
        }
        let Some(next) = page["next_offset"].as_u64() else {
            break;
        };
        assert!(next > offset);
        offset = next;
    }
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), 10);
    for path in paths {
        let detail = call(&c, "zuul_catalog", json!({"path":path})).await;
        assert_eq!(detail["source"], overview["source"]);
        assert_eq!(detail["endpoint"]["method"], "GET");
        assert!(detail["endpoint"]["query_parameters"].is_array());
        assert!(detail["endpoint"]["example"]["path"].is_string());
    }
    assert_eq!(
        call(&c, "zuul_catalog", json!({"category":"builds"})).await["total"],
        2
    );
    assert_eq!(
        call(&c, "zuul_catalog", json!({"search":"STATUS"})).await["total"],
        1
    );
    for args in [
        json!({"limit":0}),
        json!({"limit":51}),
        json!({"offset":11}),
        json!({"search":"x".repeat(257)}),
        json!({"category":"unknown"}),
        json!({"path":"/api/tenants","limit":1}),
        json!({"path":"/unknown"}),
    ] {
        assert!(call(&c, "zuul_catalog", args).await["error"].is_string());
    }
    assert!(
        call(&c, "zuul_get", json!({"path":"/api/tenants"})).await["error"]
            .as_str()
            .unwrap()
            .contains("disabled")
    );
    c.close().await.unwrap();
}

// Requirement: (ZUUL-003) | specs/zuul/spec.md#requirement-zuul-003-complete-bounded-output
// Successful payloads are complete readable structured values without refetching.
// Scenario: (ZUUL-003-a) | specs/zuul/spec.md#scenario-complete-readable-payloads
// The complete long Unicode string, array extent, and one-request behavior are checked.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// REST output uses the shared readable structured format.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// Production GET returns complete structured fields rather than embedded JSON.
// Proves: the complete long Unicode value and array extent are preserved in the originating response with no output store or automatic paging.
// Flow: launch TLS fixture and real binary, request large JSON, compare the complete Unicode string, assert the 300-element array length and one remote request, close.
#[tokio::test]
async fn complete_readable_payloads() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let result = call(
        &c,
        "zuul_get",
        json!({"path":"/api/tenant/example/builds","query":{"job_name":"large"}}),
    )
    .await;
    assert_eq!(result["data"]["text"], "λ🙂\n".repeat(100_000));
    assert_eq!(result["data"]["rows"].as_array().unwrap().len(), 300);
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    c.close().await.unwrap();
}

// Requirement: (ZUUL-004) | specs/zuul/spec.md#requirement-zuul-004-startup-and-transports
// Invalid startup configuration cannot expose credentials or public HTTP.
// Scenario: (ZUUL-004-a) | specs/zuul/spec.md#scenario-startup-validation
// Unsafe origins, tokens, binds, deadlines and unsupported write/username flags are refused.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// Zuul always restricts the HTTP listener to loopback.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// Public IPv4 and IPv6 binds fail at startup.
// Proves: Invalid startup options and origins are rejected, with fixture-secret absent from stderr for the checked unsafe-origin and invalid-token cases.
// Flow: run the production binary with invalid flags, origins and token values, assert nonzero exits, and check stderr for fixture-secret only in the origin/token cases.
#[tokio::test]
async fn startup_validation() {
    for args in [
        vec!["--bind", "0.0.0.0:8080"],
        vec!["--bind", "[::]:8080"],
        vec!["--write"],
        vec!["--username", "user"],
        vec!["--timeout-seconds", "0"],
        vec!["--timeout-seconds", "1801"],
        vec!["--zuul-ca-cert", "missing.pem"],
    ] {
        let out = command().args(&args).output().await.unwrap();
        assert!(!out.status.success());
        if args[0] == "--bind" {
            assert!(String::from_utf8_lossy(&out.stderr).contains("loopback-only"));
        }
    }
    for site in [
        "http://localhost",
        "https://user:password@localhost",
        "https://localhost/context//nested",
        "https://localhost/context/../escape",
        "https://localhost/context/%2e%2e",
        "https://localhost/context/%2fescape",
        "https://localhost/context\\escape",
        "https://localhost/?x=y",
        "https://localhost/#x",
        "not-a-url",
    ] {
        let out = command()
            .args(["--zuul-site", site])
            .env("ZUUL_API_TOKEN", "fixture-secret")
            .output()
            .await
            .unwrap();
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("fixture-secret"));
    }
    for token in ["", "fixture-secret\n", "not a token"] {
        let out = command()
            .args(["--zuul-site", "https://localhost"])
            .env("ZUUL_API_TOKEN", token)
            .output()
            .await
            .unwrap();
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("fixture-secret"));
    }
}

// Requirement: (ZUUL-001) | specs/zuul/spec.md#requirement-zuul-001-safe-read-access
// Safe reads preserve a configured deployment prefix on the fixed HTTPS origin.
// Scenario: (ZUUL-001-d) | specs/zuul/spec.md#scenario-deployment-prefix-routing
// Both trailing-slash forms append catalog routes beneath the prefix without bypasses.
// Proves: configured context paths work for every catalog example without weakening GET authorization or authentication.
// Flow: start local TLS fixture and prefixed production binaries, execute all catalog examples, reject escape attempts, inspect exact GET targets/auth and close clients.
#[tokio::test]
async fn deployment_prefix_routing() {
    let f = Fixture::start().await;
    for prefix in ["/zuul", "/zuul/", "/services/zuul", "/services/zuul/"] {
        let mut cmd = command();
        cmd.args([
            "--zuul-site",
            &format!("{}{prefix}", f.site),
            "--zuul-ca-cert",
        ])
        .arg(f.root.path().join("ca.pem"))
        .env("ZUUL_API_TOKEN", "fixture-secret");
        let mut c = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
        let page = call(&c, "zuul_catalog", json!({"limit":50})).await;
        let start = f.requests.lock().unwrap().len();
        for endpoint in page["endpoints"].as_array().unwrap() {
            let detail = call(&c, "zuul_catalog", json!({"path":endpoint["path"]})).await;
            let args = detail["endpoint"]["example"].clone();
            let result = call(&c, "zuul_get", args.clone()).await;
            assert!(result["data"].is_object());
            let request = f.requests.lock().unwrap().last().unwrap().clone();
            let target = request.split_whitespace().nth(1).unwrap();
            let url = reqwest::Url::parse(&format!("https://localhost{target}")).unwrap();
            assert_eq!(
                url.path(),
                format!(
                    "{}{}",
                    prefix.trim_end_matches('/'),
                    args["path"].as_str().unwrap()
                )
            );
            assert!(request.starts_with("GET "));
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("authorization: bearer fixture-secret\r\n")
            );
        }
        for path in [
            "/api/../tenants",
            "/api/%2e%2e/tenants",
            "/zuul/api/tenants",
            "https://other.invalid/api/tenants",
            "/api/tenant/example/promote",
        ] {
            assert!(call(&c, "zuul_get", json!({"path":path})).await["error"].is_string());
        }
        assert_eq!(f.requests.lock().unwrap().len() - start, 10);
        c.close().await.unwrap();
    }
}

// Requirement: (ZUUL-004) | specs/zuul/spec.md#requirement-zuul-004-startup-and-transports
// Optional loopback HTTP serves the same two tools with private MCP sessions.
// Scenario: (ZUUL-004-b) | specs/zuul/spec.md#scenario-http-client-sessions
// Two clients independently connect to the production /mcp endpoint.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// Shared HTTP transport allocates separate sessions.
// Scenario: (TRANS-002-a) | specs/transport/spec.md#scenario-clients-connect-to-mcp-and-get-private-sessions
// Both clients receive the tools and can independently call them.
// Requirement: (CMD-011) | specs/cmd/spec.md#requirement-cmd-011-streamable-http-serving
// Shared HTTP serving creates private client sessions.
// Scenario: (CMD-011-a) | specs/cmd/spec.md#scenario-client-connects-and-gets-a-private-session
// Closing one production MCP client leaves the other usable.
// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: loopback HTTP uses production serving, complete results and independent live clients without retained output handles.
// Flow: launch fixture and HTTP binary, connect two MCP clients, inspect tools, call GET and offline catalog, close one and use the other, then stop child.
#[tokio::test]
async fn http_client_sessions() {
    let f = Fixture::start().await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut child = f
        .command(true, true, 2)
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
    let mut a = connected.expect("HTTP ready");
    let mut b = ().serve(StreamableHttpClientTransport::from_uri(url)).await.unwrap();
    for client in [&a, &b] {
        assert_eq!(
            client
                .peer()
                .list_tools(Default::default())
                .await
                .unwrap()
                .tools
                .len(),
            1
        );
    }
    assert!(call(&a, "zuul_get", json!({"path":"/api/tenants"})).await["data"].is_object());
    a.close().await.unwrap();
    assert_eq!(
        call(&b, "zuul_catalog", json!({})).await["endpoint_count"],
        10
    );
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    b.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    assert_http_codemode(&f, addr).await;
}

async fn assert_http_codemode(f: &Fixture, addr: std::net::SocketAddr) {
    let mut child = f
        .command(true, true, 1)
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
    assert_eq!(names.len(), 10);
    assert!(names.contains(&"zuul_tenants".to_string()));
    for name in [
        "zuul_command",
        "zuul_catalog",
        "zuul_get",
        "zuul_tenant_promote",
    ] {
        assert!(
            client
                .peer()
                .call_tool(CallToolRequestParams::new(name))
                .await
                .is_err()
        );
    }
    assert!(code_call(&client, "zuul_tenants", json!({})).await["data"].is_object());
    assert!(
        code_call(
            &client,
            "zuul_tenant_project_by_project",
            json!({"tenant":"example", "project":"org/promote"})
        )
        .await["error"]
            .is_string()
    );
    client.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}
