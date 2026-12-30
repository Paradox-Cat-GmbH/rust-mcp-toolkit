//! Production process tests using only synthetic credentials and loopback TLS.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]

use rmcp::model::CallToolRequestParams;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use test_support::{
    mcp::{self, BoundedStdioClient, Client},
    process::{output_text, path_with_companion},
    responses::decode_cli,
    tls_mock::{
        MockAction, MockHttpResponse, TlsMockServer, generate_tls_bundle_with_sans,
        parse_request_url,
    },
    tool_mode,
};

const TOKEN: &str = "synthetic-token-789";

fn default_metadata() -> String {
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
    ]})
    .to_string()
}

struct Fixture {
    root: TempDir,
    server: TlsMockServer,
    metadata: Arc<Mutex<Option<String>>>,
    release_slow: Arc<tokio::sync::Notify>,
    target_completed: Arc<AtomicBool>,
}

impl Fixture {
    async fn start() -> Self {
        Self::with_raw(None, false, false).await
    }

    async fn with_metadata(metadata: Value) -> Self {
        Self::with_raw(Some(metadata.to_string()), false, false).await
    }

    async fn with_raw(metadata: Option<String>, replace_ca: bool, delay: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let ca_path = root.path().join("ca.pem");
        let tls = generate_tls_bundle_with_sans(ca_path.clone(), &["localhost"]);
        let metadata = Arc::new(Mutex::new(metadata));
        let served = Arc::clone(&metadata);
        let release_slow = Arc::new(tokio::sync::Notify::new());
        let release = Arc::clone(&release_slow);
        let target_completed = Arc::new(AtomicBool::new(false));
        let completed = Arc::clone(&target_completed);

        let server = TlsMockServer::start(tls.acceptor, move |req| {
            let served = Arc::clone(&served);
            let release = Arc::clone(&release);
            let ca_path = ca_path.clone();
            let completed = Arc::clone(&completed);
            Box::pin(async move {
                let url = req.url();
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
                if fail_issue {
                    return MockAction::Respond(MockHttpResponse::text(
                        "403 Forbidden",
                        "application/json",
                        "private-error-body",
                    ));
                }
                if url.path() == "/api/components/show" {
                    let key = url.query_pairs().find(|(k, _)| k == "component").unwrap().1;
                    let qualifier = if key == "portfolio" { "VW" } else { "TRK" };
                    let returned = if key == "mismatch" { "other" } else { &key };
                    let body = match key.as_ref() {
                        "array-record" => json!({"component":[key,"TRK"]}),
                        "array-envelope" => json!([{"key":key,"qualifier":"TRK"}]),
                        _ => json!({"component":{"key":returned,"qualifier":qualifier}}),
                    };
                    return MockAction::Respond(MockHttpResponse::json("200 OK", &body));
                }
                if url.path() == "/api/webservices/list" {
                    if replace_ca {
                        std::fs::write(&ca_path, b"invalid replacement certificate").unwrap();
                    }
                    let doc = served
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(default_metadata);
                    return MockAction::Respond(MockHttpResponse::text(
                        "200 OK",
                        "application/json",
                        doc,
                    ));
                }
                if url.path() == "/api/qualityprofiles/export" {
                    return MockAction::Respond(MockHttpResponse::text(
                        "200 OK",
                        "application/xml; charset=utf-8",
                        "<profile>inert λ</profile>",
                    ));
                }
                match mode.as_str() {
                    "redirect" => MockAction::Respond(MockHttpResponse::redirect("/capture")),
                    "failure" => MockAction::Respond(MockHttpResponse::text(
                        "403 Forbidden",
                        "application/json",
                        format!("private-error-body {TOKEN}"),
                    )),
                    "echo" => MockAction::Respond(MockHttpResponse::text(
                        "200 OK",
                        "application/json",
                        r#"{"synthetic\u002dtoken-789":"synthetic\u002dtoken-789"}"#,
                    )),
                    "collision" => MockAction::Respond(MockHttpResponse::text(
                        "200 OK",
                        "application/json",
                        format!(r#"{{"{TOKEN}":1,"[REDACTED]":2}}"#),
                    )),
                    "escape-heavy" => MockAction::Respond(MockHttpResponse::text(
                        "200 OK",
                        "application/json",
                        format!(
                            r#"{{"s":"\u0001{}sonar-tail-🙂"}}"#,
                            r#"\""#.repeat(4_194_000)
                        ),
                    )),
                    "oversized" => MockAction::Raw(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 1000000000\r\n\r\n".to_vec(),
                    ),
                    "slow" => MockAction::PartialAndWait {
                        raw_prefix: b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{".to_vec(),
                        raw_suffix: Vec::new(),
                        release,
                        disconnected: None,
                    },
                    _ => MockAction::Respond(MockHttpResponse::json(
                        "200 OK",
                        &json!({"rows":[1,2],"message":"fixture-success"}),
                    )),
                }
            })
        })
        .await;
        Self {
            root,
            server,
            metadata,
            release_slow,
            target_completed,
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
        cmd.args([
            "--sonarqube-site",
            &self.server.site,
            "--timeout-seconds",
            timeout,
        ])
        .env("SONARQUBE_API_TOKEN", TOKEN)
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env("ALL_PROXY", "http://127.0.0.1:1")
        .env(
            "PATH",
            path_with_companion(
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
                &format!("{}/api/webservices/list", self.server.site),
            ]);
        }
        let client = mcp::spawn_stdio(cmd).await.unwrap();
        if !snapshot {
            let reqs = self.requests();
            assert_eq!(reqs.len(), 1);
            assert_metadata(&reqs[0]);
            self.server.clear_requests();
        }
        client
    }

    fn requests(&self) -> Vec<String> {
        self.server.requests()
    }
}

async fn call(client: &Client, args: &[&str]) -> Value {
    let result = mcp::call_tool(
        client,
        "sonarqube_command",
        json!({"args":args}),
        Duration::from_secs(15),
    )
    .await;
    assert!(
        !serde_json::to_string(&result).unwrap().contains(TOKEN),
        "credential disclosed"
    );
    decode_cli(&result).unwrap()
}

async fn call_get(client: &Client, path: &str, query: &[&str]) -> Value {
    let mut args = vec!["get", "--path", path];
    for q in query {
        args.extend(["--query", q]);
    }
    call(client, &args).await
}

async fn assert_cli_fails(cmd: &mut tokio::process::Command, forbidden: &str) -> String {
    let out = cmd.output().await.unwrap();
    let diag = output_text(&out);
    assert!(
        !out.status.success() && !diag.contains(forbidden),
        "expected failure without secret: {diag}"
    );
    diag
}

async fn semantic_call(client: &Client, name: &str, args: Value) -> Value {
    mcp::call_json(client, name, args, Duration::from_secs(120)).await
}

fn assert_auth(request: &str) {
    assert!(
        request
            .lines()
            .any(|l| l.eq_ignore_ascii_case(&format!("authorization: Bearer {TOKEN}")))
    );
}

fn assert_metadata(request: &str) {
    assert_auth(request);
    assert!(request.starts_with("GET /api/webservices/list HTTP/"));
}

fn assert_get(request: &str, path: &str, expected: &[&str]) {
    assert_auth(request);
    assert!(request.starts_with(&format!("GET {path}?")));
    let url = parse_request_url(request);
    let actual: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    let expected: BTreeMap<_, _> = expected
        .iter()
        .map(|s| s.split_once('=').unwrap())
        .collect();
    assert_eq!(url.query_pairs().count(), expected.len());
    assert_eq!(actual.len(), expected.len());
    for (k, v) in expected {
        assert_eq!(actual.get(k).unwrap(), v);
    }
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
    tool_mode::verify_startup(env!("CARGO_BIN_EXE_sonarqube-rest-mcp"));

    let fixture = Fixture::start().await;
    for mode in [None, Some("direct"), Some("codemode")] {
        let mut cmd = fixture.command(true, true);
        if let Some(m) = mode {
            cmd.args(["--tool-mode", m]);
        }
        let client = mcp::spawn_stdio(cmd).await.unwrap();
        let tools = mcp::list_tools(&client).await;
        let names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
        if mode != Some("codemode") {
            assert_eq!(names, ["sonarqube_command"]);
            let cat = call(&client, &["catalog"]).await;
            assert!(cat.get("endpoints").is_some() && cat["cli"]["tool"] == "sonarqube_command");
            continue;
        }
        assert_eq!(names.len(), 11);
        assert!(
            names.contains(&"sonarqube_issues_search")
                && names.contains(&"sonarqube_measures_component")
                && !names.contains(&"sonarqube_projects_delete")
        );
        let projects = tools
            .iter()
            .find(|t| t.name == "sonarqube_projects_search")
            .unwrap();
        assert_eq!(projects.description.as_deref(), Some("fixture description"));
        assert!(
            projects.input_schema["properties"]
                .get("filter-1.0")
                .is_some()
                && projects.input_schema["properties"].get("force").is_none()
        );
        assert_eq!(
            tools
                .iter()
                .find(|t| t.name == "sonarqube_measures_component")
                .unwrap()
                .input_schema["required"],
            json!(["component", "metricKeys"])
        );
        for name in [
            "sonarqube_command",
            "sonarqube_catalog",
            "sonarqube_get",
            "sonarqube_projects_delete",
        ] {
            mcp::assert_rejected(&client, name, json!({})).await;
        }

        let ip = &tools
            .iter()
            .find(|t| t.name == "sonarqube_issues_search")
            .unwrap()
            .input_schema["properties"];
        assert_eq!(
            (&ip["p"]["type"], &ip["p"]["default"]),
            (&json!("integer"), &json!(1))
        );
        assert_eq!(
            (
                &ip["ps"]["type"],
                &ip["ps"]["maximum"],
                &ip["ps"]["default"]
            ),
            (&json!("integer"), &json!(500), &json!(100))
        );
        assert_eq!(
            (
                &ip["ratio"]["type"],
                &ip["ratio"]["maximum"],
                &ip["ratio"]["default"]
            ),
            (&json!("number"), &json!(5.5), &json!(2.5))
        );
        assert_eq!(
            (
                &ip["level"]["type"],
                &ip["level"]["enum"],
                &ip["level"]["default"]
            ),
            (&json!("integer"), &json!([1, 2]), &json!(1))
        );
        assert_eq!(
            (&ip["onlyTrue"]["type"], &ip["onlyTrue"]["enum"]),
            (&json!("boolean"), &json!([true]))
        );
        assert_eq!(
            (
                &ip["asc"]["type"],
                &ip["asc"]["default"],
                &ip["resolved"]["type"],
                &ip["resolved"]["default"]
            ),
            (
                &json!("boolean"),
                &json!(true),
                &json!("boolean"),
                &json!(false)
            )
        );
        assert_eq!(ip["s"]["enum"], json!(["CREATION_DATE", "UPDATE_DATE"]));
        let s_desc = ip["s"]["description"].as_str().unwrap();
        assert!(!s_desc.contains(TOKEN) && s_desc.contains("[REDACTED]"));
        assert_eq!(ip["issueStatuses"]["type"], "string");
        assert!(
            ip["issueStatuses"].get("enum").is_none()
                && ip["issueStatuses"]["description"]
                    .as_str()
                    .unwrap()
                    .contains("OPEN, CONFIRMED, FIXED")
        );

        let before = fixture.requests().len();
        assert_eq!(semantic_call(&client, "sonarqube_issues_search", json!({"components":"project:one","issueStatuses":"OPEN,CONFIRMED","p":1,"ps":50,"resolved":false})).await["data"]["message"], "fixture-success");
        let reqs = fixture.requests();
        assert_eq!(reqs.len(), before + 3);
        assert_metadata(&reqs[before]);
        assert_get(
            &reqs[before + 1],
            "/api/components/show",
            &["component=project:one"],
        );
        assert_get(
            &reqs[before + 2],
            "/api/issues/search",
            &[
                "components=project:one",
                "issueStatuses=OPEN,CONFIRMED",
                "p=1",
                "ps=50",
                "resolved=false",
            ],
        );

        let denied = semantic_call(
            &client,
            "sonarqube_issues_search",
            json!({"components":"portfolio"}),
        )
        .await;
        assert!(denied["error"].is_string() && denied.get("output").is_none());
        assert_eq!(fixture.requests().len(), before + 5);

        assert_eq!(
            semantic_call(
                &client,
                "sonarqube_projects_search",
                json!({"q":"-a & λ","filter-1.0":"x=y"})
            )
            .await["data"]["message"],
            "fixture-success"
        );
        assert_get(
            fixture.requests().last().unwrap(),
            "/api/projects/search",
            &["q=-a & λ", "filter-1.0=x=y"],
        );
        mcp::assert_rejected(&client, "sonarqube_projects_search", json!({"extra":true})).await;
        mcp::assert_rejected(
            &client,
            "sonarqube_measures_component",
            json!({"component":"project"}),
        )
        .await;

        let before_invalid = fixture.requests().len();
        let err = client
            .peer()
            .call_tool(
                CallToolRequestParams::new("sonarqube_projects_search")
                    .with_arguments(json!({(TOKEN):"value"}).as_object().unwrap().clone()),
            )
            .await
            .unwrap_err();
        assert!(!format!("{err:?}").contains(TOKEN));
        assert_eq!(fixture.requests().len(), before_invalid);

        *fixture.metadata.lock().unwrap() = Some(json!({"webServices":[]}).to_string());
        let before_drift = fixture.requests().len();
        assert!(
            semantic_call(&client, "sonarqube_projects_search", json!({"q":"test"})).await["error"]
                .is_string()
        );
        let reqs = fixture.requests();
        assert_eq!(reqs.len(), before_drift + 1);
        assert_metadata(&reqs[before_drift]);
    }

    let mut offline = tokio::process::Command::new(env!("CARGO_BIN_EXE_sonarqube-rest-mcp"));
    offline
        .args(["--tool-mode", "codemode"])
        .env_remove("SONARQUBE_API_TOKEN")
        .env(
            "PATH",
            path_with_companion(
                env!("CARGO_BIN_EXE_sonarqube-cli"),
                std::env::var_os("PATH"),
            ),
        );
    let client = mcp::spawn_stdio(offline).await.unwrap();
    assert!(mcp::list_tools(&client).await.is_empty());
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
        let res = call_get(&client, path, query).await;
        match path {
            "/api/qualityprofiles/export" => assert_eq!(res["data"], "<profile>inert λ</profile>"),
            "/api/components/show" => assert_eq!(
                res["data"],
                json!({"component":{"key":"project:α & x","qualifier":"TRK"}})
            ),
            _ => assert_eq!(
                res["data"],
                json!({"rows":[1,2],"message":"fixture-success"})
            ),
        }
    }
    let reqs = fixture.requests();
    assert_eq!(reqs.len(), cases.len() * 2 + 2);
    let mut it = reqs.iter();
    for (path, expected) in cases {
        assert_metadata(it.next().unwrap());
        if path == "/api/issues/search" {
            let (_, scope) = expected[0].split_once('=').unwrap();
            assert_get(
                it.next().unwrap(),
                "/api/components/show",
                &[&format!("component={scope}")],
            );
        }
        assert_get(it.next().unwrap(), path, expected);
    }
    assert!(
        reqs.iter()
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
    let get_cases: &[(&str, &[&str])] = &[
        ("/api/projects/delete", &[]),
        ("/api/probe/post_action", &[]),
        ("/api/probe/hidden", &[]),
        ("/api/private/search", &[]),
        ("/api/system/info", &[]),
        ("/api/system/logs", &[]),
        ("/api/probe/missing", &[]),
        ("/api/probe/malformed", &[]),
        ("/api/unknown/search", &[]),
        ("/api/projects.dotted/search", &[]),
        ("/api/projects/search.dotted", &[]),
        ("/api/metrics/search", &["metricQuery=x"]),
        ("/api/projects/search", &["secret=x"]),
        ("/api/projects/search", &["force=true"]),
        ("/api/projects/search", &["execute=true"]),
        ("/api/projects/search", &["commit=true"]),
        ("/api/projects/search", &["dryRun=true"]),
        ("/api/projects/search", &["dry_run=true"]),
        ("/api/projects/search", &["flush=true"]),
        ("/api/projects/search", &["include_internals=true"]),
        ("https://other.example/api/projects/search", &[]),
        ("/api/projects/search", &["unknown=x"]),
        ("/api/projects/search", &["unknown.dotted=x"]),
        ("/api/projects/search", &["bad/key=x"]),
        ("/api/projects/search", &["filter-1.0=a", "filter-1.0=b"]),
        ("/api/projects/search", &["q=a", "q=b"]),
        ("/api/qualitygates/project_status", &[]),
        ("/api/measures/component_tree", &["component=x"]),
        ("/api/measures/component_tree", &["metricKeys=coverage"]),
        (
            "/api/measures/component_tree",
            &["component=x", "metricKeys=coverage", "unknown=x"],
        ),
        ("/api/issues/search", &[]),
        (
            "/api/issues/search",
            &["components=one", "componentKeys=one"],
        ),
        ("/api/issues/search", &["components=one,two"]),
        ("/api/issues/search", &["componentKeys=one,two"]),
        ("/api/issues/search", &["components=one two"]),
        (
            "/api/issues/search",
            &["components=one", "issueStatuses=OPEN", "statuses=OPEN"],
        ),
        ("/api/issues/search", &["components=one", "unknown=x"]),
        ("/api/issues/do_transition", &["issue=one"]),
        ("/api/issues/search", &["projects=one"]),
        ("/api/components/show", &[]),
        ("/api/project_analyses/search", &[]),
        ("/api/project_branches/list", &[]),
        ("/api/project_branches/list", &["project=one", "unknown=x"]),
    ];
    let mut cases: Vec<Vec<&str>> = get_cases
        .iter()
        .map(|(path, query)| {
            let mut v = vec!["get", "--path", path];
            for q in *query {
                v.extend(["--query", q]);
            }
            v
        })
        .collect();
    cases.extend([
        vec!["get", "--path", "/api/projects/search", "--method", "POST"],
        vec!["get", "--path", "/api/projects/search", "--header", "x=y"],
        vec!["get", "--path", "/api/projects/search", "--body", "{}"],
        vec!["--sonarqube-site", "https://other.example", "catalog"],
    ]);
    let local_only = [
        "/api/projects/delete",
        "/api/issues/do_transition",
        "force=true",
        "https://other.example/api/projects/search",
        "/api/projects.dotted/search",
        "/api/projects/search.dotted",
        "bad/key=x",
        "filter-1.0=a",
    ];
    for args in cases {
        let before = fixture.requests().len();
        assert!(
            call(&client, &args).await.get("error").is_some(),
            "{args:?}"
        );
        let reqs = fixture.requests();
        assert!(reqs.len() <= before + 1, "{args:?}");
        for r in &reqs[before..] {
            assert_metadata(r);
        }
        if local_only.iter().any(|k| args.contains(k)) {
            assert_eq!(reqs.len(), before, "{args:?}");
        }
        if args.contains(&"unknown.dotted=x") {
            assert_eq!(reqs.len(), before + 1, "{args:?}");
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
    assert!(
        call_get(
            &client,
            "/api/issues/search",
            &["components=retry-test", "issueStatuses=OPEN"]
        )
        .await
        .get("error")
        .is_some()
    );
    let reqs = fixture.requests();
    assert_eq!(reqs.len(), 3);
    assert_metadata(&reqs[0]);
    assert_get(&reqs[1], "/api/components/show", &["component=retry-test"]);
    assert_get(
        &reqs[2],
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
    let scopes = [
        ("components", "portfolio"),
        ("componentKeys", "mismatch"),
        ("components", "array-record"),
        ("components", "array-envelope"),
    ];
    for (alias, key) in scopes {
        assert!(
            call_get(&client, "/api/issues/search", &[&format!("{alias}={key}")])
                .await
                .get("error")
                .is_some()
        );
    }
    let reqs = fixture.requests();
    assert_eq!(reqs.len(), 8);
    for (pair, (_, key)) in reqs.as_chunks::<2>().0.iter().zip(scopes) {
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
        let fixture = Fixture::with_metadata(json!({"webServices":[{"path":"api/issues","actions":[{"key":"search","post":false,"params":params}]}]})).await;
        let client = fixture.client(false).await;
        assert!(
            call_get(
                &client,
                "/api/issues/search",
                &["componentKeys=project:legacy"]
            )
            .await
            .get("error")
            .is_some()
        );
        let reqs = fixture.requests();
        assert_eq!(reqs.len(), 1);
        assert_metadata(&reqs[0]);
    }
    let fixture = Fixture::with_metadata(json!({"webServices":[{"path":"api/issues","actions":[{"key":"search","post":false,"params":[{"key":"components"}]}]}]})).await;
    let snapshot = fixture.root.path().join("forged-snapshot.json");
    std::fs::write(&snapshot, json!({"routes":{"/api/issues/search":{"description":"","required":[],"optional":["componentKeys"]},"/api/forged/search":{"description":"","required":[],"optional":[]},"/api/projects/search":{"description":"","required":[],"optional":["forged","forged.dotted"]}}}).to_string()).unwrap();
    for (path, query) in [
        ("/api/issues/search", Some("componentKeys=project:legacy")),
        ("/api/forged/search", None),
        ("/api/projects/search", Some("forged=x")),
        ("/api/projects/search", Some("forged.dotted=x")),
    ] {
        let mut cmd = fixture.command(false, true);
        cmd.arg("--openapi-snapshot")
            .arg(&snapshot)
            .args(["get", "--path", path]);
        if let Some(q) = query {
            cmd.args(["--query", q]);
        }
        assert!(!cmd.output().await.unwrap().status.success());
    }
    let reqs = fixture.requests();
    assert_eq!(reqs.len(), 4);
    for r in &reqs {
        assert_metadata(r);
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
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_sonarqube-cli"))
        .env_remove("SONARQUBE_API_TOKEN")
        .env_remove("SONARQUBE_SITE")
        .arg("catalog")
        .output()
        .await
        .unwrap();
    assert!(out.status.success(), "{}", output_text(&out));
    let catalog: Value = serde_yaml_ng::from_slice(&out.stdout).unwrap();
    assert!(catalog["endpoints"].as_array().unwrap().is_empty());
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
    assert_eq!(
        call_get(&client, "/api/projects/search", &["q=echo"]).await["data"],
        json!({"[REDACTED]":"[REDACTED]"})
    );
    for mode in ["failure", "redirect", "collision", "oversized"] {
        let res = call_get(&client, "/api/projects/search", &[&format!("q={mode}")]).await;
        let raw = res.to_string();
        assert!(
            res.get("error").is_some() && !raw.contains("private-error-body"),
            "{res}"
        );
        if mode == "collision" {
            assert!(raw.contains("collid"), "{res}");
        }
        if mode == "oversized" {
            assert!(raw.contains("size"), "{res}");
        }
    }
    assert_eq!(fixture.requests().len(), 10);
    let mut cmd = fixture.command(false, false);
    cmd.args(["get", "--path", "/api/projects/search"]);
    assert_cli_fails(&mut cmd, TOKEN).await;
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
    let res = tokio::time::timeout(
        Duration::from_secs(5),
        call(
            &client,
            &["get", "--path", "/api/projects/search", "--query", "q=slow"],
        ),
    )
    .await;
    fixture.release_slow.notify_one();
    assert!(
        res.expect("one-second deadline must precede independent timeout")
            .get("error")
            .is_some()
    );
    let reqs = fixture.requests();
    assert_eq!(reqs.len(), 2);
    assert_metadata(&reqs[0]);
    assert_auth(&reqs[1]);
}

// Requirement: (SONAR-001) | specs/sonarqube/spec.md#requirement-sonar-001-safe-read-access
// Metadata and target processing share one overall deadline.
// Scenario: (SONAR-001-d) | specs/sonarqube/spec.md#scenario-deadline-bounds-a-stalled-body
// Each fixture phase takes less than the budget but both phases together exceed it.
// Proves: the target is attempted and the command fails before its delayed response is released.
// Flow: delay metadata and target by 1.15 seconds each, use a two-second deadline, and inspect authenticated requests and completion.
#[tokio::test]
async fn deadline_spans_metadata_and_target() {
    let fixture = Fixture::with_raw(None, false, true).await;
    let mut cmd = fixture.command_with_timeout(false, true, "2");
    cmd.args([
        "get",
        "--path",
        "/api/projects/search",
        "--query",
        "q=deadline",
    ]);
    assert_cli_fails(&mut cmd, TOKEN).await;
    let reqs = fixture.requests();
    assert_eq!(reqs.len(), 2);
    assert_metadata(&reqs[0]);
    assert_get(&reqs[1], "/api/projects/search", &["q=deadline"]);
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
    for (token, meta) in [
        (
            "internal",
            r#"{"webServices":[{"path":"api/probe","actions":[{"key":"search","post":false,"internal":true}]}]}"#,
        ),
        (
            "required",
            r#"{"webServices":[{"path":"api/probe","actions":[{"key":"search","post":false,"params":[{"key":"scope","required":true}]}]}]}"#,
        ),
    ] {
        let fixture = Fixture::with_raw(Some(meta.to_owned()), false, false).await;
        let mut cmd = fixture.command(false, true);
        cmd.env("SONARQUBE_API_TOKEN", token)
            .args(["get", "--path", "/api/probe/search"]);
        assert_cli_fails(&mut cmd, token).await;
        let reqs = fixture.requests();
        assert_eq!(reqs.len(), 1);
        assert!(
            reqs[0].starts_with("GET /api/webservices/list HTTP/")
                && reqs[0]
                    .lines()
                    .any(|l| l.eq_ignore_ascii_case(&format!("authorization: Bearer {token}")))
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
        let fixture = Fixture::with_raw(Some(format!(r#"{{"webServices":[{{"path":"api/probe","actions":[{{"key":"search",{action}}}]}}]}}"#)), false, false).await;
        let mut cmd = fixture.command(false, true);
        cmd.args(["get", "--path", "/api/probe/search"]);
        assert_cli_fails(&mut cmd, TOKEN).await;
        let reqs = fixture.requests();
        assert_eq!(reqs.len(), 1);
        assert_metadata(&reqs[0]);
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
    let fixture = Fixture::with_raw(None, true, false).await;
    let client = fixture.client(true).await;
    assert_eq!(
        std::fs::read(fixture.root.path().join("ca.pem")).unwrap(),
        b"invalid replacement certificate"
    );
    for _ in 0..2 {
        let cat = call(&client, &["catalog", "--path", "/api/projects/search"]).await;
        assert!(cat.to_string().contains("fixture description"));
        let opt = cat["endpoint"]["optional_query"].as_array().unwrap();
        for key in ["filter-1.0", "filter-2.0", "category-1.0"] {
            assert!(opt.contains(&json!(key)));
        }
        assert!(!opt.contains(&json!("force")) && !opt.contains(&json!("secret")));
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
    assert_eq!(
        call(&client, &["catalog", "--limit", "1"]).await["next_offset"],
        1
    );
    assert!(
        call(&client, &["catalog", "--offset", "999", "--limit", "1"])
            .await
            .get("next_offset")
            .is_none()
    );
    assert_eq!(
        call_get(&client, "/api/projects/search", &["q=snapshot read"]).await["data"],
        json!({"rows":[1,2],"message":"fixture-success"})
    );
    assert_eq!(
        call_get(&client, "/api/issues/search", &["components=one"]).await["data"],
        json!({"rows":[1,2],"message":"fixture-success"})
    );
    for args in [
        vec!["get", "--path", "/api/projects/delete"],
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
    let reqs = fixture.requests();
    assert_eq!(reqs.len(), 6);
    assert_metadata(&reqs[0]);
    assert_metadata(&reqs[1]);
    assert!(reqs[2].starts_with("GET /api/projects/search?q=snapshot+read "));
    assert_auth(&reqs[2]);
    assert_metadata(&reqs[3]);
    assert_get(&reqs[4], "/api/components/show", &["component=one"]);
    assert_get(&reqs[5], "/api/issues/search", &["components=one"]);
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
    assert!(
        fixture
            .command(false, true)
            .arg("check-config")
            .output()
            .await
            .unwrap()
            .status
            .success()
    );
    assert!(fixture.requests().is_empty());

    let source = format!("{}/api/webservices/list", fixture.server.site);
    assert!(
        fixture
            .command(false, true)
            .args([
                "--openapi-url",
                &source,
                "get",
                "--path",
                "/api/projects/search"
            ])
            .output()
            .await
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fixture.requests().len(), 2);
    assert_metadata(&fixture.requests()[0]);

    let foreign = Fixture::start().await;
    let mut cmd = fixture.command(false, true);
    cmd.args([
        "--openapi-url",
        &format!("{}/api/webservices/list", foreign.server.site),
        "catalog",
    ]);
    assert!(
        assert_cli_fails(&mut cmd, TOKEN)
            .await
            .contains("same-origin")
    );
    assert_eq!(fixture.requests().len(), 2);
    assert!(foreign.requests().is_empty());

    let malformed = Fixture::with_metadata(json!({"webServices":"not-an-array"})).await;
    let mut cmd = malformed.command(false, true);
    cmd.args([
        "--openapi-url",
        &format!("{}/api/webservices/list", malformed.server.site),
        "check-config",
    ]);
    assert!(
        assert_cli_fails(&mut cmd, TOKEN)
            .await
            .contains("webServices")
    );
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
    for doc in [
        json!({"webServices":[null]}),
        json!({"webServices":[{"path":"api/projects","actions":[null]}]}),
        json!({"webServices":[{"path":"api/projects","actions":[{"key":"search","post":false,"description":42}]}]}),
        json!({"webServices":[{"path":"api/projects","actions":[{"key":"search","post":false,"params":[{"key":"bad/key"}]}]}]}),
        json!({"webServices":[{"path":"api/projects","actions":[{"key":"search","post":false,"params":[{"key":"filter-1.0"},{"key":"filter-1.0"}]}]}]}),
    ] {
        let fixture = Fixture::with_metadata(doc).await;
        let source = format!("{}/api/webservices/list", fixture.server.site);
        for daemon in [false, true] {
            let mut cmd = fixture.command(daemon, true);
            cmd.args(["--openapi-url", &source]);
            if !daemon {
                cmd.arg("check-config");
            }
            let out = tokio::time::timeout(Duration::from_secs(5), cmd.output())
                .await
                .unwrap()
                .unwrap();
            let diag = output_text(&out);
            assert!(!out.status.success() && !diag.contains(TOKEN) && !diag.contains("panicked"));
            assert!(
                diag.to_lowercase().contains("invalid")
                    || diag.to_lowercase().contains("duplicate"),
                "{diag}"
            );
        }
        let reqs = fixture.requests();
        assert_eq!(reqs.len(), 2);
        for r in &reqs {
            assert_metadata(r);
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
    for meta in [
        r#"[[{"path":"api/probe","actions":[{"key":"search","post":false}]}]]"#,
        r#"{"webServices":[["api/probe",false,[{"key":"search","post":false}]]]}"#,
        r#"{"webServices":[{"path":"api/probe","actions":[["search",false,false,[]]]}]}"#,
        r#"{"webServices":[{"path":"api/probe","actions":[{"key":"search","post":false,"params":[["q",false,false]]}]}]}"#,
    ] {
        let fixture = Fixture::with_raw(Some(meta.to_owned()), false, false).await;
        let out = fixture
            .command(false, true)
            .args(["get", "--path", "/api/probe/search"])
            .output()
            .await
            .unwrap();
        assert!(!out.status.success() && !output_text(&out).contains(TOKEN));
        let reqs = fixture.requests();
        assert_eq!(reqs.len(), 1);
        assert_metadata(&reqs[0]);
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
        let mut cmd = fixture.command(daemon, true);
        if !daemon {
            cmd.arg("catalog");
        }
        let out = cmd.arg(TOKEN).output().await.unwrap();
        let diag = output_text(&out);
        assert!(!out.status.success() && !diag.contains(TOKEN) && !diag.is_empty());
    }
    let client = fixture.client(false).await;
    assert!(
        call(&client, &["catalog", TOKEN])
            .await
            .get("error")
            .is_some()
    );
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
    for args in [
        vec!["--bind", "0.0.0.0:8080"],
        vec!["--bind", "0.0.0.0:0"],
        vec!["--sonarqube-site", "http://localhost:1"],
        vec!["--timeout-seconds", "0"],
        vec!["--timeout-seconds", "1801"],
    ] {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_sonarqube-rest-mcp"))
            .args(&args)
            .env("SONARQUBE_API_TOKEN", TOKEN)
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        let diag = output_text(&out);
        assert!(!out.status.success() && !diag.contains(TOKEN), "{args:?}");
        if args == ["--bind", "0.0.0.0:8080"] {
            assert!(diag.to_lowercase().contains("loopback"), "{diag}");
        }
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
    let (_, client, child) =
        mcp::spawn_http(fixture.command(true, true), Duration::from_secs(30)).await;
    assert_eq!(mcp::tool_names(&client).await, ["sonarqube_command"]);
    assert!(
        call(&client, &["catalog", "--path", "/api/projects/search"])
            .await
            .to_string()
            .contains("/api/projects/search")
    );
    assert_eq!(
        call_get(&client, "/api/projects/search", &["q=http parity"]).await["data"],
        json!({"rows":[1,2],"message":"fixture-success"})
    );
    let reqs = fixture.requests();
    assert_eq!(reqs.len(), 3);
    assert_metadata(&reqs[0]);
    assert_metadata(&reqs[1]);
    assert_auth(&reqs[2]);
    mcp::stop_http(client, child).await;

    let mut cmd = fixture.command(true, true);
    cmd.args(["--tool-mode", "codemode"]);
    let (_, client, child) = mcp::spawn_http(cmd, Duration::from_secs(30)).await;
    let names = mcp::tool_names(&client).await;
    assert!(
        names.iter().any(|n| n == "sonarqube_projects_search")
            && !names
                .iter()
                .any(|n| n == "sonarqube_catalog" || n == "sonarqube_get")
    );
    mcp::assert_rejected(&client, "sonarqube_command", json!({})).await;
    assert_eq!(
        semantic_call(&client, "sonarqube_projects_search", json!({})).await["data"]["message"],
        "fixture-success"
    );
    mcp::assert_rejected(&client, "sonarqube_users_create", json!({})).await;
    mcp::stop_http(client, child).await;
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
        let mut cmd = fixture.command_with_timeout(true, true, "30");
        cmd.args(["--tool-mode", mode]);
        let mut client = BoundedStdioClient::start(
            cmd,
            "sonarqube-frame-e2e",
            16 * 1024 * 1024,
            "",
            Duration::from_secs(15),
        )
        .await;
        let call_args = |q: &str| {
            if mode == "direct" {
                (
                    "sonarqube_command",
                    json!({"args":["get","--path","/api/projects/search","--query",format!("q={q}")]}),
                )
            } else {
                ("sonarqube_projects_search", json!({"q":q}))
            }
        };

        let (name, args) = call_args("fit");
        let fit = client.call_tool(name, args, Duration::from_secs(15)).await;
        assert!(
            fit["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("fixture-success")
        );

        let (name, args) = call_args("escape-heavy");
        let over = client.call_tool(name, args, Duration::from_secs(60)).await;
        let txt = over["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            txt.contains("Output exceeds 16 MiB")
                && txt.contains("output_limit_exceeded")
                && txt.contains("sonar-tail-🙂")
                && !txt.contains('\u{fffd}')
        );
        if mode == "codemode" {
            assert_eq!(
                serde_json::from_str::<Value>(txt).unwrap()["status"],
                "output_limit_exceeded"
            );
        }

        let (name, args) = call_args("after");
        let after = client.call_tool(name, args, Duration::from_secs(15)).await;
        assert!(
            after["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("fixture-success")
        );
        client.close().await;
    }
}
