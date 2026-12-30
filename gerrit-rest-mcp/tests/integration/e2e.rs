//! Only production MCP binaries and loopback HTTPS fixtures with synthetic credentials.

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::time::Duration;
use tempfile::TempDir;
use test_support::{
    mcp::{self, Client},
    process::path_with_companion,
    responses::{cli_arguments, decode_cli, single_text},
    tls_mock::{
        MockAction, MockHttpResponse, TlsMockServer, generate_tls_bundle_with_sans, query_param,
        stalled_json_action, truncated_json_action,
    },
    tool_mode,
};

const USER: &str = "fixture-reader";
const PASSWORD: &str = "fixture-password+/=";
const TIMEOUT: Duration = Duration::from_secs(120);

fn command() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_gerrit-rest-mcp"));
    cmd.env_remove("GERRIT_USERNAME")
        .env_remove("GERRIT_HTTP_PASSWORD")
        .env_remove("ZUUL_API_TOKEN")
        .env(
            "PATH",
            path_with_companion(env!("CARGO_BIN_EXE_gerrit-cli"), std::env::var_os("PATH")),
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

async fn call(client: &Client, tool: &str, args: Value) -> Value {
    let resp = mcp::call_tool(client, "gerrit_command", cli_arguments(tool, args), TIMEOUT).await;
    let text = single_text(&resp);
    assert_secret_free(text);
    assert!(!text.starts_with('{'));
    decode_cli(&resp).unwrap()
}

async fn get(client: &Client, args: Value) -> Value {
    call(client, "gerrit_get", args).await
}

async fn cat(client: &Client, args: Value) -> Value {
    call(client, "gerrit_catalog", args).await
}

async fn code_call(client: &Client, tool: &str, args: Value) -> Value {
    mcp::call_json(client, tool, args, TIMEOUT).await
}

fn decode_path_segment(request: &str, index: usize) -> String {
    let seg = request
        .split_whitespace()
        .nth(1)
        .unwrap()
        .split('/')
        .nth(index)
        .unwrap();
    reqwest::Url::parse(&format!("https://localhost/?id={seg}"))
        .unwrap()
        .query_pairs()
        .next()
        .unwrap()
        .1
        .into_owned()
}

fn search(mode: &str) -> Value {
    json!({"path":"/changes/","query":{"q":mode,"n":"2","S":"0"}})
}

fn assert_basic_auth(request: &str, user: &str, password: &str) {
    let headers: Vec<_> = request
        .lines()
        .filter_map(|l| l.split_once(':'))
        .filter(|(n, _)| n.eq_ignore_ascii_case("authorization"))
        .collect();
    assert_eq!(headers.len(), 1);
    let (scheme, token) = headers[0].1.trim().split_once(' ').unwrap();
    assert!(scheme.eq_ignore_ascii_case("Basic"));
    assert_eq!(token, STANDARD.encode(format!("{user}:{password}")));
}

struct Fixture {
    root: TempDir,
    server: TlsMockServer,
    foreign: TlsMockServer,
    user: String,
    password: String,
}

impl Fixture {
    async fn start() -> Self {
        Self::with_credentials(USER, PASSWORD).await
    }

    async fn with_credentials(user: &str, password: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let tls = generate_tls_bundle_with_sans(root.path().join("ca.pem"), &["localhost"]);
        let foreign = TlsMockServer::start_sync(tls.acceptor.clone(), |_| {
            MockAction::Respond(MockHttpResponse::text("200 OK", "application/json", "{}"))
        })
        .await;
        let redirect = format!("{}/capture", foreign.site);
        let encoded = STANDARD.encode(format!("{user}:{password}"));
        let server = TlsMockServer::start_sync(tls.acceptor, move |req| {
            let url = req.url();
            let mode = url.query_pairs().find(|(k, _)| k == "q").map(|(_, v)| v.into_owned()).unwrap_or_default();
            if mode == "slow" {
                return stalled_json_action();
            }
            if mode == "truncated" {
                return truncated_json_action();
            }
            let (mut status, mut kind, mut extra) = ("200 OK", "application/json; charset=UTF-8", String::new());
            let mut body = match mode.as_str() {
                "redirect" => { status = "302 Found"; extra = format!("Location: {redirect}\r\n"); Vec::new() }
                "failure" => { status = "403 Forbidden"; format!("{PASSWORD} private-data").into_bytes() }
                "html" => { kind = "text/html"; b"<html>login</html>".to_vec() }
                "binary" => { kind = "application/octet-stream"; vec![0, 255] }
                "malformed" => format!("{{{PASSWORD}").into_bytes(),
                "bad-xssi" => b")]}'not-a-line\n{}".to_vec(),
                "escaped" => format!(r#"{{"fixture\u002dreader":["fixture\u002dpassword+\/=", "{encoded}", "Basic {encoded}", "{USER}:{PASSWORD}"]}}"#).into_bytes(),
                "collision" => serde_json::to_vec(&json!({USER:1,"[REDACTED]":2})).unwrap(),
                "pagination" => serde_json::to_vec(&json!([{"_number":123,"_more_changes":true}])).unwrap(),
                "large" => serde_json::to_vec(&json!({"text":"λ🙂\n".repeat(100_000),"rows":(0..300).collect::<Vec<_>>()})).unwrap(),
                _ if url.path().ends_with("/config/server/version") => serde_json::to_vec("3.13.0-fixture").unwrap(),
                _ => serde_json::to_vec(&json!({"rows":[1,2],"username":USER,"password":PASSWORD,"authorization":format!("Basic {encoded}"),"url":redirect})).unwrap(),
            };
            if !matches!(mode.as_str(), "bad-xssi" | "plain") {
                let mut prefixed = if mode == "crlf" { b")]}'\r\n".to_vec() } else { b")]}'\n".to_vec() };
                prefixed.append(&mut body);
                body = prefixed;
            }
            MockAction::Respond(MockHttpResponse::bytes(status, kind, body).with_headers(extra))
        })
        .await;
        Self {
            root,
            server,
            foreign,
            user: user.to_owned(),
            password: password.to_owned(),
        }
    }

    fn command(&self, ca: bool, timeout: u64) -> tokio::process::Command {
        let mut cmd = command();
        cmd.args([
            "--gerrit-site",
            &self.server.site,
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
        mcp::spawn_stdio(self.command(true, 1)).await.unwrap()
    }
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
    tool_mode::verify_startup(env!("CARGO_BIN_EXE_gerrit-rest-mcp"));

    for mode in [None, Some("direct")] {
        let mut cmd = command();
        if let Some(m) = mode {
            cmd.args(["--tool-mode", m]);
        }
        let mut c = mcp::spawn_stdio(cmd).await.unwrap();
        assert_eq!(mcp::tool_names(&c).await, ["gerrit_command"]);
        assert_eq!(cat(&c, json!({})).await["cli"]["tool"], "gerrit_command");
        c.close().await.unwrap();
    }

    let f = Fixture::start().await;
    let mut cmd = f.command(true, 1);
    cmd.args(["--tool-mode", "codemode"]);
    let mut c = mcp::spawn_stdio(cmd).await.unwrap();
    let tools = mcp::list_tools(&c).await;
    assert_eq!(tools.len(), 9);
    assert!(tools.iter().any(|t| t.name == "gerrit_changes"));
    for name in ["gerrit_command", "gerrit_catalog", "gerrit_get"] {
        mcp::assert_rejected(&c, name, json!({})).await;
    }

    let changes = &tools
        .iter()
        .find(|t| t.name == "gerrit_changes")
        .unwrap()
        .input_schema;
    assert_eq!(changes["required"], json!(["q"]));
    let cp = &changes["properties"];
    assert_eq!(
        (
            &cp["n"]["type"],
            &cp["n"]["minimum"],
            &cp["n"]["maximum"],
            &cp["n"]["default"]
        ),
        (&json!("integer"), &json!(1), &json!(200), &json!(25))
    );
    assert_eq!(
        (
            &cp["S"]["type"],
            &cp["S"]["minimum"],
            &cp["S"]["maximum"],
            &cp["S"]["default"]
        ),
        (&json!("integer"), &json!(0), &json!(u32::MAX), &json!(0))
    );
    assert!(cp["n"]["description"].is_string() && cp["q"]["description"].is_string());

    let diff = &tools
        .iter()
        .find(|t| t.name == "gerrit_changes_revisions_files_diff")
        .unwrap()
        .input_schema["properties"];
    assert_eq!(
        diff["whitespace"]["enum"],
        json!([
            "IGNORE_NONE",
            "IGNORE_TRAILING",
            "IGNORE_LEADING_AND_TRAILING",
            "IGNORE_ALL"
        ])
    );
    assert_eq!(
        (
            &diff["base"]["type"],
            &diff["base"]["minimum"],
            &diff["parent"]["type"]
        ),
        (&json!("integer"), &json!(1), &json!("integer"))
    );
    for k in ["change_id", "revision_id", "file_id"] {
        assert!(diff[k]["description"].is_string());
    }

    assert!(
        code_call(
            &c,
            "gerrit_projects_branches",
            json!({"project_name":"org/repo","n":2,"S":0})
        )
        .await["data"]
            .is_object()
    );
    assert!(f.server.requests()[0].contains("/a/projects/org%2Frepo/branches/"));
    assert!(
        code_call(&c, "gerrit_changes", json!({"q":"-a=b","n":2.0,"S":0})).await["data"]
            .is_object()
    );
    assert_eq!(query_param(&f.server.requests()[1], "q"), "-a=b");
    assert!(code_call(&c, "gerrit_changes", json!({"q":"status:open"})).await["data"].is_object());
    assert_eq!(query_param(&f.server.requests()[2], "n"), "25");
    assert_eq!(query_param(&f.server.requests()[2], "S"), "0");
    assert!(
        code_call(
            &c,
            "gerrit_projects_branches",
            json!({"project_name":"../bad","n":2,"S":0})
        )
        .await["error"]
            .is_string()
    );
    for args in [json!({"unknown":"x"}), json!({"x=y":"z"})] {
        mcp::assert_rejected(&c, "gerrit_config_server_version", args).await;
    }
    for args in [
        json!({}),
        json!({"q":"x","n":1.5}),
        json!({"q":"x","n":18446744073709551616.0}),
        json!({"q":"x","n":true}),
    ] {
        mcp::assert_rejected(&c, "gerrit_changes", args).await;
    }
    assert_eq!(f.server.requests().len(), 3);
    c.close().await.unwrap();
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
    for ep in catalog["endpoints"].as_array().unwrap() {
        let example =
            call(&c, "gerrit_catalog", json!({"path":ep["path"]})).await["endpoint"]["example"]
                .clone();
        let res = call(&c, "gerrit_get", example).await;
        if ep["path"] == "/config/server/version" {
            assert_eq!(res["data"], "3.13.0-fixture");
        } else {
            assert_eq!(res["data"]["password"], "[REDACTED]");
        }
    }
    for file in [
        "src/λ file+name.rs",
        "src/λ file name.rs",
        "/COMMIT_MSG",
        "/MERGE_LIST",
    ] {
        assert!(get(&c, json!({"path":"/changes/{change_id}/revisions/{revision_id}/files/{file_id}/diff","path_parameters":{"change_id":"123","revision_id":"current","file_id":file},"query":{"whitespace":"IGNORE_NONE","parent":"1"}})).await["data"].is_object());
        assert_eq!(
            decode_path_segment(f.server.requests().last().unwrap(), 7),
            file
        );
    }
    let project = "org/repo+with space";
    assert!(get(&c, json!({"path":"/projects/{project_name}/branches/","path_parameters":{"project_name":project},"query":{"n":"2","S":"0"}})).await["data"].is_object());
    assert_eq!(
        decode_path_segment(f.server.requests().last().unwrap(), 3),
        project
    );

    let q = "project:org/repo message:\"λ + & % # / ?\"";
    assert!(get(&c, search(q)).await["data"].is_object());
    assert_eq!(
        get(&c, search("pagination")).await["data"][0]["_more_changes"],
        true
    );

    let reqs = f.server.requests();
    assert_eq!(reqs.len(), 16);
    assert!(f.foreign.requests().is_empty());
    for r in &reqs {
        assert!(
            r.starts_with("GET /a/")
                && r.to_ascii_lowercase()
                    .contains("accept: application/json\r\n")
                && !r.contains("/capture")
        );
        assert_basic_auth(r, USER, PASSWORD);
    }
    assert!(
        reqs.iter()
            .any(|r| r.starts_with("GET /a/projects/org%2Frepo/branches/?"))
    );
    assert!(
        reqs.iter()
            .any(|r| r.contains("/files/src%2F%CE%BB%20file%2Bname.rs/diff?"))
    );
    assert!(
        reqs.iter()
            .any(|r| r.contains("/files/%2FCOMMIT_MSG/diff?"))
    );
    assert_eq!(query_param(&reqs[reqs.len() - 2], "q"), q);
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
        assert!(call(&c, "gerrit_get", json!({"path":"/projects/{project_name}/branches/","path_parameters":{"project_name":id},"query":{"n":"2","S":"0"}})).await["error"].is_string());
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
        assert!(call(&c, "gerrit_get", json!({"path":"/changes/{change_id}/revisions/{revision_id}/files/{file_id}/diff","path_parameters":{"change_id":"123","revision_id":"current","file_id":file}})).await["error"].is_string());
    }
    for rev in ["edit", "0", "0000", "../current", "ab", "current/submit"] {
        assert!(call(&c, "gerrit_get", json!({"path":"/changes/{change_id}/revisions/{revision_id}/files/","path_parameters":{"change_id":"123","revision_id":rev}})).await["error"].is_string());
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
        assert!(call(&c, "gerrit_get", json!({"path":"/changes/{change_id}/revisions/{revision_id}/files/{file_id}/diff","path_parameters":{"change_id":"123","revision_id":"current","file_id":"src/main.rs"},"query":query})).await["error"].is_string());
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
        let err = call(&c, "gerrit_get", args).await["error"]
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
        let res = call(&c, "gerrit_get", search(mode)).await;
        let msg = res["error"].as_str().unwrap();
        assert!(
            msg.contains(expected) || (mode == "slow" && msg.contains("deadline")),
            "{mode}: {res}"
        );
        assert!(
            !msg.contains("private-data") && !msg.contains("Location") && res.get("data").is_none()
        );
    }
    assert_eq!(
        call(&c, "gerrit_get", search("escaped")).await["data"]["[REDACTED]"],
        json!(["[REDACTED]", "[REDACTED]", "[REDACTED]", "[REDACTED]"])
    );
    for mode in ["plain", "crlf"] {
        assert!(call(&c, "gerrit_get", search(mode)).await["data"].is_object());
    }
    assert_eq!(f.server.requests().len(), 12);
    assert!(f.foreign.requests().is_empty());

    let mut wrong_name = command();
    wrong_name
        .args([
            "--gerrit-site",
            &f.server.site.replace("localhost", "127.0.0.1"),
            "--gerrit-ca-cert",
        ])
        .arg(f.root.path().join("ca.pem"))
        .args(["--timeout-seconds", "1"])
        .env("GERRIT_USERNAME", USER)
        .env("GERRIT_HTTP_PASSWORD", PASSWORD);
    for cmd in [f.command(false, 1), wrong_name] {
        let mut bad = mcp::spawn_stdio(cmd).await.unwrap();
        assert!(
            call(&bad, "gerrit_get", json!({"path":"/config/server/version"})).await["error"]
                .as_str()
                .unwrap()
                .contains("TLS")
        );
        bad.close().await.unwrap();
    }
    assert_eq!(f.server.requests().len(), 12);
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
    let mut c = mcp::spawn_stdio(command()).await.unwrap();
    assert_eq!(mcp::tool_names(&c).await, ["gerrit_command"]);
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

    let (mut paths, mut offset) = (Vec::new(), 0u64);
    loop {
        let page = call(&c, "gerrit_catalog", json!({"offset":offset,"limit":2})).await;
        assert!(page["endpoints"].as_array().unwrap().len() <= 2);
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
    assert_eq!(paths.len(), 9);
    for path in paths {
        let d = call(&c, "gerrit_catalog", json!({"path":path})).await;
        assert_eq!(d["source"], overview["source"]);
        assert_eq!(d["endpoint"]["method"], "GET");
        assert!(
            d["endpoint"]["query_parameters"].is_array()
                && d["endpoint"]["example"]["path"].is_string()
        );
        assert!(
            d["endpoint"]["reference"]
                .as_str()
                .unwrap()
                .starts_with("https://gerrit-review.googlesource.com/")
        );
    }
    let files = call(&c, "gerrit_catalog", json!({"category":"files"})).await;
    assert_eq!(files["total"], 2);
    for cat in ["FILES", "FiLeS"] {
        assert_eq!(
            call(&c, "gerrit_catalog", json!({"category":cat})).await,
            files
        );
        let filtered = call(
            &c,
            "gerrit_catalog",
            json!({"category":cat,"search":"DIFF","offset":0,"limit":1}),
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
    assert_eq!(f.server.requests().len(), 1);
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
    for (user, pass) in [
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
        if let Some(u) = user {
            cmd.env("GERRIT_USERNAME", u);
        }
        if let Some(p) = pass {
            cmd.env("GERRIT_HTTP_PASSWORD", p);
        }
        let out = cmd.output().await.unwrap();
        assert!(!out.status.success());
        assert_secret_free(&String::from_utf8_lossy(&out.stderr));
    }
    let mut offline = command();
    offline
        .env("GERRIT_USERNAME", "")
        .env("GERRIT_HTTP_PASSWORD", "");
    let mut c = mcp::spawn_stdio(offline).await.unwrap();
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
        assert_eq!(
            call(&c, "gerrit_get", json!({"path":"/config/server/version"})).await["data"],
            "3.13.0-fixture"
        );
        let reqs = f.server.requests();
        assert_eq!(reqs.len(), 1);
        assert_basic_auth(&reqs[0], &user, &password);
        c.close().await.unwrap();
    }
    let f = Fixture::start().await;
    for (user, password) in [
        ("U".repeat(1025), PASSWORD.to_owned()),
        (USER.to_owned(), "Z".repeat(8193)),
    ] {
        let out = f
            .command(true, 2)
            .env("GERRIT_USERNAME", &user)
            .env("GERRIT_HTTP_PASSWORD", &password)
            .output()
            .await
            .unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains(&user) && !err.contains(&password));
        assert_secret_free(&err);
    }
    assert!(f.server.requests().is_empty());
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
    let (mut a, b, child) = mcp::spawn_http_pair(f.command(true, 2), Duration::from_secs(30)).await;
    assert_eq!(mcp::tool_names(&a).await.len(), 1);
    assert_eq!(mcp::tool_names(&b).await.len(), 1);
    assert_eq!(
        get(&a, json!({"path":"/config/server/version"})).await["data"],
        "3.13.0-fixture"
    );
    a.close().await.unwrap();
    assert_eq!(cat(&b, json!({})).await["endpoint_count"], 9);
    assert_eq!(
        get(&b, json!({"path":"/config/server/version"})).await["data"],
        "3.13.0-fixture"
    );
    let reqs = f.server.requests();
    assert_eq!(reqs.len(), 2);
    for r in &reqs {
        assert_basic_auth(r, USER, PASSWORD);
    }
    mcp::stop_http(b, child).await;

    let mut cmd = f.command(true, 1);
    cmd.args(["--tool-mode", "codemode"]);
    let (_, c, child) = mcp::spawn_http(cmd, Duration::from_secs(30)).await;
    let names = mcp::tool_names(&c).await;
    assert_eq!(names.len(), 9);
    assert!(names.iter().any(|n| n == "gerrit_config_server_version"));
    for name in [
        "gerrit_command",
        "gerrit_catalog",
        "gerrit_get",
        "gerrit_changes_submit",
    ] {
        mcp::assert_rejected(&c, name, json!({})).await;
    }
    assert_eq!(
        code_call(&c, "gerrit_config_server_version", json!({})).await["data"],
        "3.13.0-fixture"
    );
    assert!(
        code_call(
            &c,
            "gerrit_projects_branches",
            json!({"project_name":"../bad","n":"2","S":"0"})
        )
        .await["error"]
            .is_string()
    );
    mcp::stop_http(c, child).await;
}
