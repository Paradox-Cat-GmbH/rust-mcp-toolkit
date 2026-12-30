//! Production binary/MCP/local HTTPS boundary. No live sites or real credentials.

use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tempfile::TempDir;
use test_support::{
    mcp::{self, Client},
    process::path_with_companion,
    responses::{cli_arguments, decode_cli, single_text},
    tls_mock::{
        MockAction, MockHttpResponse, TlsMockServer, generate_tls_bundle_with_sans,
        parse_request_url, query_param, stalled_json_action, truncated_json_action,
    },
    tool_mode,
};

const TIMEOUT: Duration = Duration::from_secs(120);

fn command() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_zuul-rest-mcp"));
    cmd.env_remove("ZUUL_API_TOKEN")
        .env_remove("GERRIT_USERNAME")
        .env_remove("GERRIT_HTTP_PASSWORD")
        .env(
            "PATH",
            path_with_companion(env!("CARGO_BIN_EXE_zuul-cli"), std::env::var_os("PATH")),
        )
        .kill_on_drop(true);
    cmd
}

async fn call(client: &Client, tool: &str, args: Value) -> Value {
    let resp = mcp::call_tool(client, "zuul_command", cli_arguments(tool, args), TIMEOUT).await;
    let text = single_text(&resp);
    assert!(!text.contains("fixture-secret") && !text.starts_with('{'));
    decode_cli(&resp).unwrap()
}

async fn get(client: &Client, args: Value) -> Value {
    call(client, "zuul_get", args).await
}

async fn get_job(client: &Client, job: &str) -> Value {
    get(
        client,
        json!({"path":"/api/tenant/example/builds","query":{"job_name":job}}),
    )
    .await
}

async fn cat(client: &Client, args: Value) -> Value {
    call(client, "zuul_catalog", args).await
}

async fn code_call(client: &Client, tool: &str, args: Value) -> Value {
    mcp::call_json(client, tool, args, TIMEOUT).await
}

struct Fixture {
    root: TempDir,
    server: TlsMockServer,
    foreign: TlsMockServer,
}

impl Fixture {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let tls = generate_tls_bundle_with_sans(root.path().join("ca.pem"), &["localhost"]);
        let foreign = TlsMockServer::start_sync(tls.acceptor.clone(), |_| {
            MockAction::Respond(MockHttpResponse::text("200 OK", "application/json", "{}"))
        })
        .await;
        let redirect = format!("{}/capture", foreign.site);
        let server = TlsMockServer::start_sync(tls.acceptor, move |req| {
            let url = req.url();
            let mode = url.query_pairs().find(|(k, _)| k == "job_name").map(|(_, v)| v.into_owned()).unwrap_or_default();
            match mode.as_str() {
                "redirect" => MockAction::Respond(MockHttpResponse::redirect(&redirect)),
                "failure" => MockAction::Respond(MockHttpResponse::text("403 Forbidden", "application/json", r#"{"message":"fixture-secret private-data"}"#)),
                "html" => MockAction::Respond(MockHttpResponse::text("200 OK", "text/html", "<html>login</html>")),
                "binary" => MockAction::Respond(MockHttpResponse::bytes("200 OK", "application/octet-stream", vec![0, 255])),
                "malformed" => MockAction::Respond(MockHttpResponse::text("200 OK", "application/json", "{fixture-secret")),
                "escaped" => MockAction::Respond(MockHttpResponse::text("200 OK", "application/json", r#"{"fixture\u002dsecret":["fixture\u002dsecret"]}"#)),
                "key-collision" => MockAction::Respond(MockHttpResponse::text("200 OK", "application/json", r#"{"redactionProbe":{"prefix-fixture-secret-suffix":"collision-private-value","prefix-[REDACTED]-suffix":"existing-redacted-value"},"safe":"success-only-data"}"#)),
                "large" => MockAction::Respond(MockHttpResponse::json("200 OK", &json!({"text":"λ🙂\n".repeat(100_000),"rows":(0..300).collect::<Vec<_>>()}))),
                "slow" => stalled_json_action(),
                "truncated" => truncated_json_action(),
                _ => MockAction::Respond(MockHttpResponse::json("200 OK", &json!({"rows":[{"uuid":"abc"},{"uuid":"def"}],"token":"fixture-secret","log_url":redirect}))),
            }
        })
        .await;
        Self {
            root,
            server,
            foreign,
        }
    }

    fn command(&self, token: bool, ca: bool, timeout: u64) -> tokio::process::Command {
        let mut cmd = command();
        cmd.args([
            "--zuul-site",
            &self.server.site,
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
        mcp::spawn_stdio(self.command(true, true, 1)).await.unwrap()
    }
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
    tool_mode::verify_startup(env!("CARGO_BIN_EXE_zuul-rest-mcp"));

    for mode in [None, Some("direct")] {
        let mut cmd = command();
        if let Some(m) = mode {
            cmd.args(["--tool-mode", m]);
        }
        let mut c = mcp::spawn_stdio(cmd).await.unwrap();
        assert_eq!(mcp::tool_names(&c).await, ["zuul_command"]);
        assert_eq!(cat(&c, json!({})).await["cli"]["tool"], "zuul_command");
        c.close().await.unwrap();
    }

    let f = Fixture::start().await;
    let mut cmd = f.command(true, true, 1);
    cmd.args(["--tool-mode", "codemode"]);
    let mut c = mcp::spawn_stdio(cmd).await.unwrap();
    let tools = mcp::list_tools(&c).await;
    assert_eq!(tools.len(), 10);
    assert!(tools.iter().any(|t| t.name == "zuul_tenant_builds"));
    for name in ["zuul_command", "zuul_catalog", "zuul_get"] {
        mcp::assert_rejected(&c, name, json!({})).await;
    }
    let props = &tools
        .iter()
        .find(|t| t.name == "zuul_tenant_builds")
        .unwrap()
        .input_schema["properties"];
    assert_eq!(
        (
            &props["limit"]["type"],
            &props["limit"]["minimum"],
            &props["limit"]["maximum"],
            &props["skip"]["type"]
        ),
        (&json!("integer"), &json!(1), &json!(200), &json!("integer"))
    );
    for flag in ["complete", "final", "held", "voting"] {
        assert_eq!(props[flag]["type"], "boolean", "{flag}");
    }
    assert!(props["tenant"]["description"].is_string());

    assert!(code_call(&c, "zuul_tenant_builds", json!({"tenant":"example","job_name":"-a=b","limit":2,"skip":0,"complete":true,"voting":false})).await["data"].is_object());
    let qp: BTreeMap<_, _> = parse_request_url(&f.server.requests()[0])
        .query_pairs()
        .into_owned()
        .collect();
    assert_eq!(
        (
            qp["job_name"].as_str(),
            qp["limit"].as_str(),
            qp["complete"].as_str(),
            qp["voting"].as_str()
        ),
        ("-a=b", "2", "true", "false")
    );
    assert!(
        code_call(
            &c,
            "zuul_tenant_project_by_project",
            json!({"tenant":"example","project":"org/repo"})
        )
        .await["data"]
            .is_object()
    );
    assert!(f.server.requests()[1].contains("/api/tenant/example/project/org/repo"));
    assert!(
        code_call(
            &c,
            "zuul_tenant_project_by_project",
            json!({"tenant":"example","project":"org/promote"})
        )
        .await["error"]
            .is_string()
    );
    for args in [json!({"unknown":"x"}), json!({"x=y":"z"})] {
        mcp::assert_rejected(&c, "zuul_tenants", args).await;
    }
    assert_eq!(f.server.requests().len(), 2);
    c.close().await.unwrap();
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
    for ep in call(&c, "zuul_catalog", json!({"limit":50})).await["endpoints"]
        .as_array()
        .unwrap()
    {
        let example =
            call(&c, "zuul_catalog", json!({"path":ep["path"]})).await["endpoint"]["example"]
                .clone();
        let res = call(&c, "zuul_get", example).await;
        assert_eq!(res["data"]["rows"].as_array().unwrap().len(), 2);
        assert_eq!(res["data"]["token"], "[REDACTED]");
    }
    let project = "org/repo λ + & % # / ?";
    assert!(call(&c, "zuul_get", json!({"path":"/api/tenant/example/builds","query":{"project":project,"limit":"2","skip":"1"}})).await["data"].is_object());
    let reqs = f.server.requests();
    assert_eq!(reqs.len(), 11);
    assert!(f.foreign.requests().is_empty());
    for r in &reqs {
        let lower = r.to_ascii_lowercase();
        assert!(
            r.starts_with("GET /api/")
                && lower.contains("authorization: bearer fixture-secret\r\n")
                && lower.contains("accept: application/json\r\n")
                && !r.contains("/capture")
        );
    }
    assert_eq!(query_param(reqs.last().unwrap(), "project"), project);
    assert!(
        reqs.iter()
            .any(|r| r.starts_with("GET /api/tenant/example/project/org/repo "))
    );
    c.close().await.unwrap();

    let mut anon = mcp::spawn_stdio(f.command(false, true, 2)).await.unwrap();
    assert_eq!(
        get_job(&anon, "large").await["data"]["rows"]
            .as_array()
            .unwrap()
            .len(),
        300
    );
    assert!(
        !f.server
            .requests()
            .last()
            .unwrap()
            .to_ascii_lowercase()
            .contains("authorization:")
    );
    anon.close().await.unwrap();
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
        let err = call(&c, "zuul_get", args).await["error"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            err.contains("unexpected argument")
                && !err.to_ascii_lowercase().contains("unknown tool"),
            "{err}"
        );
    }
    assert!(f.server.requests().is_empty());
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
        let res = get_job(&c, mode).await;
        let msg = res["error"].as_str().unwrap();
        assert!(
            msg.contains(expected) || (mode == "slow" && msg.contains("deadline")),
            "{mode}: {res}"
        );
        assert!(
            !msg.contains("private-data") && !msg.contains("Location") && res.get("data").is_none()
        );
        if mode == "key-collision" {
            let raw = res.to_string();
            for forbidden in [
                "prefix-",
                "collision-private-value",
                "existing-redacted-value",
                "success-only-data",
            ] {
                assert!(!raw.contains(forbidden));
            }
        }
    }
    assert_eq!(
        get_job(&c, "escaped").await["data"]["[REDACTED]"][0],
        "[REDACTED]"
    );
    assert_eq!(f.server.requests().len(), 9);
    assert!(f.foreign.requests().is_empty());

    let mut wrong = command();
    wrong
        .args([
            "--zuul-site",
            &f.server.site.replace("localhost", "127.0.0.1"),
            "--zuul-ca-cert",
        ])
        .arg(f.root.path().join("ca.pem"))
        .args(["--timeout-seconds", "1"])
        .env("ZUUL_API_TOKEN", "fixture-secret");
    for cmd in [f.command(true, false, 1), wrong] {
        let mut bad = mcp::spawn_stdio(cmd).await.unwrap();
        assert!(
            call(&bad, "zuul_get", json!({"path":"/api/tenants"})).await["error"]
                .as_str()
                .unwrap()
                .contains("TLS")
        );
        bad.close().await.unwrap();
    }
    assert_eq!(f.server.requests().len(), 9);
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
    let mut c = mcp::spawn_stdio(command()).await.unwrap();
    assert_eq!(mcp::tool_names(&c).await, ["zuul_command"]);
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

    let (mut paths, mut offset) = (Vec::new(), 0u64);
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
        let d = call(&c, "zuul_catalog", json!({"path":path})).await;
        assert_eq!(d["source"], overview["source"]);
        assert_eq!(d["endpoint"]["method"], "GET");
        assert!(
            d["endpoint"]["query_parameters"].is_array()
                && d["endpoint"]["example"]["path"].is_string()
        );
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
    let result = get_job(&c, "large").await;
    assert_eq!(result["data"]["text"], "λ🙂\n".repeat(100_000));
    assert_eq!(result["data"]["rows"].as_array().unwrap().len(), 300);
    assert_eq!(f.server.requests().len(), 1);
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
        assert!(
            !out.status.success()
                && !String::from_utf8_lossy(&out.stderr).contains("fixture-secret")
        );
    }
    for token in ["", "fixture-secret\n", "not a token"] {
        let out = command()
            .args(["--zuul-site", "https://localhost"])
            .env("ZUUL_API_TOKEN", token)
            .output()
            .await
            .unwrap();
        assert!(
            !out.status.success()
                && !String::from_utf8_lossy(&out.stderr).contains("fixture-secret")
        );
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
            &format!("{}{prefix}", f.server.site),
            "--zuul-ca-cert",
        ])
        .arg(f.root.path().join("ca.pem"))
        .env("ZUUL_API_TOKEN", "fixture-secret");
        let mut c = mcp::spawn_stdio(cmd).await.unwrap();
        let page = call(&c, "zuul_catalog", json!({"limit":50})).await;
        let start = f.server.requests().len();
        for ep in page["endpoints"].as_array().unwrap() {
            let example =
                call(&c, "zuul_catalog", json!({"path":ep["path"]})).await["endpoint"]["example"]
                    .clone();
            assert!(call(&c, "zuul_get", example.clone()).await["data"].is_object());
            let req = f.server.requests().last().unwrap().clone();
            assert_eq!(
                parse_request_url(&req).path(),
                format!(
                    "{}{}",
                    prefix.trim_end_matches('/'),
                    example["path"].as_str().unwrap()
                )
            );
            assert!(
                req.starts_with("GET ")
                    && req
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
        assert_eq!(f.server.requests().len() - start, 10);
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
    let (mut a, b, child) =
        mcp::spawn_http_pair(f.command(true, true, 2), Duration::from_secs(30)).await;
    assert_eq!(mcp::tool_names(&a).await.len(), 1);
    assert_eq!(mcp::tool_names(&b).await.len(), 1);
    assert!(get(&a, json!({"path":"/api/tenants"})).await["data"].is_object());
    a.close().await.unwrap();
    assert_eq!(cat(&b, json!({})).await["endpoint_count"], 10);
    assert_eq!(f.server.requests().len(), 1);
    mcp::stop_http(b, child).await;

    let mut cmd = f.command(true, true, 1);
    cmd.args(["--tool-mode", "codemode"]);
    let (_, c, child) = mcp::spawn_http(cmd, Duration::from_secs(30)).await;
    let names = mcp::tool_names(&c).await;
    assert_eq!(names.len(), 10);
    assert!(names.iter().any(|n| n == "zuul_tenants"));
    for name in [
        "zuul_command",
        "zuul_catalog",
        "zuul_get",
        "zuul_tenant_promote",
    ] {
        mcp::assert_rejected(&c, name, json!({})).await;
    }
    assert!(code_call(&c, "zuul_tenants", json!({})).await["data"].is_object());
    assert!(
        code_call(
            &c,
            "zuul_tenant_project_by_project",
            json!({"tenant":"example","project":"org/promote"})
        )
        .await["error"]
            .is_string()
    );
    mcp::stop_http(c, child).await;
}
