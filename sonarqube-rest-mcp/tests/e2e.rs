//! Production process tests using only synthetic credentials and loopback TLS.
#![expect(clippy::too_many_lines, reason = "black-box scenarios")]

#[path = "../../cmd-mcp/tests/support/companion_path.rs"]
mod companion_path;
#[path = "../../cmd-mcp/tests/support/cli_response.rs"]
#[allow(
    dead_code,
    reason = "only the response decoder is needed by these tests"
)]
mod response;

use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
    transport::{StreamableHttpClientTransport, TokioChildProcess},
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const TOKEN: &str = "synthetic-token-789";
type Client = RunningService<RoleClient, ()>;

struct Fixture {
    root: TempDir,
    site: String,
    requests: Arc<Mutex<Vec<String>>>,
    metadata: Arc<Mutex<Option<String>>>,
    release_slow: Arc<tokio::sync::Notify>,
    target_completed: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fixture {
    async fn start() -> Self {
        Self::with_metadata(None).await
    }

    async fn with_metadata(metadata: Option<Value>) -> Self {
        Self::with_options(metadata, false).await
    }

    async fn with_options(metadata: Option<Value>, replace_ca: bool) -> Self {
        Self::with_raw_options(metadata.map(|v| v.to_string()), replace_ca, false).await
    }

    async fn with_raw_options(metadata: Option<String>, replace_ca: bool, delay: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        std::fs::write(root.path().join("ca.pem"), cert.cert.pem()).unwrap();
        let ca_path = root.path().join("ca.pem");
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
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        );
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let metadata = Arc::new(Mutex::new(metadata));
        let served_metadata = metadata.clone();
        let release_slow = Arc::new(tokio::sync::Notify::new());
        let release = release_slow.clone();
        let target_completed = Arc::new(AtomicBool::new(false));
        let completed = target_completed.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    break;
                };
                let tls = tls.clone();
                let captured = captured.clone();
                let metadata = served_metadata.clone();
                let release = release.clone();
                let ca_path = ca_path.clone();
                let completed = completed.clone();
                tokio::spawn(async move {
                    let Ok(mut stream) = tls.accept(socket).await else {
                        return;
                    };
                    let mut bytes = Vec::new();
                    let mut buffer = [0; 4096];
                    while !bytes.windows(4).any(|s| s == b"\r\n\r\n") {
                        let Ok(n) = stream.read(&mut buffer).await else {
                            return;
                        };
                        if n == 0 || bytes.len() > 65536 {
                            return;
                        }
                        bytes.extend_from_slice(&buffer[..n]);
                    }
                    let request = String::from_utf8(bytes).unwrap();
                    let target = request.split_whitespace().nth(1).unwrap().to_owned();
                    captured.lock().unwrap().push(request);
                    let url = reqwest::Url::parse(&format!("https://localhost{target}")).unwrap();
                    if delay {
                        tokio::time::sleep(Duration::from_millis(1150)).await;
                        if url.path() != "/api/webservices/list" {
                            completed.store(true, Ordering::SeqCst);
                        }
                    }
                    let mode = url
                        .query_pairs()
                        .find(|(k, _)| k == "q")
                        .map(|(_, v)| v.into_owned())
                        .unwrap_or_default();
                    let fail_issue = url.path() == "/api/issues/search"
                        && url
                            .query_pairs()
                            .any(|(k, v)| k == "components" && v == "retry-test");
                    let (status, extra, body) = if fail_issue {
                        ("403 Forbidden", "", "private-error-body".to_owned())
                    } else if url.path() == "/api/components/show" {
                        let key = url.query_pairs().find(|(k, _)| k == "component").unwrap().1;
                        let qualifier = if key == "portfolio" { "VW" } else { "TRK" };
                        let returned_key = if key == "mismatch" { "other" } else { &key };
                        let body = match key.as_ref() {
                            "array-record" => json!({"component":[key,"TRK"]}),
                            "array-envelope" => json!([{"key":key,"qualifier":"TRK"}]),
                            _ => json!({"component":{"key":returned_key,"qualifier":qualifier}}),
                        };
                        ("200 OK", "", body.to_string())
                    } else if url.path() == "/api/webservices/list" {
                        if replace_ca {
                            std::fs::write(&ca_path, b"invalid replacement certificate").unwrap();
                        }
                        let document = metadata.lock().unwrap().clone().unwrap_or_else(|| {
                            json!({"webServices":[
                                {"path":"api/projects","actions":[{"key":"search","description":"fixture description","post":false,"params":[{"key":"q"},{"key":"p"},{"key":"ps"},{"key":"filter-1.0"},{"key":"filter-2.0"},{"key":"category-1.0"},{"key":"force"},{"key":"secret","internal":true}]},{"key":"delete","post":false},{"key":"search.dotted","post":false}]},
                                {"path":"api/projects.dotted","actions":[{"key":"search","post":false}]},
                                {"path":"api/metrics","actions":[{"key":"search","post":false,"params":[{"key":"metricQuery"},{"key":"requiredValue","required":true}]}]},
                                {"path":"api/qualityprofiles","actions":[{"key":"export","post":false,"params":[{"key":"language","required":true}]}]},
                                {"path":"api/nested/controller","actions":[{"key":"search","post":false,"params":[{"key":"q"}]}]},
                                {"path":"api/private","internal":true,"actions":[{"key":"search","post":false}]},
                                {"path":"api/components","actions":[{"key":"show","post":false,"params":[{"key":"component","required":true}]}]},
                                {"path":"api/measures","actions":[{"key":"component","post":false,"params":[{"key":"component","required":true},{"key":"metricKeys","required":true},{"key":"branch"},{"key":"pullRequest"}]},{"key":"component_tree","post":false,"params":[{"key":"component","required":true},{"key":"metricKeys","required":true},{"key":"qualifiers"},{"key":"strategy"},{"key":"p"},{"key":"ps"}]}]},
                                {"path":"api/qualitygates","actions":[{"key":"project_status","post":false,"params":[{"key":"projectKey","required":true},{"key":"branch"},{"key":"pullRequest"}]}]},
                                {"path":"api/project_analyses","actions":[{"key":"search","post":false,"params":[{"key":"project","required":true},{"key":"p"},{"key":"ps"}]}]},
                                {"path":"api/project_branches","actions":[{"key":"list","post":false,"params":[{"key":"project","required":true}]}]},
                                {"path":"api/issues","actions":[{"key":"search","post":false,"params":[{"key":"components"},{"key":"componentKeys"},{"key":"projects","internal":true},{"key":"issueStatuses","description":"Comma-separated list of issue statuses","possibleValues":["OPEN","CONFIRMED","FIXED"]},{"key":"statuses"},{"key":"asc","description":"Ascending sort","possibleValues":["true","false","yes","no"],"defaultValue":"true"},{"key":"resolved","description":"To match resolved or unresolved issues","defaultValue":"false"},{"key":"s","description":format!("Sort field {TOKEN}"),"possibleValues":["CREATION_DATE","UPDATE_DATE"]},{"key":"p","description":"1-based page number","defaultValue":"1"},{"key":"ps","description":"Page size","maximumValue":500,"defaultValue":"100"},{"key":"ratio","description":"Score threshold","type":"number","maximumValue":5.5,"defaultValue":"2.5"},{"key":"level","description":"Numeric level","type":"integer","possibleValues":["1","2"],"defaultValue":"1"},{"key":"onlyTrue","description":"Restricted boolean","type":"boolean","possibleValues":["true"]}]},{"key":"do_transition","post":false}]},
                                {"path":"api/probe","actions":[{"key":"post_action","post":true},{"key":"hidden","post":false,"internal":true},{"key":"missing"},{"key":"malformed","post":"false"}]}
                            ]}).to_string()
                        });
                        ("200 OK", "", document)
                    } else if url.path() == "/api/qualityprofiles/export" {
                        let body = "<profile>inert λ</profile>";
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(body.as_bytes()).await;
                        return;
                    } else {
                        match mode.as_str() {
                            "redirect" => ("302 Found", "Location: /capture\r\n", String::new()),
                            "failure" => {
                                ("403 Forbidden", "", format!("private-error-body {TOKEN}"))
                            }
                            "echo" => (
                                "200 OK",
                                "",
                                r#"{"synthetic\u002dtoken-789":"synthetic\u002dtoken-789"}"#
                                    .to_owned(),
                            ),
                            "collision" => {
                                ("200 OK", "", format!(r#"{{"{TOKEN}":1,"[REDACTED]":2}}"#))
                            }
                            "escape-heavy" => (
                                "200 OK",
                                "",
                                format!(
                                    r#"{{"s":"\u0001{}sonar-tail-🙂"}}"#,
                                    r#"\""#.repeat(4_194_000)
                                ),
                            ),
                            "oversized" => {
                                let _ = stream
                                    .write_all(
                                        b"HTTP/1.1 200 OK\r\nContent-Length: 1000000000\r\n\r\n",
                                    )
                                    .await;
                                return;
                            }
                            "slow" => {
                                let _ = stream
                                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{")
                                    .await;
                                release.notified().await;
                                return;
                            }
                            _ => (
                                "200 OK",
                                "",
                                json!({"rows":[1,2],"message":"fixture-success"}).to_string(),
                            ),
                        }
                    };
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(body.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self {
            root,
            site,
            requests,
            metadata,
            release_slow,
            target_completed,
            task,
        }
    }

    fn command(&self, daemon: bool, trusted: bool) -> tokio::process::Command {
        self.command_with_timeout(daemon, trusted, "1")
    }

    fn command_with_timeout(
        &self,
        daemon: bool,
        trusted: bool,
        timeout: &str,
    ) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(if daemon {
            env!("CARGO_BIN_EXE_sonarqube-rest-mcp")
        } else {
            env!("CARGO_BIN_EXE_sonarqube-cli")
        });
        cmd.args(["--sonarqube-site", &self.site, "--timeout-seconds", timeout])
            .env("SONARQUBE_API_TOKEN", TOKEN)
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("ALL_PROXY", "http://127.0.0.1:1")
            .env(
                "PATH",
                companion_path::path_with_companion(
                    env!("CARGO_BIN_EXE_sonarqube-cli"),
                    std::env::var_os("PATH"),
                ),
            )
            .kill_on_drop(true);
        if trusted {
            cmd.arg("--sonarqube-ca-cert")
                .arg(self.root.path().join("ca.pem"));
        }
        cmd
    }

    async fn client(&self, snapshot: bool) -> Client {
        let mut cmd = self.command(true, true);
        if snapshot {
            cmd.args([
                "--openapi-url",
                &format!("{}/api/webservices/list", self.site),
            ]);
        }
        let client = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
        if !snapshot {
            let requests = self.requests();
            assert_eq!(requests.len(), 1);
            assert_metadata(&requests[0]);
            self.requests.lock().unwrap().clear();
        }
        client
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

async fn call(client: &Client, args: &[&str]) -> Value {
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        client.peer().call_tool(
            CallToolRequestParams::new("sonarqube_command")
                .with_arguments(json!({"args":args}).as_object().unwrap().clone()),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let wire = serde_json::to_string(&result).unwrap();
    assert!(!wire.contains(TOKEN), "credential disclosed");
    response::decode(&result).unwrap()
}

fn text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_auth(request: &str) {
    assert!(
        request
            .lines()
            .any(|line| line.eq_ignore_ascii_case(&format!("authorization: Bearer {TOKEN}")))
    );
}

fn assert_get(request: &str, path: &str, expected: &[&str]) {
    assert_auth(request);
    assert!(request.starts_with(&format!("GET {path}?")));
    let target = request.split_whitespace().nth(1).unwrap();
    let url = reqwest::Url::parse(&format!("https://localhost{target}")).unwrap();
    let actual: std::collections::BTreeMap<_, _> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let expected: std::collections::BTreeMap<_, _> = expected
        .iter()
        .map(|item| item.split_once('=').unwrap())
        .collect();
    assert_eq!(url.query_pairs().count(), expected.len());
    assert_eq!(actual.len(), expected.len());
    for (key, value) in expected {
        assert_eq!(actual.get(key).unwrap(), value);
    }
}

fn assert_metadata(request: &str) {
    assert_auth(request);
    assert!(request.starts_with("GET /api/webservices/list HTTP/"));
}

async fn semantic_call(client: &Client, name: &str, args: Value) -> Value {
    let result = client
        .peer()
        .call_tool(
            CallToolRequestParams::new(name.to_owned())
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap()
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// Typed calls retain live authorization and project preflight.
// Scenario: (SONAR-001-a) | specs/sonarqube/spec.md#scenario-authenticated-encoded-reads
// Metadata and exact encoded issue scope precede a successful issue read.
// Scenario: (SONAR-001-f) | specs/sonarqube/spec.md#scenario-issue-search-requires-project-preflight
// A non-project scope does not reach issue search.
// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: SonarQube modes expose typed JSON operations under live metadata policy.
// Flow: launch each mode, inspect tools, query fixture metadata and endpoints, and reject disallowed requests.
#[tokio::test]
async fn semantic_tool_mode_and_live_policy() {
    let help = tokio::process::Command::new(env!("CARGO_BIN_EXE_sonarqube-rest-mcp"))
        .arg("--help")
        .output()
        .await
        .unwrap();
    assert!(help.status.success() && text(&help).contains("--tool-mode"));
    let invalid = tokio::process::Command::new(env!("CARGO_BIN_EXE_sonarqube-rest-mcp"))
        .args(["--tool-mode", "invalid"])
        .output()
        .await
        .unwrap();
    assert!(!invalid.status.success());
    let fixture = Fixture::start().await;
    for mode in [None, Some("direct"), Some("codemode")] {
        let mut command = fixture.command(true, true);
        if let Some(mode) = mode {
            command.args(["--tool-mode", mode]);
        }
        let client = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();
        let tools = client.peer().list_all_tools().await.unwrap();
        let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
        names.sort();
        if mode != Some("codemode") {
            assert_eq!(names, ["sonarqube_command"]);
            let catalog = call(&client, &["catalog"]).await;
            assert!(catalog.get("endpoints").is_some());
            assert_eq!(catalog["cli"]["tool"], "sonarqube_command");
            continue;
        }
        assert_eq!(names.len(), 11);
        assert!(names.contains(&"sonarqube_issues_search".into()));
        assert!(names.contains(&"sonarqube_measures_component".into()));
        assert!(!names.contains(&"sonarqube_projects_delete".into()));
        let projects = tools
            .iter()
            .find(|t| t.name == "sonarqube_projects_search")
            .unwrap();
        assert_eq!(projects.description.as_deref(), Some("fixture description"));
        assert!(
            projects.input_schema["properties"]
                .get("filter-1.0")
                .is_some()
        );
        assert!(projects.input_schema["properties"].get("force").is_none());
        let measures = tools
            .iter()
            .find(|t| t.name == "sonarqube_measures_component")
            .unwrap();
        assert_eq!(
            measures.input_schema["required"],
            json!(["component", "metricKeys"])
        );
        for name in [
            "sonarqube_command",
            "sonarqube_catalog",
            "sonarqube_get",
            "sonarqube_projects_delete",
        ] {
            let unknown = client
                .peer()
                .call_tool(CallToolRequestParams::new(name).with_arguments(serde_json::Map::new()))
                .await;
            assert!(unknown.is_err(), "{name}");
        }
        let issues = tools
            .iter()
            .find(|t| t.name == "sonarqube_issues_search")
            .unwrap();
        let issue_props = &issues.input_schema["properties"];
        assert_eq!(issue_props["p"]["type"], json!("integer"));
        assert_eq!(issue_props["p"]["default"], json!(1));
        assert_eq!(issue_props["ps"]["type"], json!("integer"));
        assert_eq!(issue_props["ps"]["maximum"], json!(500));
        assert_eq!(issue_props["ps"]["default"], json!(100));
        assert_eq!(issue_props["ratio"]["type"], json!("number"));
        assert_eq!(issue_props["ratio"]["maximum"], json!(5.5));
        assert_eq!(issue_props["ratio"]["default"], json!(2.5));
        assert_eq!(issue_props["level"]["type"], json!("integer"));
        assert_eq!(issue_props["level"]["enum"], json!([1, 2]));
        assert_eq!(issue_props["level"]["default"], json!(1));
        assert_eq!(issue_props["onlyTrue"]["type"], json!("boolean"));
        assert_eq!(issue_props["onlyTrue"]["enum"], json!([true]));
        assert_eq!(issue_props["asc"]["type"], json!("boolean"));
        assert_eq!(issue_props["asc"]["default"], json!(true));
        assert_eq!(issue_props["resolved"]["type"], json!("boolean"));
        assert_eq!(issue_props["resolved"]["default"], json!(false));
        assert_eq!(
            issue_props["s"]["enum"],
            json!(["CREATION_DATE", "UPDATE_DATE"])
        );
        let s_desc = issue_props["s"]["description"].as_str().unwrap();
        assert!(!s_desc.contains(TOKEN), "{s_desc}");
        assert!(s_desc.contains("[REDACTED]"), "{s_desc}");
        // Comma-separated multi-value parameters stay string with allowed values in description.
        assert_eq!(issue_props["issueStatuses"]["type"], json!("string"));
        assert!(issue_props["issueStatuses"].get("enum").is_none());
        assert!(
            issue_props["issueStatuses"]["description"]
                .as_str()
                .unwrap()
                .contains("OPEN, CONFIRMED, FIXED")
        );

        let before = fixture.requests().len();
        let result = semantic_call(
            &client,
            "sonarqube_issues_search",
            json!({"components":"project:one","issueStatuses":"OPEN,CONFIRMED","p": 1,"ps": 50,"resolved": false}),
        )
        .await;
        assert_eq!(result["data"]["message"], "fixture-success");
        let requests = fixture.requests();
        assert_eq!(requests.len(), before + 3);
        assert_metadata(&requests[before]);
        assert_get(
            &requests[before + 1],
            "/api/components/show",
            &["component=project:one"],
        );
        assert_get(
            &requests[before + 2],
            "/api/issues/search",
            &[
                "components=project:one",
                "issueStatuses=OPEN,CONFIRMED",
                "p=1",
                "ps=50",
                "resolved=false",
            ],
        );
        let result = semantic_call(
            &client,
            "sonarqube_issues_search",
            json!({"components":"portfolio"}),
        )
        .await;
        assert!(result["error"].is_string(), "{result}");
        assert!(result.get("output").is_none());
        assert_eq!(fixture.requests().len(), before + 5);
        let result = semantic_call(
            &client,
            "sonarqube_projects_search",
            json!({"q":"-a & λ", "filter-1.0":"x=y"}),
        )
        .await;
        assert_eq!(result["data"]["message"], "fixture-success");
        assert_get(
            fixture.requests().last().unwrap(),
            "/api/projects/search",
            &["q=-a & λ", "filter-1.0=x=y"],
        );
        let bad = client
            .peer()
            .call_tool(
                CallToolRequestParams::new("sonarqube_projects_search")
                    .with_arguments(json!({"extra":true}).as_object().unwrap().clone()),
            )
            .await;
        assert!(bad.is_err() || bad.unwrap().is_error == Some(true));
        let missing = client
            .peer()
            .call_tool(
                CallToolRequestParams::new("sonarqube_measures_component")
                    .with_arguments(json!({"component":"project"}).as_object().unwrap().clone()),
            )
            .await;
        assert!(missing.is_err());
        let before_invalid = fixture.requests().len();
        let invalid = client
            .peer()
            .call_tool(
                CallToolRequestParams::new("sonarqube_projects_search")
                    .with_arguments(json!({(TOKEN): "value"}).as_object().unwrap().clone()),
            )
            .await
            .unwrap_err();
        assert!(!format!("{invalid:?}").contains(TOKEN));
        assert_eq!(fixture.requests().len(), before_invalid);
        *fixture.metadata.lock().unwrap() = Some(json!({"webServices":[]}).to_string());
        let before_drift = fixture.requests().len();
        let denied = semantic_call(&client, "sonarqube_projects_search", json!({"q":"test"})).await;
        assert!(denied["error"].is_string());
        let requests = fixture.requests();
        assert_eq!(requests.len(), before_drift + 1);
        assert_metadata(&requests[before_drift]);
    }

    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_sonarqube-rest-mcp"));
    command
        .args(["--tool-mode", "codemode"])
        .env_remove("SONARQUBE_API_TOKEN")
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_sonarqube-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .kill_on_drop(true);
    let client = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();
    assert!(client.peer().list_all_tools().await.unwrap().is_empty());
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// Approved reads preserve encoded query values and authenticated transport.
// Scenario: (SONAR-001-a) | specs/sonarqube/spec.md#scenario-authenticated-encoded-reads
// The production MCP adapter and TLS fixture observe complete reads.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// The daemon serves MCP over stdio when no bind is configured.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// A stdio client executes authenticated commands without specifying a bind.
// Proves: advertised public paths, including dotted parameter keys, receive exact authenticated queries and return complete JSON.
// Flow: call every path over stdio, inspect payloads and verify ordered metadata, preflight and read requests.
#[tokio::test]
async fn authenticated_encoded_reads() {
    let fixture = Fixture::start().await;
    let client = fixture.client(false).await;
    let cases: [(&str, &[&str]); 13] = [
        ("/api/qualityprofiles/export", &["language=rust"]),
        ("/api/nested/controller/search", &["q=nested"]),
        (
            "/api/metrics/search",
            &["metricQuery=a & b/λ", "requiredValue=yes"],
        ),
        ("/api/projects/search", &["q=a & b/λ", "p=2", "ps=10"]),
        (
            "/api/projects/search",
            &[
                "filter-1.0=first & λ",
                "filter-2.0=second/value",
                "category-1.0=third+value",
            ],
        ),
        (
            "/api/measures/component",
            &[
                "component=project:α & x",
                "metricKeys=bugs,coverage",
                "branch=feature/a",
            ],
        ),
        (
            "/api/qualitygates/project_status",
            &["projectKey=project:α & x", "pullRequest=42"],
        ),
        (
            "/api/measures/component_tree",
            &[
                "component=project:α & x",
                "metricKeys=coverage,lines_to_cover",
                "qualifiers=FIL",
                "strategy=leaves",
                "p=2",
                "ps=10",
            ],
        ),
        (
            "/api/issues/search",
            &[
                "components=project:one_2.3-test",
                "issueStatuses=OPEN,CONFIRMED",
                "p=2",
                "ps=10",
            ],
        ),
        (
            "/api/issues/search",
            &["componentKeys=project:legacy", "statuses=OPEN,CONFIRMED"],
        ),
        ("/api/components/show", &["component=project:α & x"]),
        (
            "/api/project_analyses/search",
            &["project=project:one", "p=2", "ps=10"],
        ),
        ("/api/project_branches/list", &["project=project:one"]),
    ];
    for (path, query) in cases {
        let mut args = vec!["get", "--path", path];
        for value in query {
            args.extend(["--query", value]);
        }
        let result = call(&client, &args).await;
        if path == "/api/qualityprofiles/export" {
            assert_eq!(result["data"], "<profile>inert λ</profile>");
        } else if path == "/api/components/show" {
            assert_eq!(
                result["data"],
                json!({"component":{"key":"project:α & x","qualifier":"TRK"}})
            );
        } else {
            assert_eq!(
                result["data"],
                json!({"rows":[1,2],"message":"fixture-success"})
            );
        }
    }
    let requests = fixture.requests();
    assert_eq!(requests.len(), cases.len() * 2 + 2);
    let mut requests = requests.iter();
    for (path, expected) in cases {
        assert_metadata(requests.next().unwrap());
        if path == "/api/issues/search" {
            let (_, scope) = expected[0].split_once('=').unwrap();
            assert_get(
                requests.next().unwrap(),
                "/api/components/show",
                &[&format!("component={scope}")],
            );
        }
        assert_get(requests.next().unwrap(), path, expected);
    }
    assert!(
        fixture
            .requests()
            .iter()
            .any(|r| r.contains("metricQuery=a+%26+b%2F%CE%BB"))
    );
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// Rejected inputs cannot reach target actions.
// Scenario: (SONAR-001-b) | specs/sonarqube/spec.md#scenario-unsafe-requests-rejected
// Invalid paths, queries and configuration overrides are checked over stdio.
// Proves: unknown dotted keys cannot reach targets; malformed, duplicate and dotted-route inputs fail locally.
// Flow: invoke invalid commands against the production daemon and inspect each TLS request log delta.
#[tokio::test]
async fn unsafe_requests_rejected() {
    let fixture = Fixture::start().await;
    let client = fixture.client(false).await;
    for args in [
        vec!["get", "--path", "/api/projects/delete"],
        vec!["get", "--path", "/api/probe/post_action"],
        vec!["get", "--path", "/api/probe/hidden"],
        vec!["get", "--path", "/api/private/search"],
        vec!["get", "--path", "/api/system/info"],
        vec!["get", "--path", "/api/system/logs"],
        vec!["get", "--path", "/api/probe/missing"],
        vec!["get", "--path", "/api/probe/malformed"],
        vec!["get", "--path", "/api/unknown/search"],
        vec!["get", "--path", "/api/projects.dotted/search"],
        vec!["get", "--path", "/api/projects/search.dotted"],
        vec![
            "get",
            "--path",
            "/api/metrics/search",
            "--query",
            "metricQuery=x",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "secret=x",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "force=true",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "execute=true",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "commit=true",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "dryRun=true",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "dry_run=true",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "flush=true",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "include_internals=true",
        ],
        vec!["get", "--path", "https://other.example/api/projects/search"],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "unknown=x",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "unknown.dotted=x",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "bad/key=x",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "filter-1.0=a",
            "--query",
            "filter-1.0=b",
        ],
        vec![
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "q=a",
            "--query",
            "q=b",
        ],
        vec!["get", "--path", "/api/qualitygates/project_status"],
        vec![
            "get",
            "--path",
            "/api/measures/component_tree",
            "--query",
            "component=x",
        ],
        vec![
            "get",
            "--path",
            "/api/measures/component_tree",
            "--query",
            "metricKeys=coverage",
        ],
        vec![
            "get",
            "--path",
            "/api/measures/component_tree",
            "--query",
            "component=x",
            "--query",
            "metricKeys=coverage",
            "--query",
            "unknown=x",
        ],
        vec!["get", "--path", "/api/issues/search"],
        vec![
            "get",
            "--path",
            "/api/issues/search",
            "--query",
            "components=one",
            "--query",
            "componentKeys=one",
        ],
        vec![
            "get",
            "--path",
            "/api/issues/search",
            "--query",
            "components=one,two",
        ],
        vec![
            "get",
            "--path",
            "/api/issues/search",
            "--query",
            "componentKeys=one,two",
        ],
        vec![
            "get",
            "--path",
            "/api/issues/search",
            "--query",
            "components=one two",
        ],
        vec![
            "get",
            "--path",
            "/api/issues/search",
            "--query",
            "components=one",
            "--query",
            "issueStatuses=OPEN",
            "--query",
            "statuses=OPEN",
        ],
        vec![
            "get",
            "--path",
            "/api/issues/search",
            "--query",
            "components=one",
            "--query",
            "unknown=x",
        ],
        vec![
            "get",
            "--path",
            "/api/issues/do_transition",
            "--query",
            "issue=one",
        ],
        vec![
            "get",
            "--path",
            "/api/issues/search",
            "--query",
            "projects=one",
        ],
        vec!["get", "--path", "/api/components/show"],
        vec!["get", "--path", "/api/project_analyses/search"],
        vec!["get", "--path", "/api/project_branches/list"],
        vec![
            "get",
            "--path",
            "/api/project_branches/list",
            "--query",
            "project=one",
            "--query",
            "unknown=x",
        ],
        vec!["get", "--path", "/api/projects/search", "--method", "POST"],
        vec!["get", "--path", "/api/projects/search", "--header", "x=y"],
        vec!["get", "--path", "/api/projects/search", "--body", "{}"],
        vec!["--sonarqube-site", "https://other.example", "catalog"],
    ] {
        let before = fixture.requests().len();
        assert!(
            call(&client, &args).await.get("error").is_some(),
            "{args:?}"
        );
        let requests = fixture.requests();
        assert!(requests.len() <= before + 1, "{args:?}");
        for request in &requests[before..] {
            assert_metadata(request);
        }
        if args.contains(&"/api/projects/delete")
            || args.contains(&"/api/issues/do_transition")
            || args.contains(&"force=true")
            || args.contains(&"https://other.example/api/projects/search")
            || args.contains(&"/api/projects.dotted/search")
            || args.contains(&"/api/projects/search.dotted")
            || args.contains(&"bad/key=x")
            || args.contains(&"filter-1.0=a")
        {
            assert_eq!(requests.len(), before, "{args:?}");
        }
        if args.contains(&"unknown.dotted=x") {
            assert_eq!(requests.len(), before + 1, "{args:?}");
        }
    }
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// Failed issue reads do not trigger alias fallback.
// Scenario: (SONAR-001-e) | specs/sonarqube/spec.md#scenario-issue-search-failure-does-not-retry
// A rejected current-alias search generates one authenticated issue GET after preflight.
// Proves: issue search preserves the supplied project scope and does not retry after an upstream rejection.
// Flow: request issues under the project rejected by the fixture and inspect metadata, preflight and the sole search request.
#[tokio::test]
async fn issue_search_failure_does_not_retry_with_another_alias() {
    let fixture = Fixture::start().await;
    let client = fixture.client(false).await;
    let result = call(
        &client,
        &[
            "get",
            "--path",
            "/api/issues/search",
            "--query",
            "components=retry-test",
            "--query",
            "issueStatuses=OPEN",
        ],
    )
    .await;
    assert!(result.get("error").is_some(), "{result}");
    let requests = fixture.requests();
    assert_eq!(requests.len(), 3);
    assert_metadata(&requests[0]);
    assert_get(
        &requests[1],
        "/api/components/show",
        &["component=retry-test"],
    );
    assert_get(
        &requests[2],
        "/api/issues/search",
        &["components=retry-test", "issueStatuses=OPEN"],
    );
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// Issue scopes are verified as the exact requested project before searching.
// Scenario: (SONAR-001-f) | specs/sonarqube/spec.md#scenario-issue-search-requires-project-preflight
// Non-project, mismatched and positional component responses deny the search.
// Proves: a portfolio, a different key or array-shaped identity cannot cause issue HTTP.
// Flow: request each scope through MCP and inspect authenticated metadata and preflight-only TLS traffic.
#[tokio::test]
async fn issue_search_requires_project_preflight() {
    let fixture = Fixture::start().await;
    let client = fixture.client(false).await;
    for (alias, key) in [
        ("components", "portfolio"),
        ("componentKeys", "mismatch"),
        ("components", "array-record"),
        ("components", "array-envelope"),
    ] {
        let scope = format!("{alias}={key}");
        let result = call(
            &client,
            &["get", "--path", "/api/issues/search", "--query", &scope],
        )
        .await;
        assert!(result.get("error").is_some(), "{result}");
    }
    let requests = fixture.requests();
    assert_eq!(requests.len(), 8);
    for (pair, key) in requests.as_chunks::<2>().0.iter().zip([
        "portfolio",
        "mismatch",
        "array-record",
        "array-envelope",
    ]) {
        assert_metadata(&pair[0]);
        assert_get(
            &pair[1],
            "/api/components/show",
            &[&format!("component={key}")],
        );
    }
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// The selected issue scope alias must be public in target metadata.
// Scenario: (SONAR-001-g) | specs/sonarqube/spec.md#scenario-issue-search-requires-supported-scope-alias
// An unsupported or internal legacy parameter cannot cause a broader issue query.
// Proves: missing and internal legacy aliases fail after live metadata without component or issue HTTP, even with a forged standalone snapshot.
// Flow: advertise only current public scope, attempt legacy MCP and forged-snapshot CLI searches, and inspect authenticated metadata-only requests.
#[tokio::test]
async fn issue_search_requires_supported_scope_alias() {
    for params in [
        json!([{"key":"components"}]),
        json!([{"key":"components"},{"key":"componentKeys","internal":true}]),
    ] {
        let metadata = json!({"webServices":[{"path":"api/issues","actions":[{"key":"search","post":false,"params":params}]}]});
        let fixture = Fixture::with_metadata(Some(metadata)).await;
        let client = fixture.client(false).await;
        let result = call(
            &client,
            &[
                "get",
                "--path",
                "/api/issues/search",
                "--query",
                "componentKeys=project:legacy",
            ],
        )
        .await;
        assert!(result.get("error").is_some(), "{result}");
        let requests = fixture.requests();
        assert_eq!(requests.len(), 1);
        assert_metadata(&requests[0]);
    }
    let metadata = json!({"webServices":[{"path":"api/issues","actions":[{"key":"search","post":false,"params":[{"key":"components"}]}]}]});
    let fixture = Fixture::with_metadata(Some(metadata)).await;
    let snapshot = fixture.root.path().join("forged-snapshot.json");
    std::fs::write(
        &snapshot,
        json!({"routes":{
            "/api/issues/search":{"description":"","required":[],"optional":["componentKeys"]},
            "/api/forged/search":{"description":"","required":[],"optional":[]},
            "/api/projects/search":{"description":"","required":[],"optional":["forged","forged.dotted"]}
        }})
        .to_string(),
    )
    .unwrap();
    let output = fixture
        .command(false, true)
        .arg("--openapi-snapshot")
        .arg(&snapshot)
        .args([
            "get",
            "--path",
            "/api/issues/search",
            "--query",
            "componentKeys=project:legacy",
        ])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success(), "{}", text(&output));
    let requests = fixture.requests();
    assert_eq!(requests.len(), 1);
    assert_metadata(&requests[0]);
    for (path, query) in [
        ("/api/forged/search", None),
        ("/api/projects/search", Some("forged=x")),
        ("/api/projects/search", Some("forged.dotted=x")),
    ] {
        let mut command = fixture.command(false, true);
        command
            .arg("--openapi-snapshot")
            .arg(&snapshot)
            .args(["get", "--path", path]);
        if let Some(query) = query {
            command.args(["--query", query]);
        }
        let output = command.output().await.unwrap();
        assert!(!output.status.success(), "{}", text(&output));
    }
    let requests = fixture.requests();
    assert_eq!(requests.len(), 4);
    for request in &requests {
        assert_metadata(request);
    }
}

// Requirement: (SONAR-002) | specs/sonarqube/spec.md#requirement-sonar-002-catalog-snapshot
// Offline discovery does not invent routes.
// Scenario: (SONAR-002-d) | specs/sonarqube/spec.md#scenario-offline-reviewed-catalog
// An unconfigured CLI exposes an empty discovery catalog.
// Proves: offline catalog does not claim metadata-backed routes.
// Flow: run the CLI without site or credentials and inspect its catalog.
#[tokio::test]
async fn offline_catalog_describes_reviewed_reads() {
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_sonarqube-cli"))
        .env_remove("SONARQUBE_API_TOKEN")
        .env_remove("SONARQUBE_SITE")
        .arg("catalog")
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{}", text(&output));
    let catalog: Value = serde_yaml_ng::from_slice(&output.stdout).unwrap();
    let endpoints = catalog["endpoints"].as_array().unwrap();
    assert!(endpoints.is_empty());
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// Transport errors and secret echoes remain bounded and secret-free.
// Scenario: (SONAR-001-c) | specs/sonarqube/spec.md#scenario-transport-failures-and-secrets
// Exercise redirects, errors, escaped echoes and untrusted TLS.
// Proves: decoded keys and values are redacted and transport failures do not expose private bodies.
// Flow: serve synthetic responses over TLS, inspect command results and verify no redirect or untrusted request arrives.
#[tokio::test]
async fn transport_failures_and_secrets() {
    let fixture = Fixture::start().await;
    let client = fixture.client(false).await;
    let echo = call(
        &client,
        &["get", "--path", "/api/projects/search", "--query", "q=echo"],
    )
    .await;
    assert_eq!(echo["data"], json!({"[REDACTED]":"[REDACTED]"}));
    for mode in ["failure", "redirect", "collision", "oversized"] {
        let result = call(
            &client,
            &[
                "get",
                "--path",
                "/api/projects/search",
                "--query",
                &format!("q={mode}"),
            ],
        )
        .await;
        assert!(result.get("error").is_some(), "{result}");
        assert!(!result.to_string().contains("private-error-body"));
        if mode == "collision" {
            assert!(result.to_string().contains("collid"), "{result}");
        }
        if mode == "oversized" {
            assert!(result.to_string().contains("size"), "{result}");
        }
    }
    assert_eq!(fixture.requests().len(), 10);
    let output = fixture
        .command(false, false)
        .args(["get", "--path", "/api/projects/search"])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(!text(&output).contains(TOKEN));
    assert_eq!(fixture.requests().len(), 10);
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// The configured deadline bounds the response body even if the server never completes it.
// Scenario: (SONAR-001-d) | specs/sonarqube/spec.md#scenario-deadline-bounds-a-stalled-body
// A controlled TLS response stays open until the test releases it.
// Proves: the one-second deadline, rather than a fixture disconnect, ends an incomplete response.
// Flow: hold a partial response, await the MCP call under a larger independent timeout, then release the fixture and assert an error.
#[tokio::test]
async fn deadline_bounds_a_stalled_body() {
    let fixture = Fixture::start().await;
    let client = fixture.client(false).await;
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        call(
            &client,
            &["get", "--path", "/api/projects/search", "--query", "q=slow"],
        ),
    )
    .await;
    fixture.release_slow.notify_one();
    let result = result.expect("one-second deadline must precede independent timeout");
    assert!(result.get("error").is_some(), "{result}");
    let requests = fixture.requests();
    assert_eq!(requests.len(), 2);
    assert_metadata(&requests[0]);
    assert_auth(&requests[1]);
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// Metadata and target processing share one overall deadline.
// Scenario: (SONAR-001-d) | specs/sonarqube/spec.md#scenario-deadline-bounds-a-stalled-body
// Each fixture phase takes less than the budget but both phases together exceed it.
// Proves: the target is attempted and the command fails before its delayed response is released.
// Flow: delay metadata and target by 1.15 seconds each, use a two-second deadline, and inspect authenticated requests and completion.
#[tokio::test]
async fn deadline_spans_metadata_and_target() {
    let fixture = Fixture::with_raw_options(None, false, true).await;
    let output = fixture
        .command_with_timeout(false, true, "2")
        .args([
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "q=deadline",
        ])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(!text(&output).contains(TOKEN));
    let requests = fixture.requests();
    assert_eq!(requests.len(), 2);
    assert_metadata(&requests[0]);
    assert_get(&requests[1], "/api/projects/search", &["q=deadline"]);
    assert!(!fixture.target_completed.load(Ordering::SeqCst));
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// Credentials must not alter metadata authorization controls.
// Scenario: (SONAR-001-h) | specs/sonarqube/spec.md#scenario-authorization-metadata-preserves-control-fields
// Tokens matching metadata keys cannot hide an internal action or a required parameter.
// Proves: neither request reaches its target and diagnostics withhold the configured token.
// Flow: issue standalone HTTPS GETs with matching synthetic credentials and inspect metadata-only authenticated traffic.
#[tokio::test]
async fn authorization_metadata_preserves_control_fields() {
    for (token, metadata) in [
        (
            "internal",
            r#"{"webServices":[{"path":"api/probe","actions":[{"key":"search","post":false,"internal":true}]}]}"#,
        ),
        (
            "required",
            r#"{"webServices":[{"path":"api/probe","actions":[{"key":"search","post":false,"params":[{"key":"scope","required":true}]}]}]}"#,
        ),
    ] {
        let fixture = Fixture::with_raw_options(Some(metadata.to_owned()), false, false).await;
        let output = fixture
            .command(false, true)
            .env("SONARQUBE_API_TOKEN", token)
            .args(["get", "--path", "/api/probe/search"])
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
        assert!(!text(&output).contains(token));
        let requests = fixture.requests();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].starts_with("GET /api/webservices/list HTTP/"));
        assert!(
            requests[0]
                .lines()
                .any(|line| line.eq_ignore_ascii_case(&format!("authorization: Bearer {token}")))
        );
    }
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// Contradictory duplicate authorization fields cannot be resolved permissively.
// Scenario: (SONAR-001-i) | specs/sonarqube/spec.md#scenario-duplicate-authorization-fields-rejected
// Literal JSON includes conflicting post and internal fields in both orders.
// Proves: ambiguous native metadata fails closed without contacting the target.
// Flow: serve each raw document over TLS, invoke the CLI, and assert only authenticated metadata traffic.
#[tokio::test]
async fn duplicate_authorization_fields_rejected() {
    for action in [
        r#""post":true,"post":false"#,
        r#""post":false,"post":true"#,
        r#""post":false,"internal":true,"internal":false"#,
        r#""post":false,"internal":false,"internal":true"#,
    ] {
        let metadata = format!(
            r#"{{"webServices":[{{"path":"api/probe","actions":[{{"key":"search",{action}}}]}}]}}"#
        );
        let fixture = Fixture::with_raw_options(Some(metadata), false, false).await;
        let output = fixture
            .command(false, true)
            .args(["get", "--path", "/api/probe/search"])
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
        assert!(!text(&output).contains(TOKEN));
        let requests = fixture.requests();
        assert_eq!(requests.len(), 1);
        assert_metadata(&requests[0]);
    }
}

// Requirement: (SONAR-002) | specs/sonarqube/spec.md#requirement-sonar-002-catalog-snapshot
// Startup discovery is not execution authority.
// Scenario: (SONAR-002-a) | specs/sonarqube/spec.md#scenario-snapshot-cannot-grant-routes
// Repeated discovery and GET calls use pinned CA bytes.
// Proves: dotted public parameters survive snapshot discovery while execution still fetches live metadata.
// Flow: replace the CA file during startup, call catalog and GET, and inspect authenticated requests.
#[tokio::test]
async fn snapshot_cannot_grant_routes() {
    let fixture = Fixture::with_options(None, true).await;
    let client = fixture.client(true).await;
    assert_eq!(
        std::fs::read(fixture.root.path().join("ca.pem")).unwrap(),
        b"invalid replacement certificate"
    );
    for _ in 0..2 {
        let catalog = call(&client, &["catalog", "--path", "/api/projects/search"]).await;
        assert!(
            catalog.to_string().contains("fixture description"),
            "{catalog}"
        );
        let optional = catalog["endpoint"]["optional_query"].as_array().unwrap();
        for key in ["filter-1.0", "filter-2.0", "category-1.0"] {
            assert!(optional.contains(&json!(key)), "{catalog}");
        }
        assert!(!optional.contains(&json!("force")));
        assert!(!optional.contains(&json!("secret")));
    }
    for path in ["/api/projects.dotted/search", "/api/projects/search.dotted"] {
        assert!(
            call(&client, &["catalog", "--path", path])
                .await
                .get("error")
                .is_some()
        );
    }
    assert_eq!(fixture.requests().len(), 1);
    assert_metadata(&fixture.requests()[0]);
    let first = call(&client, &["catalog", "--limit", "1"]).await;
    assert_eq!(first["next_offset"], 1);
    let last = call(&client, &["catalog", "--offset", "999", "--limit", "1"]).await;
    assert!(last.get("next_offset").is_none());
    let result = call(
        &client,
        &[
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "q=snapshot read",
        ],
    )
    .await;
    assert_eq!(
        result["data"],
        json!({"rows":[1,2],"message":"fixture-success"})
    );
    let issue = call(
        &client,
        &[
            "get",
            "--path",
            "/api/issues/search",
            "--query",
            "components=one",
        ],
    )
    .await;
    assert_eq!(
        issue["data"],
        json!({"rows":[1,2],"message":"fixture-success"})
    );
    let denied = call(&client, &["get", "--path", "/api/projects/delete"]).await;
    assert!(denied.get("error").is_some());
    for args in [
        vec!["get", "--path", "/api/issues/do_transition"],
        vec![
            "--openapi-snapshot",
            "/tmp/opencode/fixture.json",
            "catalog",
        ],
        vec![
            "catalog",
            "--openapi-snapshot",
            "/tmp/opencode/fixture.json",
        ],
        vec![
            "--openapi-url",
            "https://other.example/api/webservices/list",
            "catalog",
        ],
    ] {
        assert!(call(&client, &args).await.get("error").is_some());
    }
    let requests = fixture.requests();
    assert_eq!(requests.len(), 6);
    assert_metadata(&requests[0]);
    assert_metadata(&requests[1]);
    assert!(requests[2].starts_with("GET /api/projects/search?q=snapshot+read "));
    assert_auth(&requests[2]);
    assert_metadata(&requests[3]);
    assert_get(&requests[4], "/api/components/show", &["component=one"]);
    assert_get(&requests[5], "/api/issues/search", &["components=one"]);
}

// Requirement: (SONAR-002) | specs/sonarqube/spec.md#requirement-sonar-002-catalog-snapshot
// Standalone get verifies live metadata and off-origin sources fail closed.
// Scenario: (SONAR-002-b) | specs/sonarqube/spec.md#scenario-source-origin-and-standalone-behavior
// Observe requests for both standalone configurations.
// Proves: standalone GET fetches metadata, cross-origin sources fail preflight and malformed metadata is rejected.
// Flow: compare local TLS request logs for standalone GET, an off-origin URL and an invalid metadata response.
#[tokio::test]
async fn source_origin_and_standalone_behavior() {
    let fixture = Fixture::start().await;
    let local = fixture
        .command(false, true)
        .arg("check-config")
        .output()
        .await
        .unwrap();
    assert!(local.status.success(), "{}", text(&local));
    assert!(fixture.requests().is_empty());
    let source = format!("{}/api/webservices/list", fixture.site);
    let output = fixture
        .command(false, true)
        .args([
            "--openapi-url",
            &source,
            "get",
            "--path",
            "/api/projects/search",
        ])
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(fixture.requests().len(), 2);
    assert_metadata(&fixture.requests()[0]);
    let foreign = Fixture::start().await;
    let foreign_source = format!("{}/api/webservices/list", foreign.site);
    let output = fixture
        .command(false, true)
        .args(["--openapi-url", &foreign_source, "catalog"])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(!text(&output).contains(TOKEN));
    assert!(text(&output).contains("same-origin"), "{}", text(&output));
    assert_eq!(fixture.requests().len(), 2);
    assert!(foreign.requests().is_empty());
    let malformed = Fixture::with_metadata(Some(json!({"webServices":"not-an-array"}))).await;
    let source = format!("{}/api/webservices/list", malformed.site);
    let output = malformed
        .command(false, true)
        .args(["--openapi-url", &source, "check-config"])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(text(&output).contains("webServices"), "{}", text(&output));
    assert!(!text(&output).contains(TOKEN));
    assert_eq!(malformed.requests().len(), 1);
    assert_auth(&malformed.requests()[0]);
}

// Requirement: (SONAR-002) | specs/sonarqube/spec.md#requirement-sonar-002-catalog-snapshot
// Native metadata must validate nested service and action objects.
// Scenario: (SONAR-002-c) | specs/sonarqube/spec.md#scenario-malformed-nested-metadata
// Both standalone and daemon startup receive malformed nested JSON over authenticated TLS.
// Proves: malformed nested metadata and invalid or duplicate parameter keys fail without panic or secret disclosure.
// Flow: serve each malformed document, invoke check-config and daemon startup, inspect exits, output and requests.
#[tokio::test]
async fn malformed_nested_metadata() {
    for document in [
        json!({"webServices":[null]}),
        json!({"webServices":[{"path":"api/projects","actions":[null]}]}),
        json!({"webServices":[{"path":"api/projects","actions":[{"key":"search","post":false,"description":42}]}]}),
        json!({"webServices":[{"path":"api/projects","actions":[{"key":"search","post":false,"params":[{"key":"bad/key"}]}]}]}),
        json!({"webServices":[{"path":"api/projects","actions":[{"key":"search","post":false,"params":[{"key":"filter-1.0"},{"key":"filter-1.0"}]}]}]}),
    ] {
        let fixture = Fixture::with_metadata(Some(document)).await;
        let source = format!("{}/api/webservices/list", fixture.site);
        for daemon in [false, true] {
            let mut command = fixture.command(daemon, true);
            command.args(["--openapi-url", &source]);
            if !daemon {
                command.arg("check-config");
            }
            let output = tokio::time::timeout(Duration::from_secs(5), command.output())
                .await
                .unwrap()
                .unwrap();
            let diagnostic = text(&output);
            assert!(!output.status.success());
            assert!(!diagnostic.contains(TOKEN));
            assert!(!diagnostic.contains("panicked"), "{diagnostic}");
            assert!(
                diagnostic.to_lowercase().contains("invalid")
                    || diagnostic.to_lowercase().contains("duplicate"),
                "{diagnostic}"
            );
        }
        let requests = fixture.requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert_metadata(request);
        }
    }
}

// Requirement: (SONAR-002) | specs/sonarqube/spec.md#requirement-sonar-002-catalog-snapshot
// Native metadata records must be JSON objects, not positional arrays.
// Scenario: (SONAR-002-c) | specs/sonarqube/spec.md#scenario-malformed-nested-metadata
// Positional envelope, service, action and parameter arrays cannot authorize a read.
// Proves: malformed record shapes fail after authenticated metadata without target HTTP.
// Flow: serve each native document over TLS, request a GET and inspect the metadata-only log.
#[tokio::test]
async fn positional_native_metadata_rejected() {
    for metadata in [
        r#"[[{"path":"api/probe","actions":[{"key":"search","post":false}]}]]"#,
        r#"{"webServices":[["api/probe",false,[{"key":"search","post":false}]]]}"#,
        r#"{"webServices":[{"path":"api/probe","actions":[["search",false,false,[]]]}]}"#,
        r#"{"webServices":[{"path":"api/probe","actions":[{"key":"search","post":false,"params":[["q",false,false]]}]}]}"#,
    ] {
        let fixture = Fixture::with_raw_options(Some(metadata.to_owned()), false, false).await;
        let output = fixture
            .command(false, true)
            .args(["get", "--path", "/api/probe/search"])
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
        assert!(!text(&output).contains(TOKEN));
        let requests = fixture.requests();
        assert_eq!(requests.len(), 1);
        assert_metadata(&requests[0]);
    }
}

// Requirement: (SONAR-003) | specs/sonarqube/spec.md#requirement-sonar-003-cli-and-transports
// Parser diagnostics must not disclose the configured startup token.
// Scenario: (SONAR-003-d) | specs/sonarqube/spec.md#scenario-parser-errors-withhold-token
// Invalid arguments contain the actual synthetic token for CLI, daemon and MCP.
// Proves: parser failures withhold startup credentials at every supported command boundary.
// Flow: configure the token, submit it as an unexpected argument to native, daemon and MCP, inspect errors and backend log.
#[tokio::test]
async fn parser_errors_withhold_token() {
    let fixture = Fixture::start().await;
    for daemon in [false, true] {
        let mut command = fixture.command(daemon, true);
        if !daemon {
            command.arg("catalog");
        }
        let output = command.arg(TOKEN).output().await.unwrap();
        assert!(!output.status.success());
        let diagnostic = text(&output);
        assert!(
            !diagnostic.contains(TOKEN),
            "configured token disclosed in parser error"
        );
        assert!(!diagnostic.is_empty());
    }
    let client = fixture.client(false).await;
    let result = call(&client, &["catalog", TOKEN]).await;
    assert!(result.get("error").is_some(), "{result}");
    assert!(fixture.requests().is_empty());
}

// Requirement: (SONAR-003) | specs/sonarqube/spec.md#requirement-sonar-003-cli-and-transports
// Invalid startup settings fail without revealing credentials.
// Scenario: (SONAR-003-b) | specs/sonarqube/spec.md#scenario-bind-and-configuration-safety
// Public bind, origin and deadline errors are checked as process exits.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// The SonarQube daemon refuses non-loopback HTTP binds.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// A public 0.0.0.0:8080 bind is rejected with a loopback-only diagnostic.
// Proves: unsafe startup settings fail without revealing the synthetic credential.
// Flow: start the production daemon with each invalid setting and inspect exit status and streams.
#[tokio::test]
async fn bind_and_configuration_safety() {
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_sonarqube-rest-mcp"))
        .args(["--bind", "0.0.0.0:8080"])
        .env("SONARQUBE_API_TOKEN", TOKEN)
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(text(&output).to_lowercase().contains("loopback"));
    assert!(!text(&output).contains(TOKEN));
    for args in [
        vec!["--bind", "0.0.0.0:0"],
        vec!["--sonarqube-site", "http://localhost:1"],
        vec!["--timeout-seconds", "0"],
        vec!["--timeout-seconds", "1801"],
    ] {
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_sonarqube-rest-mcp"))
            .args(&args)
            .env("SONARQUBE_API_TOKEN", TOKEN)
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(!text(&output).contains(TOKEN));
    }
}

// Requirement: (SONAR-003) | specs/sonarqube/spec.md#requirement-sonar-003-cli-and-transports
// Loopback HTTP exposes the same command adapter and pinned backend permissions.
// Scenario: (SONAR-003-c) | specs/sonarqube/spec.md#scenario-loopback-http-parity
// A production HTTP client discovers the tool and executes catalog and GET.
// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: loopback HTTP returns the discovered catalog and complete authenticated data.
// Flow: launch the daemon on loopback, connect an MCP HTTP client, invoke commands and inspect the TLS request.
#[tokio::test]
async fn loopback_http_parity() {
    let fixture = Fixture::start().await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut child = fixture
        .command(true, true)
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
    let mut client = connected.expect("HTTP daemon ready");
    let tools = client
        .peer()
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "sonarqube_command");
    assert!(
        call(&client, &["catalog", "--path", "/api/projects/search"])
            .await
            .to_string()
            .contains("/api/projects/search")
    );
    let data = call(
        &client,
        &[
            "get",
            "--path",
            "/api/projects/search",
            "--query",
            "q=http parity",
        ],
    )
    .await;
    assert_eq!(
        data["data"],
        json!({"rows":[1,2],"message":"fixture-success"})
    );
    let requests = fixture.requests();
    assert_eq!(requests.len(), 3);
    assert_metadata(&requests[0]);
    assert_metadata(&requests[1]);
    assert_auth(&requests[2]);
    client.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();

    let mut child = fixture
        .command(true, true)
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
    assert!(names.contains(&"sonarqube_projects_search".into()));
    assert!(!names.contains(&"sonarqube_catalog".into()));
    assert!(!names.contains(&"sonarqube_get".into()));
    let rejected = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("sonarqube_command").with_arguments(serde_json::Map::new()),
        )
        .await;
    assert!(rejected.is_err() || rejected.unwrap().is_error == Some(true));
    assert_eq!(
        semantic_call(&client, "sonarqube_projects_search", json!({})).await["data"]["message"],
        "fixture-success"
    );
    assert!(
        client
            .peer()
            .call_tool(
                CallToolRequestParams::new("sonarqube_users_create")
                    .with_arguments(serde_json::Map::new()),
            )
            .await
            .is_err()
    );
    client.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

// Requirement: (CMD-005) | specs/cmd/spec.md#requirement-cmd-005-finite-response-limits-with-tail
// Companion-CLI REST servers enforce the shared 16 MiB MCP wire framing limit in both tool modes.
// Scenario: (CMD-005-g) | specs/cmd/spec.md#scenario-adapter-transport-framing-limits-count-encoding-layers
// An escape-heavy SonarQube response fitting the 8 MiB HTTP cap stays under 16 MiB on the MCP stdio wire and keeps the connection usable.
// Proves: production sonarqube-rest-mcp stdio frames fit a 16 MiB client reader in direct and codemode when escaping pushes a valid REST payload over the wire limit, while fitting calls stay intact and later calls succeed.
// Flow: launch sonarqube-rest-mcp over stdio in direct and codemode behind a 16 MiB bounded frame reader, issue a fitting GET, an escape-heavy GET near 8 MiB raw, and a follow-up GET, asserting intact fitting data, bounded output_limit_exceeded tail diagnostics, and follow-up success.
#[tokio::test]
async fn mcp_frame_limit_bounds_escape_heavy_response_in_both_modes() {
    let fixture = Fixture::start().await;
    for mode in ["direct", "codemode"] {
        let mut command = fixture.command_with_timeout(true, true, "30");
        command
            .args(["--tool-mode", mode])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());

        async fn send(stdin: &mut tokio::process::ChildStdin, msg: Value) {
            let bytes = serde_json::to_vec(&msg).unwrap();
            stdin.write_all(&bytes).await.unwrap();
            stdin.write_all(b"\n").await.unwrap();
            stdin.flush().await.unwrap();
        }
        async fn read_bounded(stdout: &mut BufReader<tokio::process::ChildStdout>) -> Value {
            const MCP_FRAME_LIMIT: usize = 16 * 1024 * 1024;
            let mut frame = Vec::new();
            loop {
                let bytes = stdout.fill_buf().await.unwrap();
                assert!(!bytes.is_empty(), "sonarqube-rest-mcp closed stdout");
                let boundary = bytes.iter().position(|&b| b == b'\n');
                let consumed = boundary.map_or(bytes.len(), |i| i + 1);
                assert!(
                    frame.len() + consumed < MCP_FRAME_LIMIT,
                    "sonarqube-rest-mcp wrote 16 MiB without a message boundary"
                );
                frame.extend_from_slice(&bytes[..consumed]);
                stdout.consume(consumed);
                if boundary.is_some() {
                    return serde_json::from_slice::<Value>(&frame).unwrap();
                }
            }
        }

        send(
            &mut stdin,
            json!({
                "jsonrpc":"2.0",
                "id":1,
                "method":"initialize",
                "params":{
                    "protocolVersion":"2025-11-25",
                    "capabilities":{},
                    "clientInfo":{"name":"sonarqube-frame-e2e","version":"1"}
                }
            }),
        )
        .await;
        let init = tokio::time::timeout(Duration::from_secs(15), read_bounded(&mut stdout))
            .await
            .unwrap();
        assert!(init.get("error").is_none(), "{init}");
        send(
            &mut stdin,
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        )
        .await;

        let make_call = |id: u64, q: &str| {
            let (name, arguments) = if mode == "direct" {
                (
                    "sonarqube_command",
                    json!({"args":["get","--path","/api/projects/search","--query",format!("q={q}")]}),
                )
            } else {
                ("sonarqube_projects_search", json!({"q":q}))
            };
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
        };

        send(&mut stdin, make_call(2, "fit")).await;
        let fit = tokio::time::timeout(Duration::from_secs(15), read_bounded(&mut stdout))
            .await
            .unwrap();
        let fit_text = fit["result"]["content"][0]["text"].as_str().unwrap();
        assert!(fit_text.contains("fixture-success"), "{fit_text}");

        send(&mut stdin, make_call(3, "escape-heavy")).await;
        let overflow = tokio::time::timeout(Duration::from_secs(60), read_bounded(&mut stdout))
            .await
            .unwrap();
        let overflow_text = overflow["result"]["content"][0]["text"].as_str().unwrap();
        assert!(overflow_text.contains("Output exceeds 16 MiB"));
        assert!(overflow_text.contains("output_limit_exceeded"));
        assert!(overflow_text.contains("sonar-tail-🙂"));
        assert!(!overflow_text.contains('\u{fffd}'));
        if mode == "codemode" {
            let parsed: Value = serde_json::from_str(overflow_text).unwrap();
            assert_eq!(parsed["status"], "output_limit_exceeded");
        }

        send(&mut stdin, make_call(4, "after")).await;
        let after = tokio::time::timeout(Duration::from_secs(15), read_bounded(&mut stdout))
            .await
            .unwrap();
        let after_text = after["result"]["content"][0]["text"].as_str().unwrap();
        assert!(after_text.contains("fixture-success"), "{after_text}");

        child.kill().await.unwrap();
        child.wait().await.unwrap();
    }
}
