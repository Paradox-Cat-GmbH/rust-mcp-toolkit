//! Production binary + MCP + local HTTPS only. All credentials/content are synthetic.

use serde_json::{Value, json};
use std::{collections::BTreeMap, process::Stdio, time::Duration};
use tempfile::TempDir;
use test_support::{
    mcp::{self, Client},
    process::path_with_companion,
    responses::{cli_arguments, decode_cli, single_text},
    tls_mock::{
        MockAction, MockHttpResponse, TlsMockServer, assert_overflow_yaml,
        generate_tls_bundle_with_sans, overflow_stream_action, parse_request_url, query_param,
        stalled_json_action, truncated_json_action,
    },
    tool_mode,
};

const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const OVERFLOW_PREFIX: &[u8] = br#"{"large":""#;
const OVERFLOW_TAIL: &[u8] = b"fixture-secret overflow-tail-marker\"}";

fn command() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_confluence-rest-mcp"));
    cmd.env(
        "PATH",
        path_with_companion(
            env!("CARGO_BIN_EXE_confluence-cli"),
            std::env::var_os("PATH"),
        ),
    )
    .env_remove("CONFLUENCE_API_TOKEN")
    .kill_on_drop(true);
    cmd
}

async fn call(client: &Client, tool: &str, args: Value) -> Value {
    let resp = mcp::call_tool(
        client,
        "confluence_command",
        cli_arguments(tool, args),
        CALL_TIMEOUT,
    )
    .await;
    assert!(!single_text(&resp).contains("fixture-secret"));
    let decoded = decode_cli(&resp).unwrap();
    if decoded.get("error").is_none() {
        assert!(
            decoded.get("output").is_none(),
            "JSON must not be string-wrapped"
        );
    }
    decoded
}

async fn get(client: &Client, args: Value) -> Value {
    call(client, "confluence_get", args).await
}

async fn get_title(client: &Client, title: &str) -> Value {
    get(
        client,
        json!({"path":"/rest/api/content","query":{"title":title}}),
    )
    .await
}

async fn cat(client: &Client, args: Value) -> Value {
    call(client, "confluence_catalog", args).await
}

async fn code_call(client: &Client, tool: &str, args: Value) -> Value {
    mcp::call_json(client, tool, args, CALL_TIMEOUT).await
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
            let mode = url.query_pairs().find(|(k, _)| k == "title").map(|(_, v)| v.into_owned()).unwrap_or_default();
            match mode.as_str() {
                "over-limit" => overflow_stream_action(OVERFLOW_PREFIX, OVERFLOW_TAIL),
                "redirect" => MockAction::Respond(MockHttpResponse::redirect(&redirect)),
                "failure" => MockAction::Respond(MockHttpResponse::text("403 Forbidden", "application/json", r#"{"message":"fixture-secret private-page"}"#)),
                "html" => MockAction::Respond(MockHttpResponse::text("200 OK", "text/html", "<html>fixture-secret login</html>")),
                "binary" => MockAction::Respond(MockHttpResponse::bytes("200 OK", "application/octet-stream", vec![0, 255])),
                "malformed" => MockAction::Respond(MockHttpResponse::text("200 OK", "application/json", "{fixture-secret")),
                "escaped" => MockAction::Respond(MockHttpResponse::text("200 OK", "application/json", r#"{"fixture\u002dsecret":["fixture\u002dsecret"]}"#)),
                "key-collision" => MockAction::Respond(MockHttpResponse::text("200 OK", "application/json", r#"{"redactionProbe":{"prefix-fixture-secret-suffix":"collision-private-value","prefix-[REDACTED]-suffix":"existing-redacted-value"},"safe":"success-only-data"}"#)),
                "overflow" => MockAction::Respond(MockHttpResponse::json("200 OK", &json!({"large":"x".repeat(2 * 1024 * 1024)}))),
                "retained" => MockAction::Respond(MockHttpResponse::json("200 OK", &json!({"rows":(0..300).map(|i| json!({"index":i,"text":format!("row-λ-{i:03}-{}", "z".repeat(100)),"token":"fixture-secret"})).collect::<Vec<_>>()}))),
                "storage" => MockAction::Respond(MockHttpResponse::json("200 OK", &json!({"body":{"storage":{"value":format!("<p>{}New Features🙂{}</p>", "λ\\\"".repeat(3000), "🙂é\\\"".repeat(1000)),"representation":"storage"}}}))),
                "typed" => MockAction::Respond(MockHttpResponse::json("200 OK", &json!({"rows":[{"id":"00123","text":"first\n\nlast\n","json_string":"{\"a\":1}","boolean_string":"true","empty":"","null":null,"enabled":true,"count":2,"empty_list":[],"empty_map":{},"special:key":"λ🙂"}],"final":"unterminated"}))),
                "slow" => stalled_json_action(),
                "truncated" => truncated_json_action(),
                _ => MockAction::Respond(MockHttpResponse::json("200 OK", &json!({"results":[{"id":"123","title":"Example","body":{"storage":{"value":"<p>Stored page</p>","representation":"storage"}}},{"id":"124","title":"Example"}],"start":0,"limit":2,"size":2,"token":"fixture-secret"}))),
            }
        })
        .await;
        Self {
            root,
            server,
            foreign,
        }
    }

    fn command(&self, ca: bool) -> tokio::process::Command {
        let mut cmd = command();
        cmd.args([
            "--confluence-site",
            &self.server.site,
            "--timeout-seconds",
            "1",
        ])
        .env("CONFLUENCE_API_TOKEN", "fixture-secret")
        .env("HTTPS_PROXY", "http://127.0.0.1:1");
        if ca {
            cmd.arg("--confluence-ca-cert")
                .arg(self.root.path().join("ca.pem"));
        }
        cmd
    }

    async fn client(&self) -> Client {
        mcp::spawn_stdio(self.command(true)).await.unwrap()
    }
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
    tool_mode::verify_startup(env!("CARGO_BIN_EXE_confluence-rest-mcp"));

    for mode in [None, Some("direct")] {
        let mut cmd = command();
        if let Some(m) = mode {
            cmd.args(["--tool-mode", m]);
        }
        let mut c = mcp::spawn_stdio(cmd).await.unwrap();
        assert_eq!(mcp::tool_names(&c).await, ["confluence_command"]);
        let overview = cat(&c, json!({})).await;
        assert!(
            overview["endpoint_count"].is_number()
                && overview["cli"]["tool"] == "confluence_command"
        );
        c.close().await.unwrap();
    }

    let f = Fixture::start().await;
    let mut cmd = f.command(true);
    cmd.args(["--tool-mode", "codemode"]);
    let mut c = mcp::spawn_stdio(cmd).await.unwrap();
    let tools = mcp::list_tools(&c).await;
    assert_eq!(tools.len(), 8);
    assert!(tools.iter().any(|t| t.name == "confluence_content"));
    for name in ["confluence_command", "confluence_catalog", "confluence_get"] {
        mcp::assert_rejected(&c, name, json!({})).await;
    }

    let content_props = &tools
        .iter()
        .find(|t| t.name == "confluence_content")
        .unwrap()
        .input_schema["properties"];
    assert_eq!(
        (
            &content_props["limit"]["type"],
            &content_props["limit"]["minimum"],
            &content_props["limit"]["maximum"],
            &content_props["start"]["type"]
        ),
        (&json!("integer"), &json!(1), &json!(200), &json!("integer"))
    );
    assert!(content_props["expand"]["description"].is_string());

    let by_id_props = &tools
        .iter()
        .find(|t| t.name == "confluence_content_by_id")
        .unwrap()
        .input_schema["properties"];
    assert_eq!(
        (
            &by_id_props["id"]["type"],
            &by_id_props["id"]["minimum"],
            &by_id_props["version"]["type"]
        ),
        (&json!("integer"), &json!(1), &json!("integer"))
    );

    assert!(
        code_call(
            &c,
            "confluence_content",
            json!({"title":"-a=b","limit":5,"start":0})
        )
        .await["data"]
            .is_object()
    );
    let qp: BTreeMap<_, _> = parse_request_url(&f.server.requests()[0])
        .query_pairs()
        .into_owned()
        .collect();
    assert_eq!(
        (
            qp["title"].as_str(),
            qp["limit"].as_str(),
            qp["start"].as_str()
        ),
        ("-a=b", "5", "0")
    );
    assert!(
        code_call(&c, "confluence_content_by_id", json!({"id":"invalid"})).await["error"]
            .is_string()
    );
    for args in [json!({"unknown":"x"}), json!({"title=bad":"x"})] {
        mcp::assert_rejected(&c, "confluence_content", args).await;
    }
    assert_eq!(f.server.requests().len(), 1);
    c.close().await.unwrap();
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
    let val = call(&c, "confluence_get", json!({"path":"/rest/api/content","query":{"spaceKey":"DEMO","title":title,"type":"page","expand":"body.storage,version","start":"0","limit":"2"}})).await;
    assert_eq!(val["data"]["results"].as_array().unwrap().len(), 2);
    assert_eq!(
        val["data"]["results"][0]["body"]["storage"]["value"],
        "<p>Stored page</p>"
    );
    assert_eq!(val["data"]["token"], "[REDACTED]");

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
    let reqs = f.server.requests();
    assert_eq!(reqs.len(), 8);
    for r in &reqs {
        let lower = r.to_ascii_lowercase();
        assert!(
            r.starts_with("GET /rest/api/")
                && lower.contains("authorization: bearer fixture-secret\r\n")
                && lower.contains("accept: application/json\r\n")
        );
    }
    assert_eq!(query_param(&reqs[0], "title"), title);
    assert_eq!(query_param(&reqs[2], "cql"), cql);
    for i in [1, 2] {
        assert_eq!(
            parse_request_url(&reqs[i])
                .query_pairs()
                .filter(|(k, _)| k == "updateHistory")
                .collect::<Vec<_>>(),
            vec![("updateHistory".into(), "false".into())]
        );
    }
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
        let example = cat(&c, json!({"path":path})).await["endpoint"]["example"].clone();
        let before = f.server.requests().len();
        assert!(get(&c, example.clone()).await["data"].is_object());
        let reqs = f.server.requests();
        assert_eq!(reqs.len(), before + 1);
        let url = parse_request_url(reqs.last().unwrap());
        assert_eq!(url.path(), example["path"].as_str().unwrap());
        let actual: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
        let mut expected: BTreeMap<String, String> =
            serde_json::from_value(example["query"].clone()).unwrap();
        if matches!(path, "/rest/api/content/{id}" | "/rest/api/search") {
            expected.insert("updateHistory".into(), "false".into());
        }
        assert_eq!(actual, expected);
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
            get(&c, json!({"path":"/rest/api/content","query":query})).await["error"].is_string()
        );
    }
    for args in [
        json!({"path":"/rest/api/search"}),
        json!({"path":"/rest/api/search","query":{"cql":" "}}),
        json!({"path":"/rest/api/content/123","query":{"version":"0"}}),
        json!({"path":"/rest/api/space/DEMO","query":{"limit":"1"}}),
    ] {
        assert!(get(&c, args).await["error"].is_string());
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
        assert!(get(&c, args).await["error"].is_string());
    }
    assert!(f.server.requests().is_empty());
    c.close().await.unwrap();
}

// Requirement: (CONF-001) | specs/confluence/spec.md#requirement-conf-001-read-only-content-access
// The configured token is redacted from responses and colliding-key results fail closed.
// Scenario: (CONF-001-c) | specs/confluence/spec.md#scenario-transport-secrets-and-response-bounds
// Production TLS responses with colliding redacted keys return no partial data or sensitive diagnostics.
// Requirement: (CONF-003) | specs/confluence/spec.md#requirement-conf-003-complete-response-output
// Oversized successful responses return an explicitly incomplete redacted diagnostic tail.
// Scenario: (CONF-003-b) | specs/confluence/spec.md#scenario-overflow-returns-a-redacted-tail
// A response over 16 MiB reaches EOF with its cause and redacted tail, without partial data.
// Requirement: (CMD-001) | specs/cmd/spec.md#requirement-cmd-001-bounded-timeout-parser
// Confluence REST calls use the configured bounded timeout.
// Scenario: (CMD-001-a) | specs/cmd/spec.md#scenario-valid-timeout-values-are-accepted
// A valid one-second timeout bounds a stalled Confluence request.
// Proves: the production REST path enforces TLS and its configured deadline, rejects redirects and invalid responses, redacts known secrets, withholds colliding-key responses without partial data, preserves the two-MiB success, and reports a >16 MiB response as incomplete with a redacted tail.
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
        let res = get_title(&c, mode).await;
        let msg = res["error"].as_str().unwrap();
        assert!(
            msg.contains(expected) || (mode == "slow" && msg.contains("timed out")),
            "{mode}: {res}"
        );
        assert!(res.get("data").is_none());
        let raw = res.to_string();
        for forbidden in ["fixture-secret", "private-page", "Location"] {
            assert!(!raw.contains(forbidden), "{mode}: leaked {forbidden}");
        }
        if mode == "key-collision" {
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
        get_title(&c, "escaped").await["data"]["[REDACTED]"][0],
        "[REDACTED]"
    );
    assert_eq!(
        get_title(&c, "overflow").await["data"]["large"]
            .as_str()
            .unwrap()
            .len(),
        2 * 1024 * 1024
    );

    let out_path = f.root.path().join("oversized-output.yaml");
    let status = tokio::time::timeout(
        Duration::from_secs(90),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_confluence-cli"))
            .args([
                "--confluence-site",
                &f.server.site,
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
            .stdin(Stdio::null())
            .stdout(Stdio::from(std::fs::File::create(&out_path).unwrap()))
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!status.success());
    assert_overflow_yaml(
        &out_path,
        "Confluence response output limit exceeded",
        "fixture-secret",
    );
    assert_eq!(f.server.requests().len(), 11);
    assert!(f.foreign.requests().is_empty());

    let mut wrong_host = command();
    wrong_host
        .args([
            "--confluence-site",
            &f.server.site.replace("localhost", "127.0.0.1"),
            "--timeout-seconds",
            "1",
            "--confluence-ca-cert",
        ])
        .arg(f.root.path().join("ca.pem"))
        .env("CONFLUENCE_API_TOKEN", "fixture-secret");
    for cmd in [f.command(false), wrong_host] {
        let mut bad = mcp::spawn_stdio(cmd).await.unwrap();
        assert!(
            get(&bad, json!({"path":"/rest/api/content"})).await["error"]
                .as_str()
                .unwrap()
                .contains("TLS")
        );
        bad.close().await.unwrap();
    }
    assert_eq!(f.server.requests().len(), 11);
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
    let mut c = mcp::spawn_stdio(command()).await.unwrap();
    let tools = mcp::list_tools(&c).await;
    assert_eq!(
        tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>(),
        ["confluence_command"]
    );
    let desc = tools[0].description.as_deref().unwrap();
    for topic in ["--help", "catalog", "literal", "pinned"] {
        assert!(desc.contains(topic), "{desc}");
    }
    for removed in ["read_output", "search_output"] {
        mcp::assert_rejected(&c, removed, json!({})).await;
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

    let (mut offset, mut paths) = (0u64, Vec::new());
    loop {
        let page = call(&c, "confluence_catalog", json!({"limit":2,"offset":offset})).await;
        assert_eq!(page["total"], 8);
        for e in page["endpoints"].as_array().unwrap() {
            paths.push(e["path"].as_str().unwrap().to_owned());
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
        let d = call(&c, "confluence_catalog", json!({"path":path})).await;
        assert_eq!(d["source"], overview["source"]);
        assert_eq!(d["endpoint"]["method"], "GET");
        assert!(
            d["endpoint"]["query_parameters"].is_array()
                && d["endpoint"]["safe_expansions"].is_array()
                && d["endpoint"]["example"]["path"].is_string()
        );
        assert!(
            !d["endpoint"]["query_parameters"]
                .as_array()
                .unwrap()
                .contains(&json!("fields"))
        );
        assert!(
            !d["endpoint"]["guidance"].as_str().unwrap().is_empty()
                && d["guidance"].as_str().unwrap().contains("body.storage")
        );
        if matches!(path.as_str(), "/rest/api/content" | "/rest/api/search") {
            assert!(d["endpoint"]["example"]["query"].get("expand").is_none());
        }
        if path == "/rest/api/content/{id}" {
            assert_eq!(d["endpoint"]["example"]["query"]["expand"], "body.storage");
            assert!(
                d["endpoint"]["guidance"]
                    .as_str()
                    .unwrap()
                    .contains("excerpt")
            );
        }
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
    let expected_rows: Vec<_> = (0..300)
        .map(|i| json!({"index":i,"text":format!("row-λ-{i:03}-{}", "z".repeat(100)),"token":"[REDACTED]"}))
        .collect();
    assert_eq!(
        get_title(&c, "retained").await["data"],
        json!({"rows":expected_rows})
    );
    assert_eq!(f.server.requests().len(), 1);
    assert_eq!(
        get_title(&c, "storage").await["data"],
        json!({"body":{"storage":{"value":format!("<p>{}New Features🙂{}</p>", "λ\\\"".repeat(3000), "🙂é\\\"".repeat(1000)),"representation":"storage"}}})
    );
    assert_eq!(f.server.requests().len(), 2);

    let resp = mcp::call_tool(
        &c,
        "confluence_command",
        cli_arguments(
            "confluence_get",
            json!({"path":"/rest/api/content","query":{"title":"typed"}}),
        ),
        CALL_TIMEOUT,
    )
    .await;
    let text = single_text(&resp);
    assert!(!text.contains("fixture-secret"));
    let (_, streams) = text.split_once("\n\nstdout:\n").unwrap();
    let stdout = streams
        .split_once("\n\nstderr:\n")
        .map_or(streams, |(o, _)| o);
    assert!(
        stdout.starts_with("data:\n")
            && stdout.contains("first\n\n")
            && !stdout.contains("first\\n")
    );
    assert_eq!(
        decode_cli(&resp).unwrap(),
        json!({"data":{"rows":[{"id":"00123","text":"first\n\nlast\n","json_string":"{\"a\":1}","boolean_string":"true","empty":"","null":null,"enabled":true,"count":2,"empty_list":[],"empty_map":{},"special:key":"λ🙂"}],"final":"unterminated"}})
    );
    assert_eq!(f.server.requests().len(), 3);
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
        assert!(
            !command()
                .args(args)
                .output()
                .await
                .unwrap()
                .status
                .success()
        );
    }
    for site in [
        "http://localhost",
        "https://user:password@localhost",
        "https://localhost/context",
        "https://localhost/?x=y",
        "https://localhost/#x",
        "not-a-url",
    ] {
        let out = command()
            .args(["--confluence-site", site])
            .env("CONFLUENCE_API_TOKEN", "fixture-secret")
            .output()
            .await
            .unwrap();
        assert!(
            !out.status.success()
                && !String::from_utf8_lossy(&out.stderr).contains("fixture-secret")
        );
    }
    for token in [
        None,
        Some(""),
        Some("fixture-secret\n"),
        Some("not a token"),
    ] {
        let mut cmd = command();
        cmd.args(["--confluence-site", "https://localhost"]);
        if let Some(t) = token {
            cmd.env("CONFLUENCE_API_TOKEN", t);
        }
        let out = cmd.output().await.unwrap();
        assert!(
            !out.status.success()
                && !String::from_utf8_lossy(&out.stderr).contains("fixture-secret")
        );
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
    let (mut a, b, child) = mcp::spawn_http_pair(f.command(true), Duration::from_secs(30)).await;
    assert_eq!(mcp::tool_names(&a).await.len(), 1);
    assert_eq!(mcp::tool_names(&b).await.len(), 1);
    assert!(
        get(&a, json!({"path":"/rest/api/content"}))
            .await
            .to_string()
            .contains("Stored page")
    );
    for removed in ["read_output", "search_output"] {
        mcp::assert_rejected(&b, removed, json!({})).await;
    }
    assert!(cat(&b, json!({"category":"spaces"})).await["endpoints"].is_array());
    assert_eq!(f.server.requests().len(), 1);
    a.close().await.unwrap();
    mcp::stop_http(b, child).await;

    let mut cmd = f.command(true);
    cmd.args(["--tool-mode", "codemode"]);
    let (_, c, child) = mcp::spawn_http(cmd, Duration::from_secs(30)).await;
    let names = mcp::tool_names(&c).await;
    assert_eq!(names.len(), 8);
    assert!(names.iter().any(|n| n == "confluence_content"));
    for name in [
        "confluence_command",
        "confluence_catalog",
        "confluence_get",
        "confluence_user",
    ] {
        mcp::assert_rejected(&c, name, json!({})).await;
    }
    assert!(code_call(&c, "confluence_content", json!({})).await["data"].is_object());
    assert!(
        code_call(&c, "confluence_content_by_id", json!({"id":"invalid"})).await["error"]
            .is_string()
    );
    mcp::stop_http(c, child).await;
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
    let args = call(&client, "confluence_catalog", json!({})).await["cli"]["get_args"].clone();
    let ca = f.root.path().join("ca.pem");
    let original = std::fs::read(&ca).unwrap();
    std::fs::write(&ca, "not a certificate").unwrap();
    let result = mcp::call_tool(
        &client,
        "confluence_command",
        json!({"args":args}),
        Duration::from_secs(15),
    )
    .await;
    assert_eq!(
        decode_cli(&result).unwrap()["data"]["results"][0]["id"],
        "123"
    );
    std::fs::write(&ca, original).unwrap();

    let output = tokio::time::timeout(
        Duration::from_secs(15),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_confluence-cli"))
            .args([
                "--confluence-site",
                &f.server.site,
                "--confluence-ca-cert",
                ca.to_str().unwrap(),
            ])
            .args(args.as_array().unwrap().iter().map(|a| a.as_str().unwrap()))
            .env("CONFLUENCE_API_TOKEN", "fixture-secret")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains("fixture-secret"));
    assert_eq!(
        serde_yaml_ng::from_str::<Value>(&text).unwrap(),
        json!({"data":{"results":[{"id":"123","title":"Example","body":{"storage":{"value":"<p>Stored page</p>","representation":"storage"}}},{"id":"124","title":"Example"}],"start":0,"limit":2,"size":2,"token":"[REDACTED]"}})
    );
    let reqs = f.server.requests();
    assert_eq!(reqs.len(), 2);
    assert!(reqs[1].starts_with("GET /rest/api/"));
    let auth: Vec<_> = reqs[1]
        .lines()
        .filter_map(|l| l.split_once(':'))
        .filter(|(n, _)| n.eq_ignore_ascii_case("authorization"))
        .map(|(_, v)| v.trim())
        .collect();
    assert_eq!(auth, ["Bearer fixture-secret"]);
    client.close().await.unwrap();
}
