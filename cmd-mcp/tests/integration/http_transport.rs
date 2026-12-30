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

async fn start_http_server() -> (
    SocketAddr,
    Arc<AtomicUsize>,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    let address = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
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
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("shared HTTP server did not start listening at {address}");
}

fn initialize_message() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{
            "protocolVersion":HTTP_PROTOCOL_VERSION,"capabilities":{},
            "clientInfo":{"name":"cmd-http-e2e","version":"1"},
            "_meta":{"io.modelcontextprotocol/protocolVersion":HTTP_PROTOCOL_VERSION,"io.modelcontextprotocol/clientCapabilities":{}}
        }
    })
}

async fn post_json(
    address: SocketAddr,
    target: &str,
    hosts: &[&str],
    origin: Option<&str>,
    message: &serde_json::Value,
) -> (u16, String) {
    let body = message.to_string();
    let host_headers: String = hosts.iter().map(|v| format!("Host: {v}\r\n")).collect();
    let origin_header = origin
        .map(|v| format!("Origin: {v}\r\n"))
        .unwrap_or_default();
    let request = format!(
        "POST {target} HTTP/1.1\r\n{host_headers}{origin_header}Accept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    let response = String::from_utf8_lossy(&response).into_owned();
    let status = response
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap();
    (status, response)
}

async fn assert_rejected(
    address: SocketAddr,
    factories: &AtomicUsize,
    target: &str,
    hosts: &[&str],
    origin: Option<&str>,
    case: &str,
) {
    let before = factories.load(Ordering::SeqCst);
    let (status, response) = post_json(address, target, hosts, origin, &initialize_message()).await;
    assert!(
        (400..500).contains(&status),
        "{case}: got {status}: {response}"
    );
    assert_eq!(
        factories.load(Ordering::SeqCst),
        before,
        "{case}: reached factory"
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
    let docker_with_port = format!("host.docker.internal:{}", address.port());
    let upper_docker = format!("HOST.DOCKER.INTERNAL:{}", address.port());
    let ipv6_host = format!("[::1]:{}", address.port());

    for (idx, host) in [
        numeric_host.as_str(),
        "localhost",
        ipv6_host.as_str(),
        nonloopback_host.as_str(),
        "host.docker.internal",
        docker_with_port.as_str(),
        upper_docker.as_str(),
    ]
    .into_iter()
    .enumerate()
    {
        let (status, response) =
            post_json(address, "/mcp", &[host], None, &initialize_message()).await;
        assert_eq!(status, 200, "{host}: {response}");
        assert!(
            response.to_ascii_lowercase().contains("mcp-session-id:"),
            "{host}: {response}"
        );
        assert_eq!(factories.load(Ordering::SeqCst), idx + 1);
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
            Some(docker_with_port.clone()),
            Some("https://attacker.example".to_owned()),
        ),
    ] {
        let hosts: Vec<&str> = host.as_deref().into_iter().collect();
        assert_rejected(
            address,
            &factories,
            "/mcp",
            &hosts,
            origin.as_deref(),
            &format!("{host:?}/{origin:?}"),
        )
        .await;
    }

    assert_rejected(
        address,
        &factories,
        &format!("http://{numeric_host}/mcp"),
        &["host.docker.internal"],
        None,
        "mismatched URI",
    )
    .await;
    assert_rejected(
        address,
        &factories,
        "/mcp",
        &[&numeric_host, &numeric_host],
        None,
        "duplicate Host",
    )
    .await;

    let _ = shutdown.send(());
    timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
