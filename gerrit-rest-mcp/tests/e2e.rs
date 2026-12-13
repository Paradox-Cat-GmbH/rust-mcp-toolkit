//! Only production MCP binaries and loopback HTTPS fixtures with synthetic credentials.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
#[path = "../../cmd-mcp/tests/support/companion_path.rs"]
mod companion_path;
#[path = "../../cmd-mcp/tests/support/cli_response.rs"]
mod structured_response;
use base64::{Engine, engine::general_purpose::STANDARD};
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

// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: Gerrit modes expose typed JSON operations without bypassing read policy.
// Flow: launch each mode, inspect tools, query a fixture endpoint and reject unapproved requests.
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
            ["gerrit_command"]
        );
        let catalog = call(&client, "gerrit_catalog", json!({})).await;
        assert_eq!(catalog["cli"]["tool"], "gerrit_command");
        client.close().await.unwrap();
    }
    let f = Fixture::start().await;
    let mut cmd = f.command(true, 1);
    cmd.args(["--tool-mode", "codemode"]);
    let mut client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    let tools = client.peer().list_tools(Default::default()).await.unwrap();
    let mut names = tools
        .tools
        .iter()
        .map(|t| t.name.as_ref())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names.len(), 9);
    assert!(names.contains(&"gerrit_changes"));
    for name in ["gerrit_command", "gerrit_catalog", "gerrit_get"] {
        assert!(
            client
                .peer()
                .call_tool(CallToolRequestParams::new(name))
                .await
                .is_err()
        );
    }
    let changes_tool = tools
        .tools
        .iter()
        .find(|t| t.name == "gerrit_changes")
        .unwrap();
    let changes_schema = serde_json::to_value(&changes_tool.input_schema).unwrap();
    assert_eq!(changes_schema["required"], json!(["q"]));
    assert_eq!(changes_schema["properties"]["n"]["type"], json!("integer"));
    assert_eq!(changes_schema["properties"]["n"]["minimum"], json!(1));
    assert_eq!(changes_schema["properties"]["n"]["maximum"], json!(200));
    assert_eq!(changes_schema["properties"]["n"]["default"], json!(25));
    assert!(changes_schema["properties"]["n"]["description"].is_string());
    assert_eq!(changes_schema["properties"]["S"]["type"], json!("integer"));
    assert_eq!(changes_schema["properties"]["S"]["minimum"], json!(0));
    assert_eq!(
        changes_schema["properties"]["S"]["maximum"],
        json!(u32::MAX)
    );
    assert_eq!(changes_schema["properties"]["S"]["default"], json!(0));
    assert!(changes_schema["properties"]["q"]["description"].is_string());

    let diff_tool = tools
        .tools
        .iter()
        .find(|t| t.name == "gerrit_changes_revisions_files_diff")
        .unwrap();
    let diff_schema = serde_json::to_value(&diff_tool.input_schema).unwrap();
    assert_eq!(
        diff_schema["properties"]["whitespace"]["enum"],
        json!([
            "IGNORE_NONE",
            "IGNORE_TRAILING",
            "IGNORE_LEADING_AND_TRAILING",
            "IGNORE_ALL"
        ])
    );
    assert_eq!(diff_schema["properties"]["base"]["type"], json!("integer"));
    assert_eq!(diff_schema["properties"]["base"]["minimum"], json!(1));
    assert_eq!(
        diff_schema["properties"]["parent"]["type"],
        json!("integer")
    );
    assert!(diff_schema["properties"]["change_id"]["description"].is_string());
    assert!(diff_schema["properties"]["revision_id"]["description"].is_string());
    assert!(diff_schema["properties"]["file_id"]["description"].is_string());

    let data = code_call(
        &client,
        "gerrit_projects_branches",
        json!({"project_name":"org/repo", "n": 2, "S": 0}),
    )
    .await;
    assert!(data["data"].is_object());
    assert!(f.requests.lock().unwrap()[0].contains("/a/projects/org%2Frepo/branches/"));
    let data = code_call(
        &client,
        "gerrit_changes",
        json!({"q":"-a=b","n": 2.0,"S": 0}),
    )
    .await;
    assert!(data["data"].is_object());
    let request = f.requests.lock().unwrap()[1].clone();
    let url = reqwest::Url::parse(&format!(
        "https://localhost{}",
        request.split_whitespace().nth(1).unwrap()
    ))
    .unwrap();
    assert_eq!(url.query_pairs().find(|(k, _)| k == "q").unwrap().1, "-a=b");
    // Omitted n/S default to n=25, S=0 on list endpoints.
    let data = code_call(&client, "gerrit_changes", json!({"q":"status:open"})).await;
    assert!(data["data"].is_object());
    let default_request = f.requests.lock().unwrap()[2].clone();
    let default_url = reqwest::Url::parse(&format!(
        "https://localhost{}",
        default_request.split_whitespace().nth(1).unwrap()
    ))
    .unwrap();
    assert_eq!(
        default_url.query_pairs().find(|(k, _)| k == "n").unwrap().1,
        "25"
    );
    assert_eq!(
        default_url.query_pairs().find(|(k, _)| k == "S").unwrap().1,
        "0"
    );
    let failure = code_call(
        &client,
        "gerrit_projects_branches",
        json!({"project_name":"../bad", "n": 2, "S": 0}),
    )
    .await;
    assert!(failure["error"].is_string());
    for args in [json!({"unknown":"x"}), json!({"x=y":"z"})] {
        assert!(
            client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("gerrit_config_server_version")
                        .with_arguments(args.as_object().unwrap().clone())
                )
                .await
                .is_err()
        );
    }
    // Missing required q and mismatched or non-exact numeric primitive types fail before HTTP.
    for args in [
        json!({}),
        json!({"q":"x","n": 1.5}),
        json!({"q":"x","n": 18446744073709551616.0}),
        json!({"q":"x","n": true}),
    ] {
        assert!(
            client
                .peer()
                .call_tool(
                    CallToolRequestParams::new("gerrit_changes")
                        .with_arguments(args.as_object().unwrap().clone())
                )
                .await
                .is_err(),
            "{args}"
        );
    }
    assert_eq!(f.requests.lock().unwrap().len(), 3);
    client.close().await.unwrap();
}
const USER: &str = "fixture-reader";
const PASSWORD: &str = "fixture-password+/=";

fn command() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_gerrit-rest-mcp"));
    // Never use inherited real credentials. Only fixture commands supply replacements.
    cmd.env_remove("GERRIT_USERNAME")
        .env_remove("GERRIT_HTTP_PASSWORD")
        .env_remove("ZUUL_API_TOKEN")
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_gerrit-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .kill_on_drop(true);
    cmd
}

fn assert_secret_free(text: &str) {
    for secret in [
        USER.to_owned(),
        PASSWORD.to_owned(),
        STANDARD.encode(format!("{USER}:{PASSWORD}")),
    ] {
        assert!(!text.contains(&secret), "Synthetic credential leaked");
    }
}

async fn call(c: &Client, tool: &str, args: Value) -> Value {
    let response = tokio::time::timeout(
        Duration::from_secs(120),
        c.peer().call_tool(
            CallToolRequestParams::new("gerrit_command").with_arguments(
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
            assert_secret_free(text);
            assert!(
                !text.starts_with('{'),
                "Readable YAML rather than embedded JSON"
            );
        }
    }
    structured_response::decode(&response).unwrap()
}

struct Fixture {
    root: TempDir,
    site: String,
    requests: Arc<Mutex<Vec<String>>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    user: String,
    password: String,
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
        Self::with_credentials(USER, PASSWORD).await
    }
    async fn with_credentials(user: &str, password: &str) -> Self {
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
            let user = user.to_owned();
            let password = password.to_owned();
            tasks.push(tokio::spawn(async move {
                loop {
                    let Ok((socket, _)) = listener.accept().await else { break; };
                    let tls = tls.clone();
                    let requests = requests.clone();
                    let redirect = redirect.clone();
                    let user = user.clone();
                    let password = password.clone();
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
                        let mode = query.get("q").map(|v| v.as_ref()).unwrap_or("");
                        let mut status = "200 OK";
                        let mut kind = "application/json; charset=UTF-8";
                        let mut extra = String::new();
                        let encoded = STANDARD.encode(format!("{user}:{password}"));
                        let mut body = match mode {
                            "redirect" => { status = "302 Found"; extra = format!("Location: {redirect}\r\n"); Vec::new() },
                            "failure" => { status = "403 Forbidden"; format!("{PASSWORD} private-data").into_bytes() },
                            "html" => { kind = "text/html"; b"<html>login</html>".to_vec() },
                            "binary" => { kind = "application/octet-stream"; vec![0,255] },
                            "malformed" => format!("{{{PASSWORD}").into_bytes(),
                            "bad-xssi" => b")]}'not-a-line\n{}".to_vec(),
                            "escaped" => format!(r#"{{"fixture\u002dreader":["fixture\u002dpassword+\/=", "{encoded}", "Basic {encoded}", "{USER}:{PASSWORD}"]}}"#).into_bytes(),
                            "collision" => serde_json::to_vec(&json!({USER:1,"[REDACTED]":2})).unwrap(),
                            "pagination" => serde_json::to_vec(&json!([{"_number":123,"_more_changes":true}])).unwrap(),
                            "large" => serde_json::to_vec(&json!({"text":"λ🙂\n".repeat(100_000),"rows":(0..300).collect::<Vec<_>>()})).unwrap(),
                            "slow" | "truncated" => {
                                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{").await;
                                if mode == "slow" { tokio::time::sleep(Duration::from_secs(3)).await; }
                                let _ = stream.shutdown().await;
                                return;
                            },
                            _ if url.path().ends_with("/config/server/version") => serde_json::to_vec("3.13.0-fixture").unwrap(),
                            _ => serde_json::to_vec(&json!({"rows":[1,2],"username":USER,"password":PASSWORD,"authorization":format!("Basic {encoded}"),"url":redirect})).unwrap(),
                        };
                        if !matches!(mode,"bad-xssi" | "plain") {
                            let mut prefixed = if mode == "crlf" { b")]}'\r\n".to_vec() } else { b")]}'\n".to_vec() };
                            prefixed.append(&mut body);
                            body = prefixed;
                        }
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
            user: user.to_owned(),
            password: password.to_owned(),
        }
    }
    fn command(&self, ca: bool, timeout: u64) -> tokio::process::Command {
        let mut cmd = command();
        cmd.args([
            "--gerrit-site",
            &self.site,
            "--timeout-seconds",
            &timeout.to_string(),
        ])
        .env("GERRIT_USERNAME", &self.user)
        .env("GERRIT_HTTP_PASSWORD", &self.password)
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("ALL_PROXY", "http://127.0.0.1:1");
        if ca {
            cmd.arg("--gerrit-ca-cert")
                .arg(self.root.path().join("ca.pem"));
        }
        cmd
    }
    async fn client(&self) -> Client {
        ().serve(TokioChildProcess::new(self.command(true, 1)).unwrap())
            .await
            .unwrap()
    }
}

fn search(mode: &str) -> Value {
    json!({"path":"/changes/","query":{"q":mode,"n":"2","S":"0"}})
}

fn assert_basic_auth(request: &str, user: &str, password: &str) {
    let headers: Vec<_> = request
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .collect();
    assert_eq!(headers.len(), 1, "exactly one Authorization header");
    let (scheme, token) = headers[0].1.trim().split_once(' ').unwrap();
    assert!(scheme.eq_ignore_ascii_case("Basic"));
    assert_eq!(
        token,
        STANDARD.encode(format!("{user}:{password}")),
        "the Base64 credential token is case-sensitive"
    );
}

// Requirement: (GERRIT-001) | specs/gerrit/spec.md#requirement-gerrit-001-safe-read-access
// Catalog routes issue authenticated fixed-origin GETs with individually encoded identifiers.
// Scenario: (GERRIT-001-a) | specs/gerrit/spec.md#scenario-allowed-reads-and-encoding
// Every catalog example, namespaced identifier and paginated search stays within the GET boundary.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// Gerrit supports the shared default stdio transport.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The production child serves tools without a bind flag.
// Proves: catalog examples, single-component path encoding, Basic authentication, pagination metadata and secret redaction work without extra requests.
// Flow: launch local TLS fixture and real stdio binary, call every catalog example and Unicode path/query reads, inspect wire requests and results, close client.
#[tokio::test]
async fn allowed_reads_and_encoding() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let catalog = call(&c, "gerrit_catalog", json!({"limit":50})).await;
    for endpoint in catalog["endpoints"].as_array().unwrap() {
        let detail = call(&c, "gerrit_catalog", json!({"path":endpoint["path"]})).await;
        let result = call(&c, "gerrit_get", detail["endpoint"]["example"].clone()).await;
        assert!(result.get("data").is_some(), "{result}");
        if endpoint["path"] == "/config/server/version" {
            assert_eq!(result["data"], "3.13.0-fixture");
        } else {
            assert_eq!(result["data"]["password"], "[REDACTED]");
        }
    }
    for file in [
        "src/λ file+name.rs",
        "src/λ file name.rs",
        "/COMMIT_MSG",
        "/MERGE_LIST",
    ] {
        assert!(call(&c,"gerrit_get",json!({"path":"/changes/{change_id}/revisions/{revision_id}/files/{file_id}/diff","path_parameters":{"change_id":"123","revision_id":"current","file_id":file},"query":{"whitespace":"IGNORE_NONE","parent":"1"}})).await["data"].is_object());
        let request = f.requests.lock().unwrap().last().unwrap().clone();
        let target = request.split_whitespace().nth(1).unwrap();
        let encoded_id = target.split('/').nth(7).unwrap();
        // Model Gerrit's form-style ID decoder, where raw '+' means a space.
        let decoded = reqwest::Url::parse(&format!("https://localhost/?id={encoded_id}")).unwrap();
        assert_eq!(decoded.query_pairs().next().unwrap().1, file);
    }
    let project = "org/repo+with space";
    assert!(call(&c,"gerrit_get",json!({"path":"/projects/{project_name}/branches/","path_parameters":{"project_name":project},"query":{"n":"2","S":"0"}})).await["data"].is_object());
    let request = f.requests.lock().unwrap().last().unwrap().clone();
    let encoded_id = request
        .split_whitespace()
        .nth(1)
        .unwrap()
        .split('/')
        .nth(3)
        .unwrap();
    let decoded = reqwest::Url::parse(&format!("https://localhost/?id={encoded_id}")).unwrap();
    assert_eq!(decoded.query_pairs().next().unwrap().1, project);
    let q = "project:org/repo message:\"λ + & % # / ?\"";
    assert!(call(&c, "gerrit_get", search(q)).await["data"].is_object());
    let page = call(&c, "gerrit_get", search("pagination")).await;
    assert_eq!(page["data"][0]["_more_changes"], true);
    let requests = f.requests.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        16,
        "Exactly one request per call; no paging or returned-link fetching"
    );
    for request in &requests {
        assert!(request.starts_with("GET /a/"));
        assert_basic_auth(request, USER, PASSWORD);
        assert!(
            request
                .to_ascii_lowercase()
                .contains("accept: application/json\r\n")
        );
        assert!(!request.contains("/capture"));
    }
    assert!(
        requests
            .iter()
            .any(|r| r.starts_with("GET /a/projects/org%2Frepo/branches/?"))
    );
    assert!(
        requests
            .iter()
            .any(|r| r.contains("/files/src%2F%CE%BB%20file%2Bname.rs/diff?"))
    );
    assert!(
        requests
            .iter()
            .any(|r| r.contains("/files/%2FCOMMIT_MSG/diff?"))
    );
    let target = requests[requests.len() - 2]
        .split_whitespace()
        .nth(1)
        .unwrap();
    let url = reqwest::Url::parse(&format!("https://localhost{target}")).unwrap();
    assert_eq!(url.query_pairs().find(|(k, _)| k == "q").unwrap().1, q);
    c.close().await.unwrap();
}

// Requirement: (GERRIT-001) | specs/gerrit/spec.md#requirement-gerrit-001-safe-read-access
// Unsafe routes, identifiers, queries and caller overrides fail before backend HTTP.
// Scenario: (GERRIT-001-b) | specs/gerrit/spec.md#scenario-rejection-before-network
// The registered command adapter rejects unsupported inputs without contacting Gerrit.
// Proves: the real registered adapter rejects unsafe reads and every caller override before HTTPS; none of the rejections comes from an unregistered legacy MCP tool.
// Flow: launch the local TLS fixture and production stdio binary, submit route/identifier/query cases and override objects through gerrit_command, assert CLI rejection and zero HTTP requests, close.
#[tokio::test]
async fn rejection_before_network() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    for path in [
        "https://other.invalid/changes/",
        "//other.invalid/changes/",
        "/a/changes/",
        "/changes/123/detail",
        "/changes/{change_id}/submit",
        "/changes/{change_id}/abandon",
        "/plugins/",
        "/accounts/self/password.http",
        "/config/server/version?x=y",
        "/config/server/../version",
        "/changes/%2e%2e/",
        "/changes/{change_id}/revisions/{revision_id}/patch",
        "/changes/{change_id}/drafts",
    ] {
        assert!(
            call(&c, "gerrit_get", json!({"path":path})).await["error"].is_string(),
            "{path}"
        );
    }
    for id in [
        "..",
        "org/../repo",
        "org//repo",
        "org/%2e%2e/repo",
        "org/%252f/repo",
        "org\\repo",
        "org/repo?x=y",
        "org/repo#x",
        "org/submit",
        "org/DELETE",
        "org/\nrepo",
        "",
    ] {
        assert!(call(&c,"gerrit_get",json!({"path":"/projects/{project_name}/branches/","path_parameters":{"project_name":id},"query":{"n":"2","S":"0"}})).await["error"].is_string());
    }
    for params in [
        json!({}),
        json!({"change_id":"../123"}),
        json!({"change_id":"123","extra":"x"}),
        json!({"change_id":"edit"}),
    ] {
        assert!(
            call(
                &c,
                "gerrit_get",
                json!({"path":"/changes/{change_id}/detail","path_parameters":params})
            )
            .await["error"]
                .is_string()
        );
    }
    for file in [
        "",
        "src/../main.rs",
        "src/%2e%2e/main.rs",
        "src/%252f/main.rs",
        "src\\main.rs",
        "src/main.rs?x=y",
        "src/main.rs#x",
        "src/submit",
        "src/DELETE",
        "src/\nmain.rs",
    ] {
        assert!(call(&c, "gerrit_get", json!({"path":"/changes/{change_id}/revisions/{revision_id}/files/{file_id}/diff", "path_parameters":{"change_id":"123","revision_id":"current","file_id":file}})).await["error"].is_string(), "{file:?}");
    }
    for revision in ["edit", "0", "0000", "../current", "ab", "current/submit"] {
        assert!(call(&c,"gerrit_get",json!({"path":"/changes/{change_id}/revisions/{revision_id}/files/","path_parameters":{"change_id":"123","revision_id":revision}})).await["error"].is_string());
    }
    for query in [
        json!({}),
        json!({"q":"x","n":"0","S":"0"}),
        json!({"q":"x","n":"201","S":"0"}),
        json!({"q":"x","n":"+1","S":"0"}),
        json!({"q":"x","n":"1","S":"-1"}),
        json!({"q":"x","n":"1","S":"4294967296"}),
        json!({"q":" ","n":"1","S":"0"}),
        json!({"q":"x\n","n":"1","S":"0"}),
        json!({"q":"x".repeat(8193),"n":"1","S":"0"}),
        json!({"q":"x","n":"1","S":"0","$m":"POST"}),
        json!({"q":"x","n":"1","S":"0","o":"ALL_REVISIONS"}),
    ] {
        assert!(
            call(&c, "gerrit_get", json!({"path":"/changes/","query":query})).await["error"]
                .is_string()
        );
    }
    for query in [
        json!({"base":"1","parent":"1"}),
        json!({"base":"0"}),
        json!({"parent":"-1"}),
        json!({"whitespace":"invented"}),
        json!({"context":"ALL"}),
    ] {
        assert!(call(&c,"gerrit_get",json!({"path":"/changes/{change_id}/revisions/{revision_id}/files/{file_id}/diff","path_parameters":{"change_id":"123","revision_id":"current","file_id":"src/main.rs"},"query":query})).await["error"].is_string());
    }
    for extra in [
        json!({"method":"GET"}),
        json!({"method":"POST"}),
        json!({"headers":{"Authorization":"bad"}}),
        json!({"body":{}}),
        json!({"username":"bad"}),
        json!({"password":"bad"}),
        json!({"url":"https://other.invalid"}),
        json!({"save_as":"file"}),
    ] {
        let mut args = json!({"path":"/config/server/version"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let result = call(&c, "gerrit_get", args).await;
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

// Requirement: (GERRIT-001) | specs/gerrit/spec.md#requirement-gerrit-001-safe-read-access
// TLS, response framing and credential protection are enforced through HTTPS.
// Scenario: (GERRIT-001-c) | specs/gerrit/spec.md#scenario-transport-framing-and-secrets
// Redirects, invalid bodies, bad TLS and escaped credential echoes are handled safely.
// Requirement: (CMD-001) | specs/cmd/spec.md#requirement-cmd-001-bounded-timeout-parser
// Gerrit accepts a valid startup timeout through the shared parser.
// Scenario: (CMD-001-a) | specs/cmd/spec.md#scenario-valid-timeout-values-are-accepted
// A stalled response is stopped by the configured one-second deadline.
// Proves: redirects/proxies are not followed, XSSI and plain JSON work, credentials are redacted, key collisions fail and the configured deadline is enforced.
// Flow: launch local TLS fixture and real binary with a one-second timeout, exercise framing/failure/stall modes, assert deadline and secret-free results/request counts, verify TLS trust/name failures, close clients.
#[tokio::test]
async fn transport_framing_and_secrets() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    for (mode, expected) in [
        ("redirect", "HTTP 302"),
        ("failure", "HTTP 403"),
        ("html", "must return JSON"),
        ("binary", "must return JSON"),
        ("malformed", "malformed JSON"),
        ("bad-xssi", "XSSI"),
        ("slow", "timed out"),
        ("truncated", "read failed"),
        ("collision", "collide object keys"),
    ] {
        let result = call(&c, "gerrit_get", search(mode)).await;
        let message = result["error"].as_str().unwrap();
        assert!(
            message.contains(expected) || mode == "slow" && message.contains("deadline"),
            "{mode}: {result}"
        );
        assert!(!message.contains("private-data") && !message.contains("Location"));
        assert!(result.get("data").is_none());
    }
    let escaped = call(&c, "gerrit_get", search("escaped")).await;
    assert_eq!(
        escaped["data"]["[REDACTED]"],
        json!(["[REDACTED]", "[REDACTED]", "[REDACTED]", "[REDACTED]"])
    );
    for mode in ["plain", "crlf"] {
        assert!(call(&c, "gerrit_get", search(mode)).await["data"].is_object());
    }
    assert_eq!(f.requests.lock().unwrap().len(), 12);
    let wrong_site = f.site.replace("localhost", "127.0.0.1");
    let mut wrong_name = command();
    wrong_name
        .args(["--gerrit-site", &wrong_site, "--gerrit-ca-cert"])
        .arg(f.root.path().join("ca.pem"))
        .args(["--timeout-seconds", "1"])
        .env("GERRIT_USERNAME", USER)
        .env("GERRIT_HTTP_PASSWORD", PASSWORD);
    for cmd in [f.command(false, 1), wrong_name] {
        let mut bad = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
        assert!(
            call(&bad, "gerrit_get", json!({"path":"/config/server/version"})).await["error"]
                .as_str()
                .unwrap()
                .contains("TLS")
        );
        bad.close().await.unwrap();
    }
    assert_eq!(
        f.requests.lock().unwrap().len(),
        12,
        "No redirect or unverified TLS traffic"
    );
    c.close().await.unwrap();
}

// Requirement: (GERRIT-002) | specs/gerrit/spec.md#requirement-gerrit-002-offline-catalog
// Offline discovery documents exactly the safe execution subset.
// Scenario: (GERRIT-002-a) | specs/gerrit/spec.md#scenario-progressive-offline-discovery
// Overview, filtered pages and exact details work without a site or credentials.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Gerrit catalog uses the shared readable structured presentation.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// Production catalog fields decode directly from readable YAML.
// Proves: The single gerrit_command MCP tool forwards native catalog and get commands; catalog discovery is bounded, offline and explicit about compatibility limitations.
// Flow: start the unconfigured production child, assert only gerrit_command is listed, issue catalog overview/pages/details/filters and invalid catalog requests through the adapter, send a disabled get request, then close.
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
    assert_eq!(names, ["gerrit_command"]);
    let overview = call(&c, "gerrit_catalog", json!({})).await;
    assert_eq!(overview["endpoint_count"], 9);
    assert!(
        overview["reference_kind"]
            .as_str()
            .unwrap()
            .contains("not live deployment")
    );
    assert!(
        overview["security"]
            .as_str()
            .unwrap()
            .contains("Basic auth")
    );
    let mut paths = Vec::new();
    let mut offset = 0;
    loop {
        let page = call(&c, "gerrit_catalog", json!({"offset":offset,"limit":2})).await;
        assert!(page["endpoints"].as_array().unwrap().len() <= 2);
        for entry in page["endpoints"].as_array().unwrap() {
            paths.push(entry["path"].as_str().unwrap().to_owned());
        }
        let Some(next) = page["next_offset"].as_u64() else {
            break;
        };
        assert!(next > offset);
        offset = next;
    }
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), 9);
    for path in paths {
        let detail = call(&c, "gerrit_catalog", json!({"path":path})).await;
        assert_eq!(detail["source"], overview["source"]);
        assert_eq!(detail["endpoint"]["method"], "GET");
        assert!(detail["endpoint"]["query_parameters"].is_array());
        assert!(detail["endpoint"]["example"]["path"].is_string());
        assert!(
            detail["endpoint"]["reference"]
                .as_str()
                .unwrap()
                .starts_with("https://gerrit-review.googlesource.com/")
        );
    }
    let files = call(&c, "gerrit_catalog", json!({"category":"files"})).await;
    assert_eq!(files["total"], 2);
    for category in ["FILES", "FiLeS"] {
        assert_eq!(
            call(&c, "gerrit_catalog", json!({"category":category})).await,
            files
        );
        let filtered = call(
            &c,
            "gerrit_catalog",
            json!({"category":category,"search":"DIFF","offset":0,"limit":1}),
        )
        .await;
        assert_eq!(filtered["total"], 1);
        assert_eq!(
            filtered["endpoints"][0]["path"],
            "/changes/{change_id}/revisions/{revision_id}/files/{file_id}/diff"
        );
    }
    assert_eq!(
        call(&c, "gerrit_catalog", json!({"search":"COMMENTS"})).await["total"],
        1
    );
    for args in [
        json!({"limit":0}),
        json!({"limit":51}),
        json!({"offset":10}),
        json!({"search":"x".repeat(257)}),
        json!({"category":"unknown"}),
        json!({"path":"/changes/","limit":1}),
        json!({"path":"/unknown"}),
    ] {
        assert!(call(&c, "gerrit_catalog", args).await["error"].is_string());
    }
    assert!(
        call(&c, "gerrit_get", json!({"path":"/config/server/version"})).await["error"]
            .as_str()
            .unwrap()
            .contains("disabled")
    );
    c.close().await.unwrap();
}

// Requirement: (GERRIT-003) | specs/gerrit/spec.md#requirement-gerrit-003-complete-bounded-output
// Successful payloads are complete readable structured values without refetching.
// Scenario: (GERRIT-003-a) | specs/gerrit/spec.md#scenario-complete-readable-payloads
// The complete long Unicode string, array extent, and one-request behavior are checked.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Gerrit uses the shared readable structured presentation.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// Production GET returns directly readable fields rather than embedded JSON.
// Proves: the complete long Unicode value and array extent are preserved in the original response with no output store or automatic paging.
// Flow: launch local TLS fixture and real binary, request large JSON, compare the complete Unicode string, assert the 300-element array length and exactly one request, close client.
#[tokio::test]
async fn complete_readable_payloads() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let result = call(&c, "gerrit_get", search("large")).await;
    assert_eq!(result["data"]["text"], "λ🙂\n".repeat(100_000));
    assert_eq!(result["data"]["rows"].as_array().unwrap().len(), 300);
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    c.close().await.unwrap();
}

// Requirement: (GERRIT-004) | specs/gerrit/spec.md#requirement-gerrit-004-startup-and-transports
// Invalid startup configuration cannot expose credentials or public HTTP.
// Scenario: (GERRIT-004-a) | specs/gerrit/spec.md#scenario-startup-validation
// Unsafe origins, missing/invalid credentials, binds, deadlines and unsupported flags are refused.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// Gerrit always restricts the HTTP listener to loopback.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// Public IPv4 and IPv6 binds fail at startup.
// Proves: Invalid startup inputs are rejected; checked origin and credential failures omit the supplied credentials from stderr, while offline catalog discovery works with empty credential variables.
// Flow: run the production binary with invalid flags, origins and credentials, assert nonzero exits and inspect stderr for the checked origin/credential cases; start an offline child with empty credential variables, request catalog, and close.
#[tokio::test]
async fn startup_validation() {
    for args in [
        vec!["--bind", "0.0.0.0:8080"],
        vec!["--bind", "[::]:8080"],
        vec!["--write"],
        vec!["--username", "bad"],
        vec!["--password", "bad"],
        vec!["--timeout-seconds", "0"],
        vec!["--timeout-seconds", "1801"],
        vec!["--gerrit-ca-cert", "missing.pem"],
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
        "https://localhost/context",
        "https://localhost/context/..",
        "https://localhost/.",
        "https://local\nhost/",
        "https://localhost/?x=y",
        "https://localhost/#x",
        "not-a-url",
    ] {
        let out = command()
            .args(["--gerrit-site", site])
            .env("GERRIT_USERNAME", USER)
            .env("GERRIT_HTTP_PASSWORD", PASSWORD)
            .output()
            .await
            .unwrap();
        assert!(!out.status.success());
        assert_secret_free(&String::from_utf8_lossy(&out.stderr));
    }
    for (user, password) in [
        (None, None),
        (Some(USER), None),
        (None, Some(PASSWORD)),
        (Some(""), Some(PASSWORD)),
        (Some(USER), Some("")),
        (Some("bad:user"), Some(PASSWORD)),
        (Some("bad\nuser"), Some(PASSWORD)),
        (Some(USER), Some("bad\npassword")),
        (Some(USER), Some("bad password")),
    ] {
        let mut cmd = command();
        cmd.args(["--gerrit-site", "https://localhost"]);
        if let Some(user) = user {
            cmd.env("GERRIT_USERNAME", user);
        }
        if let Some(password) = password {
            cmd.env("GERRIT_HTTP_PASSWORD", password);
        }
        let out = cmd.output().await.unwrap();
        assert!(!out.status.success());
        assert_secret_free(&String::from_utf8_lossy(&out.stderr));
    }
    let mut offline = command();
    offline
        .env("GERRIT_USERNAME", "")
        .env("GERRIT_HTTP_PASSWORD", "");
    let mut c = ().serve(TokioChildProcess::new(offline).unwrap()).await.unwrap();
    assert_eq!(
        call(&c, "gerrit_catalog", json!({})).await["endpoint_count"],
        9
    );
    c.close().await.unwrap();
}

// Requirement: (GERRIT-004) | specs/gerrit/spec.md#requirement-gerrit-004-startup-and-transports
// Configured credential byte limits are enforced without disclosure.
// Scenario: (GERRIT-004-a) | specs/gerrit/spec.md#scenario-startup-validation
// Values just above either maximum fail before serving or contacting the backend.
// Requirement: (GERRIT-001) | specs/gerrit/spec.md#requirement-gerrit-001-safe-read-access
// Allowed credentials reach the fixed backend through exact Basic authentication.
// Scenario: (GERRIT-001-a) | specs/gerrit/spec.md#scenario-allowed-reads-and-encoding
// Minimum and maximum allowed credentials preserve the case-sensitive encoded token.
// Proves: one-byte and maximum-length credentials authenticate real GETs, while each just-over-limit value fails secret-free before serving.
// Flow: start local TLS fixtures and production stdio clients for allowed boundaries, GET version and inspect exact Authorization bytes, then run invalid startups and assert nonzero exits/empty stdout/secret-free diagnostics, close clients and fixtures.
#[tokio::test]
async fn credential_byte_boundaries() {
    for (user, password) in [
        ("U".to_owned(), "Z".to_owned()),
        ("U".repeat(1024), "Z".repeat(8192)),
    ] {
        let f = Fixture::with_credentials(&user, &password).await;
        let mut c = f.client().await;
        let result = call(&c, "gerrit_get", json!({"path":"/config/server/version"})).await;
        assert_eq!(result["data"], "3.13.0-fixture");
        let requests = f.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1);
        assert_basic_auth(&requests[0], &user, &password);
        c.close().await.unwrap();
    }
    let f = Fixture::start().await;
    for (user, password) in [
        ("U".repeat(1025), PASSWORD.to_owned()),
        (USER.to_owned(), "Z".repeat(8193)),
    ] {
        let output = f
            .command(true, 2)
            .env("GERRIT_USERNAME", &user)
            .env("GERRIT_HTTP_PASSWORD", &password)
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!error.contains(&user));
        assert!(!error.contains(&password));
        assert_secret_free(&error);
    }
    assert!(f.requests.lock().unwrap().is_empty());
}

// Requirement: (GERRIT-004) | specs/gerrit/spec.md#requirement-gerrit-004-startup-and-transports
// Optional loopback HTTP serves the same tools with independent MCP sessions.
// Scenario: (GERRIT-004-b) | specs/gerrit/spec.md#scenario-http-client-sessions
// Two clients independently connect to the production /mcp endpoint.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// Shared HTTP transport allocates separate client sessions.
// Scenario: (TRANS-002-a) | specs/transport/spec.md#scenario-clients-connect-to-mcp-and-get-private-sessions
// Closing one production MCP client leaves the other usable.
// Requirement: (CMD-011) | specs/cmd/spec.md#requirement-cmd-011-streamable-http-serving
// Shared HTTP serving creates private client sessions.
// Scenario: (CMD-011-a) | specs/cmd/spec.md#scenario-client-connects-and-gets-a-private-session
// Closing one production MCP client leaves the other independently usable.
// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: loopback HTTP uses production serving, complete results and independent clients with shared startup backend credentials.
// Flow: launch local TLS fixture and HTTP binary, connect two MCP clients, inspect tools and call GET/catalog, close one and use the other, stop child.
#[tokio::test]
async fn http_client_sessions() {
    let f = Fixture::start().await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut child = f
        .command(true, 2)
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
    assert_eq!(
        call(&a, "gerrit_get", json!({"path":"/config/server/version"})).await["data"],
        "3.13.0-fixture"
    );
    a.close().await.unwrap();
    assert_eq!(
        call(&b, "gerrit_catalog", json!({})).await["endpoint_count"],
        9
    );
    assert_eq!(
        call(&b, "gerrit_get", json!({"path":"/config/server/version"})).await["data"],
        "3.13.0-fixture"
    );
    let requests = f.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_basic_auth(request, USER, PASSWORD);
    }
    b.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();

    let mut child = f
        .command(true, 1)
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
    assert_eq!(names.len(), 9);
    assert!(names.contains(&"gerrit_config_server_version".to_string()));
    for name in [
        "gerrit_command",
        "gerrit_catalog",
        "gerrit_get",
        "gerrit_changes_submit",
    ] {
        assert!(
            client
                .peer()
                .call_tool(CallToolRequestParams::new(name))
                .await
                .is_err()
        );
    }
    assert_eq!(
        code_call(&client, "gerrit_config_server_version", json!({})).await["data"],
        "3.13.0-fixture"
    );
    assert!(
        code_call(
            &client,
            "gerrit_projects_branches",
            json!({"project_name":"../bad", "n":"2", "S":"0"})
        )
        .await["error"]
            .is_string()
    );
    client.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}
