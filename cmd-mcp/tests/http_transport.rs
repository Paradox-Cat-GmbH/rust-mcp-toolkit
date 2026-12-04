#![forbid(unsafe_code)]

use rmcp::{
    ServerHandler,
    model::{ServerCapabilities, ServerConfig},
};
use std::{
    net::{SocketAddr, TcpListener},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
    time::timeout,
};

const HTTP_PROTOCOL_VERSION: &str = "2025-11-25";

#[derive(Clone)]
struct ProbeServer;

impl ServerHandler for ProbeServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

fn available_loopback_address() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("reserve a loopback port");
    listener.local_addr().expect("read reserved address")
}

async fn start_http_server() -> (
    SocketAddr,
    Arc<AtomicUsize>,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    let address = available_loopback_address();
    let bind = address.to_string();
    let factories = Arc::new(AtomicUsize::new(0));
    let server_factories = Arc::clone(&factories);
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        cmd_mcp::serve_http_with_shutdown(
            &bind,
            "cmd-mcp-http-e2e",
            move || {
                server_factories.fetch_add(1, Ordering::SeqCst);
                Ok(ProbeServer)
            },
            async move {
                let _ = shutdown_rx.await;
            },
        )
        .await
    });

    for _ in 0..100 {
        if TcpStream::connect(address).await.is_ok() {
            return (address, factories, shutdown_tx, server);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("shared HTTP server did not start listening at {address}");
}

fn initialize_message() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc":"2.0",
        "id":1,
        "method":"initialize",
        "params":{
            "protocolVersion":HTTP_PROTOCOL_VERSION,
            "capabilities":{},
            "clientInfo":{"name":"cmd-http-e2e","version":"1"},
            "_meta":{
                "io.modelcontextprotocol/protocolVersion":HTTP_PROTOCOL_VERSION,
                "io.modelcontextprotocol/clientCapabilities":{}
            }
        }
    })
}

async fn post_json(
    address: SocketAddr,
    request_target: &str,
    hosts: &[&str],
    origin: Option<&str>,
    message: &serde_json::Value,
) -> (u16, String) {
    let body = message.to_string();
    let host_headers = hosts
        .iter()
        .map(|value| format!("Host: {value}\r\n"))
        .collect::<String>();
    let origin_header = origin
        .map(|value| format!("Origin: {value}\r\n"))
        .unwrap_or_default();
    let request = format!(
        "POST {request_target} HTTP/1.1\r\n{host_headers}{origin_header}Accept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );

    let mut stream = TcpStream::connect(address)
        .await
        .unwrap_or_else(|error| panic!("connect to production HTTP server at {address}: {error}"));
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write production HTTP request");

    let mut response = Vec::new();
    timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("read HTTP response before timeout")
        .expect("read HTTP response");
    let response = String::from_utf8_lossy(&response).into_owned();
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("invalid HTTP response: {response:?}; request: {request:?}"));
    (status, response)
}

async fn assert_rejected_initialize_before_factory(
    address: SocketAddr,
    factories: &AtomicUsize,
    request_target: &str,
    hosts: &[&str],
    origin: Option<&str>,
    case: &str,
) {
    let factory_count_before = factories.load(Ordering::SeqCst);
    let (status, response) = post_json(
        address,
        request_target,
        hosts,
        origin,
        &initialize_message(),
    )
    .await;
    assert!(
        (400..500).contains(&status),
        "{case}: expected 4xx for rejected initialize, got {status}: {response}"
    );
    assert_eq!(
        factories.load(Ordering::SeqCst),
        factory_count_before,
        "{case}: rejected initialize reached the per-session factory"
    );
}

// Requirement: (CMD-011) | specs/cmd/spec.md#requirement-cmd-011-streamable-http-serving
// Shared HTTP checks accept the exact Docker alias and reject other DNS, malformed Host values and every Origin before session dispatch.
// Scenario: (CMD-011-c) | specs/cmd/spec.md#scenario-host-and-origin-headers-fail-closed
// Localhost, numeric IPs and case-insensitive host.docker.internal authorities initialize; other DNS, invalid/mismatched/malformed/missing/duplicate Host and every Origin receive 4xx before the per-session factory.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// The shared Streamable HTTP endpoint validates request authority without restricting explicit numeric binds.
// Scenario: (TRANS-002-d) | specs/transport/spec.md#scenario-host-and-origin-headers-fail-before-mcp-dispatch
// Valid localhost, numeric-IP and exact Docker-alias Host authorities work while other DNS, malformed/missing/duplicate/mismatched Host, invalid ports and present Origin fail before session dispatch.
// Proves: the production shared Streamable HTTP server accepts localhost, numeric-IP and exact case-insensitive host.docker.internal authorities with optional ports, rejects other DNS authorities and every malformed or hostile header before its per-session factory, and leaves accepted requests usable.
// Flow: reserve an ephemeral loopback port, start cmd_mcp::serve_http_with_shutdown with an instrumented per-session factory, issue real HTTP initialize requests over TCP with accepted authorities, lookalikes, invalid ports, missing/duplicate/malformed/mismatched Host and Origin headers, assert successful sessions or 4xx responses with unchanged factory counts for rejected requests, send the shutdown signal, and await the server task.
#[tokio::test]
async fn shared_http_host_and_origin_policy_precedes_session_creation() {
    let (address, factories, shutdown, server) = start_http_server().await;
    let numeric_host = format!("127.0.0.1:{}", address.port());
    let nonloopback_host = format!("203.0.113.7:{}", address.port());
    let localhost_host = "localhost".to_owned();
    let docker_alias_host = "host.docker.internal".to_owned();
    let docker_alias_with_port = format!("host.docker.internal:{}", address.port());
    let uppercase_docker_alias_with_port = format!("HOST.DOCKER.INTERNAL:{}", address.port());
    let ipv6_host = format!("[::1]:{}", address.port());

    for (case, host, expected_factories) in [
        ("numeric", numeric_host.as_str(), 1),
        ("localhost", localhost_host.as_str(), 2),
        ("IPv6", ipv6_host.as_str(), 3),
        ("nonloopback numeric", nonloopback_host.as_str(), 4),
        ("Docker alias without port", docker_alias_host.as_str(), 5),
        ("Docker alias with port", docker_alias_with_port.as_str(), 6),
        (
            "uppercase Docker alias with port",
            uppercase_docker_alias_with_port.as_str(),
            7,
        ),
    ] {
        let (status, response) =
            post_json(address, "/mcp", &[host], None, &initialize_message()).await;
        assert_eq!(status, 200, "{case}: {response}");
        assert!(
            response.to_ascii_lowercase().contains("mcp-session-id:"),
            "{case}: {response}"
        );
        assert_eq!(factories.load(Ordering::SeqCst), expected_factories);
    }

    for (host, origin) in [
        (Some("rebind.attacker.example".to_owned()), None),
        (Some("host.docker.internal.example".to_owned()), None),
        (Some("not-host.docker.internal".to_owned()), None),
        (Some("host.docker.internal:0".to_owned()), None),
        (Some("host.docker.internal:65536".to_owned()), None),
        (Some("host.docker.internal:not-a-port".to_owned()), None),
        (Some(format!("operator@localhost:{}", address.port())), None),
        (Some("127.0.0.1:70000".to_owned()), None),
        (None, None),
        (
            Some(docker_alias_with_port.clone()),
            Some("https://attacker.example".to_owned()),
        ),
    ] {
        let host_headers = host.as_deref().into_iter().collect::<Vec<_>>();
        let case = format!("host={host:?}, origin={origin:?}");
        assert_rejected_initialize_before_factory(
            address,
            factories.as_ref(),
            "/mcp",
            &host_headers,
            origin.as_deref(),
            &case,
        )
        .await;
    }

    let mismatch_target = format!("http://{numeric_host}/mcp");
    assert_rejected_initialize_before_factory(
        address,
        factories.as_ref(),
        &mismatch_target,
        &[&docker_alias_host],
        None,
        "mismatched URI authority",
    )
    .await;

    assert_rejected_initialize_before_factory(
        address,
        factories.as_ref(),
        "/mcp",
        &[&numeric_host, &numeric_host],
        None,
        "duplicate Host",
    )
    .await;

    let _ = shutdown.send(());
    timeout(Duration::from_secs(5), server)
        .await
        .expect("HTTP server shutdown timeout")
        .expect("HTTP server task")
        .expect("HTTP server shutdown cleanly");
}
