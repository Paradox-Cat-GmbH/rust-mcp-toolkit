//! Verifies loopback Streamable HTTP compatibility for the production server.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
#![cfg(unix)]

#[path = "../../cmd-mcp/tests/support/command_response.rs"]
mod command_response;
#[path = "support/mod.rs"]
mod support;

use cmd_mcp::CmdResult;
use reqwest::{Client, Response, StatusCode, header};
use rmcp::model::CallToolRequestParams;
use rmcp::service::{RoleClient, RunningService, ServiceExt};
use rmcp::transport::StreamableHttpClientTransport;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use support::environment::{IsolatedEnvironment, write_executable};

const HTTP_PROTOCOL_VERSION: &str = "2025-11-25";

// Requirement: (GHMCP-008) | specs/github-mcp/spec.md#requirement-ghmcp-008-loopback-only-http-in-all-modes
// An unauthenticated loopback bind remains available to GitHub reads in both modes.
// Scenario: (GHMCP-008-a) | specs/github-mcp/spec.md#scenario-loopback-binds-are-accepted-in-both-modes
// The production binary accepts a loopback bind and executes a GitHub read with or without --write.
// Requirement: (GHMCP-001) | specs/github-mcp/spec.md#requirement-ghmcp-001-read-only-issue-and-pr-listing
// Supported listings need neither write mode nor an allowed repository.
// Scenario: (GHMCP-001-c) | specs/github-mcp/spec.md#scenario-listing-works-without-write-mode
// Issue listing succeeds on the read-only HTTP server without an allow-list.
// Requirement: (GHMCP-013) | specs/github-mcp/spec.md#requirement-ghmcp-013-pr-merge-watches-and-mcp-events
// HTTP handler clones share one process-wide watch registry across independent sessions.
// Scenario: (GHMCP-013-i) | specs/github-mcp/spec.md#scenario-http-handler-clones-share-one-watch-registry
// One client creates a watch and another client can read its snapshot through the cloned HTTP service.
// Requirement: (GHMCP-014) | specs/github-mcp/spec.md#requirement-ghmcp-014-continuous-repository-merge-watches
// Repository-mode create and status remain available through shared HTTP handler clones.
// Scenario: (GHMCP-014-a) | specs/github-mcp/spec.md#scenario-repository-watch-scope-and-lifetime
// Independent HTTP sessions can create and inspect a nonexpiring repository watch without assigning it a session owner.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// Streamable HTTP remains mounted at /mcp with separate client sessions.
// Scenario: (TRANS-002-a) | specs/transport/spec.md#scenario-clients-connect-to-mcp-and-get-private-sessions
// Closing one legacy client leaves another client's session usable.
// Proves: the rmcp 3.12 production server serves issue listings in both modes, advertises both GitHub tools, keeps independent rmcp 3.12 HTTP sessions, and shares a live process-owned watch across handler clones.
// Flow: Run with a fresh env-cleared temporary HOME/GH_CONFIG_DIR and fixture-only PATH on loopback in both modes, connect two clients, verify tool discovery and issue listing, share a repository watch, close its creating session, verify another fake poll and a status read, cancel, then stop the server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_http_clients_keep_independent_sessions_in_both_modes() {
    run_http_case(false).await;
    run_http_case(true).await;
}

// Requirement: (GHMCP-008) | specs/github-mcp/spec.md#requirement-ghmcp-008-loopback-only-http-in-all-modes
// A configured non-loopback HTTP bind is rejected before the server starts.
// Scenario: (GHMCP-008-b) | specs/github-mcp/spec.md#scenario-non-loopback-binds-are-refused-in-both-modes
// Valid read-only and writable startup configurations reject 0.0.0.0 with the unauthenticated loopback diagnostic.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// The production GitHub binary rejects wildcard binds in both modes before invoking native gh.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// Startup on 0.0.0.0:8081 is refused with and without --write before invoking the fake gh.
// Proves: The production binary enforces the loopback-only bind restriction in both modes before any fake native CLI can run.
// Flow: Launch the real binary with a valid isolated configuration and recording fake gh on 0.0.0.0:8081, with and without --write, assert the explicit non-loopback diagnostic and nonzero exit, and verify gh was never invoked.
#[tokio::test]
async fn non_loopback_binds_are_refused_in_both_modes() {
    let root = IsolatedEnvironment::new().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let record = root.path().join("record");
    write_executable(
        &bin.join("gh"),
        "#!/bin/sh\nprintf 'call\\n' >> \"$RECORD\"\n",
    )
    .unwrap();

    for write in [false, true] {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_github-mcp"));
        root.configure_command(&mut command, &bin)
            .args([
                "--bind",
                "0.0.0.0:8081",
                "--timeout-seconds",
                "5",
                "--merge-poll-seconds",
                "1",
            ])
            .env("RECORD", &record)
            .kill_on_drop(true);
        if write {
            command.args(["--write", "--allow-repo", "owner/repo"]);
        }

        let output = tokio::time::timeout(Duration::from_secs(3), command.output())
            .await
            .expect("non-loopback startup must fail instead of serving")
            .expect("run production github-mcp binary");
        assert!(!output.status.success(), "write mode={write}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(
                "refusing to expose unauthenticated github-mcp HTTP over non-loopback bind address 0.0.0.0:8081"
            ),
            "write mode={write}: {stderr}"
        );
        assert!(
            !stderr.contains("address already in use"),
            "the test must exercise policy refusal, not a bind collision: {stderr}"
        );
    }
    assert_no_gh_invocations(&record);
}

// Requirement: (GHMCP-008) | specs/github-mcp/spec.md#requirement-ghmcp-008-loopback-only-http-in-all-modes
// HTTP requests retain the loopback bind gate and shared pre-dispatch Host/Origin checks, including IPv6 loopback.
// Scenario: (GHMCP-008-c) | specs/github-mcp/spec.md#scenario-host-and-origin-checks-reject-requests-before-gh
// Missing, duplicate, malformed, other DNS, invalid-port Host values or any Origin are blocked before gh; localhost, numeric IPs and the exact case-insensitive Docker alias work.
// Proves: the production GitHub HTTP endpoint rejects hostile and duplicate request authorities and every Origin before native gh execution while accepting localhost, numeric IPv4/IPv6 and host.docker.internal authorities with optional ports.
// Flow: create a fresh environment with a recording fake gh, run the production binary on an IPv4 loopback socket, initialize localhost, numeric and Docker-alias Host sessions, submit other-DNS/lookalike, malformed, missing, duplicate, invalid-port and Origin tool calls and assert rejection without gh, execute valid tool calls through every accepted Host form, then stop the server and run the existing IPv6-loopback happy case.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_host_and_origin_policy_rejects_before_gh_execution() {
    let root = IsolatedEnvironment::new().unwrap();
    let gh = root.path().join("gh");
    write_executable(
        &gh,
        "#!/bin/sh\nprintf 'call\\n' >> \"$RECORD\"\nprintf 'http ok\\n'\n",
    )
    .unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let bind_addr = address.to_string();
    let root_path = root.path().to_owned();
    let record = root_path.join("record");
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_github-mcp"));
    root.configure_command(&mut command, &root_path)
        .args(["--bind", &bind_addr, "--timeout-seconds", "5"])
        .env("RECORD", &record);
    let mut server = command
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    wait_for_http_server(address).await;
    let client = Client::builder()
        .http1_only()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let endpoint = format!("http://{address}/mcp");
    let numeric_host = format!("127.0.0.1:{}", address.port());
    let docker_alias_host = "host.docker.internal".to_owned();
    let docker_alias_with_port = format!("host.docker.internal:{}", address.port());
    let uppercase_docker_alias_with_port = format!("HOST.DOCKER.INTERNAL:{}", address.port());
    let localhost_host = "localhost".to_owned();
    let numeric_session =
        initialize_http_session(&client, &endpoint, &numeric_host, "numeric").await;
    let localhost_session =
        initialize_http_session(&client, &endpoint, &localhost_host, "localhost").await;
    let docker_alias_session =
        initialize_http_session(&client, &endpoint, &docker_alias_host, "docker-alias").await;
    let docker_alias_with_port_session = initialize_http_session(
        &client,
        &endpoint,
        &docker_alias_with_port,
        "docker-alias-port",
    )
    .await;
    let uppercase_docker_alias_session = initialize_http_session(
        &client,
        &endpoint,
        &uppercase_docker_alias_with_port,
        "docker-alias-uppercase",
    )
    .await;
    assert_ne!(numeric_session, localhost_session);
    let accepted_sessions = [
        (numeric_session.as_str(), numeric_host.as_str()),
        (localhost_session.as_str(), localhost_host.as_str()),
        (docker_alias_session.as_str(), docker_alias_host.as_str()),
        (
            docker_alias_with_port_session.as_str(),
            docker_alias_with_port.as_str(),
        ),
        (
            uppercase_docker_alias_session.as_str(),
            uppercase_docker_alias_with_port.as_str(),
        ),
    ];
    for (session, host) in accepted_sessions.iter().copied() {
        let initialized = post_http_mcp(
            &client,
            &endpoint,
            Some(session),
            http_message("notifications/initialized", None, json!({})),
            Some(host),
            None,
        )
        .await;
        assert_eq!(initialized.status(), StatusCode::ACCEPTED);
    }

    for (id, host) in [
        (3, format!("rebind.attacker.example:{}", address.port())),
        (4, format!("operator@localhost:{}", address.port())),
        (5, "127.0.0.1:70000".to_owned()),
        (
            12,
            format!("host.docker.internal.example:{}", address.port()),
        ),
        (13, "not-host.docker.internal".to_owned()),
        (14, "host.docker.internal:0".to_owned()),
        (15, "host.docker.internal:65536".to_owned()),
        (16, "host.docker.internal:not-a-port".to_owned()),
    ] {
        let response = post_http_mcp(
            &client,
            &endpoint,
            Some(&numeric_session),
            issue_call(id),
            Some(&host),
            None,
        )
        .await;
        assert_rejected_before_gh(response.status(), &record, &format!("Host={host:?}"));
    }

    let missing_host =
        raw_http_post_with_hosts(address, &numeric_session, issue_call(6), &[]).await;
    assert_rejected_before_gh(missing_host, &record, "missing Host");

    let duplicate_host = raw_http_post_with_hosts(
        address,
        &numeric_session,
        issue_call(7),
        &[numeric_host.as_str(), numeric_host.as_str()],
    )
    .await;
    assert_rejected_before_gh(duplicate_host, &record, "duplicate Host");

    let duplicate_host_with_bad_authority = raw_http_post_with_hosts(
        address,
        &numeric_session,
        issue_call(11),
        &[numeric_host.as_str(), "attacker.example"],
    )
    .await;
    assert_rejected_before_gh(duplicate_host_with_bad_authority, &record, "mixed Host");

    let origin = post_http_mcp(
        &client,
        &endpoint,
        Some(&numeric_session),
        issue_call(8),
        Some(&numeric_host),
        Some("https://attacker.example"),
    )
    .await;
    assert_rejected_before_gh(origin.status(), &record, "Origin header");

    let alias_origin = post_http_mcp(
        &client,
        &endpoint,
        Some(&numeric_session),
        issue_call(17),
        Some(&docker_alias_with_port),
        Some("https://attacker.example"),
    )
    .await;
    assert_rejected_before_gh(alias_origin.status(), &record, "Origin on Docker alias");

    for (id, (session, host)) in (20..).zip(accepted_sessions.iter().copied()) {
        let result = call_http_tool(&client, &endpoint, session, host, id).await;
        assert!(result.is_success(), "{result:?}");
        assert_eq!(result.output, vec!["http ok\n".to_owned()]);
    }
    assert_eq!(
        std::fs::read_to_string(&record).unwrap(),
        "call\n".repeat(accepted_sessions.len())
    );

    server.kill().await.unwrap();
    server.wait().await.unwrap();

    ipv6_loopback_host_happy_case().await;
}

fn issue_call(id: u64) -> Value {
    http_message(
        "tools/call",
        Some(id),
        json!({
            "name":"gh_command",
            "arguments":{
                "command":"issue",
                "args":["list"],
                "repo":"example-owner/example-repo"
            }
        }),
    )
}

fn http_message(method: &str, id: Option<u64>, mut params: Value) -> Value {
    params.as_object_mut().unwrap().insert(
        "_meta".to_owned(),
        json!({
            "io.modelcontextprotocol/protocolVersion": HTTP_PROTOCOL_VERSION,
            "io.modelcontextprotocol/clientCapabilities": {}
        }),
    );
    let mut message = json!({"jsonrpc":"2.0","method":method,"params":params});
    if let Some(id) = id {
        message["id"] = json!(id);
    }
    message
}

async fn initialize_http_session(
    client: &Client,
    endpoint: &str,
    host: &str,
    client_name: &str,
) -> String {
    let response = post_http_mcp(
        client,
        endpoint,
        None,
        http_message(
            "initialize",
            Some(1),
            json!({
                "protocolVersion": HTTP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": client_name, "version": "1"}
            }),
        ),
        Some(host),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let session_id = response
        .headers()
        .get("Mcp-Session-Id")
        .expect("MCP session ID")
        .to_str()
        .expect("session ID header value")
        .to_owned();
    let initialized = http_response_json(response).await;
    assert!(initialized.get("error").is_none(), "{initialized}");
    assert_eq!(
        initialized["result"]["protocolVersion"],
        HTTP_PROTOCOL_VERSION
    );
    session_id
}

async fn post_http_mcp(
    client: &Client,
    endpoint: &str,
    session_id: Option<&str>,
    message: Value,
    host: Option<&str>,
    origin: Option<&str>,
) -> Response {
    let mut request = client
        .post(endpoint)
        .header(header::ACCEPT, "application/json, text/event-stream")
        .json(&message);
    if let Some(session_id) = session_id {
        request = request
            .header("Mcp-Session-Id", session_id)
            .header("MCP-Protocol-Version", HTTP_PROTOCOL_VERSION);
    }
    if let Some(host) = host {
        request = request.header(header::HOST, host);
    }
    if let Some(origin) = origin {
        request = request.header(header::ORIGIN, origin);
    }
    request
        .send()
        .await
        .expect("POST Streamable HTTP MCP request")
}

async fn call_http_tool(
    client: &Client,
    endpoint: &str,
    session_id: &str,
    host: &str,
    id: u64,
) -> CmdResult {
    let response = post_http_mcp(
        client,
        endpoint,
        Some(session_id),
        issue_call(id),
        Some(host),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = http_response_json(response).await;
    assert!(response.get("error").is_none(), "{response}");
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .expect("GitHub tool result text");
    command_response::decode_text(text).unwrap()
}

async fn http_response_json(response: Response) -> Value {
    let body = response
        .text()
        .await
        .expect("read Streamable HTTP response");
    let json = body
        .lines()
        .find_map(|line| {
            line.strip_prefix("data:")
                .map(str::trim)
                .filter(|data| !data.is_empty())
        })
        .unwrap_or(&body);
    serde_json::from_str(json)
        .unwrap_or_else(|error| panic!("invalid MCP HTTP JSON response: {error}; body: {body}"))
}

async fn raw_http_post_with_hosts(
    address: SocketAddr,
    session_id: &str,
    message: Value,
    hosts: &[&str],
) -> StatusCode {
    let body = message.to_string();
    let host_headers = hosts
        .iter()
        .map(|host| format!("Host: {host}\r\n"))
        .collect::<String>();
    let request = format!(
        "POST /mcp HTTP/1.1\r\n{host_headers}Accept: application/json, text/event-stream\r\nContent-Type: application/json\r\nMcp-Session-Id: {session_id}\r\nMCP-Protocol-Version: {HTTP_PROTOCOL_VERSION}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(address)
        .await
        .expect("connect to production GitHub HTTP server");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write raw Streamable HTTP request");
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("read raw Streamable HTTP response before timeout")
        .expect("read raw Streamable HTTP response");
    let response = String::from_utf8_lossy(&response);
    response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse::<u16>().ok())
        .and_then(|status| StatusCode::from_u16(status).ok())
        .unwrap_or_else(|| panic!("invalid raw HTTP response: {response:?}"))
}

async fn wait_for_http_server(address: SocketAddr) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if TcpStream::connect(address).await.is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("GitHub HTTP server did not bind its loopback socket");
}

fn ipv6_loopback_unavailable(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::AddrNotAvailable
            | std::io::ErrorKind::Unsupported
            | std::io::ErrorKind::PermissionDenied
    ) || matches!(error.raw_os_error(), Some(code) if code == libc::EAFNOSUPPORT || code == libc::EADDRNOTAVAIL)
}

async fn ipv6_loopback_host_happy_case() {
    let listener = match std::net::TcpListener::bind("[::1]:0") {
        Ok(listener) => listener,
        Err(error) if ipv6_loopback_unavailable(&error) => {
            eprintln!("Skipping IPv6 loopback HTTP subcase: {error}");
            return;
        }
        Err(error) => panic!("IPv6 loopback bind failed unexpectedly: {error}"),
    };
    let address = listener.local_addr().unwrap();
    assert!(address.is_ipv6());
    drop(listener);

    let root = IsolatedEnvironment::new().unwrap();
    let gh = root.path().join("gh");
    write_executable(
        &gh,
        "#!/bin/sh\nprintf 'call\\n' >> \"$RECORD\"\nprintf 'ipv6 ok\\n'\n",
    )
    .unwrap();
    let record = root.path().join("record");
    let bind_addr = address.to_string();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_github-mcp"));
    root.configure_command(&mut command, root.path())
        .args(["--bind", &bind_addr, "--timeout-seconds", "5"])
        .env("RECORD", &record);
    let mut server = command
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn production IPv6 loopback server");

    wait_for_http_server(address).await;
    let client = Client::builder()
        .http1_only()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let endpoint = format!("http://{address}/mcp");
    let host = format!("[::1]:{}", address.port());
    let session = initialize_http_session(&client, &endpoint, &host, "ipv6-loopback").await;
    let result = call_http_tool(&client, &endpoint, &session, &host, 1).await;
    assert!(result.is_success(), "{result:?}");
    assert_eq!(result.output, vec!["ipv6 ok\n".to_owned()]);
    assert_eq!(std::fs::read_to_string(&record).unwrap(), "call\n");

    server.kill().await.unwrap();
    server.wait().await.unwrap();
}

fn assert_no_gh_invocations(record: &std::path::Path) {
    assert!(
        std::fs::read_to_string(record)
            .unwrap_or_default()
            .is_empty(),
        "rejected HTTP request reached gh"
    );
}

fn assert_rejected_before_gh(status: StatusCode, record: &Path, context: &str) {
    assert!(status.is_client_error(), "{context} received {status}");
    assert_no_gh_invocations(record);
}

async fn run_http_case(write: bool) {
    let root = IsolatedEnvironment::new().unwrap();
    let gh = root.path().join("gh");
    write_executable(
        &gh,
        "#!/bin/sh\nif [ \"$1\" = api ] && [ \"$2\" = graphql ]; then printf 'repository\\n' >> \"$WATCH_RECORD\"; printf '%s\\n' '{\"data\":{\"repository\":{\"pullRequests\":{\"nodes\":[],\"pageInfo\":{\"hasNextPage\":false,\"endCursor\":null}}}}}'; exit 0; fi\nprintf 'call\\n' >> \"$RECORD\"\nprintf 'http ok\\n'\n",
    )
    .unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let bind_addr = address.to_string();
    let root_path = root.path().to_owned();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_github-mcp"));
    root.configure_command(&mut command, &root_path)
        .args([
            "--bind",
            &bind_addr,
            "--timeout-seconds",
            "5",
            "--merge-poll-seconds",
            "1",
        ])
        .env("RECORD", root_path.join("record"))
        .env("WATCH_RECORD", root_path.join("watch-record"));
    if write {
        command.arg("--write");
    }
    let mut server = command
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let url = format!("http://{address}/mcp");
    let mut first = connect(&url).await;
    let mut second = connect(&url).await;
    for client in [&first, &second] {
        let tools = tokio::time::timeout(
            Duration::from_secs(5),
            client.peer().list_tools(Default::default()),
        )
        .await
        .unwrap()
        .unwrap();
        let names: Vec<_> = tools.tools.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(names, ["gh_command", "pr_merge_watch"]);
    }

    assert!(call(&first).await.is_success());

    let repository_create = http_call(
        &first,
        "pr_merge_watch",
        json!({"action":"create","repo":"example-owner/example-repo"}),
    )
    .await;
    assert_ne!(
        repository_create.is_error,
        Some(true),
        "{repository_create:?}"
    );
    let repository_create: Value =
        serde_json::from_str(&repository_create.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(repository_create["scope"], "repository");
    assert_eq!(repository_create["state"], "watching");
    assert!(repository_create.get("expires_at").is_none());
    let repository_watch_id = repository_create["watch_id"].as_str().unwrap();

    let repository_status = http_call(
        &second,
        "pr_merge_watch",
        json!({"action":"status","watch_id":repository_watch_id}),
    )
    .await;
    let repository_status: Value =
        serde_json::from_str(&repository_status.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(repository_status["scope"], "repository");
    assert_eq!(repository_status["state"], "watching");

    let watch_record = root.path().join("watch-record");
    tokio::time::timeout(Duration::from_secs(5), async {
        while std::fs::read_to_string(&watch_record)
            .unwrap_or_default()
            .matches("repository\n")
            .count()
            == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("repository watch performs its first native poll");
    first.close().await.unwrap();
    let calls_after_disconnect = std::fs::read_to_string(&watch_record)
        .unwrap_or_default()
        .matches("repository\n")
        .count();
    let after_session_disconnect = http_call(
        &second,
        "pr_merge_watch",
        json!({"action":"status","watch_id":repository_watch_id}),
    )
    .await;
    let after_session_disconnect: Value =
        serde_json::from_str(&after_session_disconnect.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(after_session_disconnect["state"], "watching");
    tokio::time::timeout(Duration::from_secs(5), async {
        while std::fs::read_to_string(&watch_record)
            .unwrap_or_default()
            .matches("repository\n")
            .count()
            <= calls_after_disconnect
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("repository polling continues after its HTTP session closes");
    let cancelled = http_call(
        &second,
        "pr_merge_watch",
        json!({"action":"cancel","watch_id":repository_watch_id}),
    )
    .await;
    assert_ne!(cancelled.is_error, Some(true), "{cancelled:?}");

    assert!(call(&second).await.is_success());
    assert_eq!(
        std::fs::read_to_string(root.path().join("record")).unwrap(),
        "call\ncall\n"
    );
    second.close().await.unwrap();
    server.kill().await.unwrap();
    server.wait().await.unwrap();
}

async fn connect(url: &str) -> RunningService<RoleClient, ()> {
    for _ in 0..100 {
        match ().serve(StreamableHttpClientTransport::from_uri(url.to_owned())).await {
            Ok(client) => return client,
            Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
    panic!("github-mcp HTTP endpoint did not become ready at {url}");
}

async fn call(client: &RunningService<RoleClient, ()>) -> CmdResult {
    let arguments =
        json!({"command":"issue", "args":["list"], "repo":"example-owner/example-repo"});
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        client.peer().call_tool(
            CallToolRequestParams::new("gh_command")
                .with_arguments(arguments.as_object().unwrap().clone()),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    command_response::decode_text(&result.content[0].as_text().unwrap().text).unwrap()
}

async fn http_call(
    client: &RunningService<RoleClient, ()>,
    name: &str,
    arguments: Value,
) -> rmcp::model::CallToolResult {
    client
        .peer()
        .call_tool(
            CallToolRequestParams::new(name.to_owned())
                .with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
        .unwrap()
}
