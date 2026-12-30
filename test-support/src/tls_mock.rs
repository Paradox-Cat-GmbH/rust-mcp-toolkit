//! Shared loopback HTTPS (TLS + HTTP/1.1) mock server for REST black-box E2E tests.

use serde_json::Value;
use std::{
    future::Future,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

/// A synthetic HTTP/1.1 response emitted by [`TlsMockServer`].
#[derive(Clone, Debug)]
pub struct MockHttpResponse {
    pub status: String,
    pub content_type: String,
    pub extra_headers: String,
    pub body: Vec<u8>,
}

impl MockHttpResponse {
    pub fn json(status: impl Into<String>, value: &Value) -> Self {
        Self::bytes(status, "application/json", value.to_string().into_bytes())
    }

    pub fn text(
        status: impl Into<String>,
        content_type: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self::bytes(status, content_type, body.into().into_bytes())
    }

    pub fn bytes(
        status: impl Into<String>,
        content_type: impl Into<String>,
        body: Vec<u8>,
    ) -> Self {
        Self {
            status: status.into(),
            content_type: content_type.into(),
            extra_headers: String::new(),
            body,
        }
    }

    pub fn with_headers(mut self, headers: impl Into<String>) -> Self {
        self.extra_headers = headers.into();
        self
    }

    pub fn redirect(location: &str) -> Self {
        Self::text("302 Found", "text/plain", "").with_headers(format!("Location: {location}\r\n"))
    }
}

/// What a mock handler asks the TLS server connection task to do.
pub enum MockAction {
    Respond(MockHttpResponse),
    /// Write literal raw HTTP/1.1 bytes and close (e.g. truncated responses or omitted Content-Length).
    Raw(Vec<u8>),
    /// Write a partial response, then either wait for `release` (writing `raw_suffix`) or observe client disconnect.
    PartialAndWait {
        raw_prefix: Vec<u8>,
        raw_suffix: Vec<u8>,
        release: Arc<tokio::sync::Notify>,
        disconnected: Option<Arc<tokio::sync::Notify>>,
    },
    /// Stream large body chunks without allocating the whole response in one buffer.
    StreamChunks {
        status: String,
        content_type: String,
        content_length: usize,
        chunks: Vec<(Vec<u8>, usize)>,
    },
}

/// Parsed incoming HTTP/1.1 request passed to the mock handler.
pub struct MockRequest {
    pub raw: String,
    pub method: String,
    pub target: String,
    pub body: Vec<u8>,
}

impl MockRequest {
    pub fn url(&self) -> reqwest::Url {
        reqwest::Url::parse(&format!("https://localhost{}", self.target))
            .expect("valid request target URL")
    }
}

/// Generated loopback TLS CA + server certificate pair written to `ca_path`.
pub struct TlsCertBundle {
    pub ca_path: PathBuf,
    pub ca_pem: String,
    pub acceptor: TlsAcceptor,
}

/// Generate a self-signed test CA + leaf certificate with custom SANs.
pub fn generate_tls_bundle_with_sans(ca_path: PathBuf, sans: &[&str]) -> TlsCertBundle {
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();
    let ca_pem = ca_cert.pem();
    std::fs::write(&ca_path, &ca_pem).expect("write test CA pem");

    let sans: Vec<String> = sans.iter().map(|s| (*s).to_owned()).collect();
    let leaf_key = rcgen::KeyPair::generate().unwrap();
    let leaf_cert = rcgen::CertificateParams::new(sans)
        .unwrap()
        .signed_by(&leaf_key, &rcgen::Issuer::new(ca_params, ca_key))
        .unwrap();
    let server_config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_slice(leaf_cert.pem().as_bytes()).unwrap()],
            PrivateKeyDer::from_pem_slice(leaf_key.serialize_pem().as_bytes()).unwrap(),
        )
        .unwrap();
    TlsCertBundle {
        ca_path,
        ca_pem,
        acceptor: TlsAcceptor::from(Arc::new(server_config)),
    }
}

/// Generate a self-signed test CA + localhost/127.0.0.1 leaf certificate.
pub fn generate_tls_bundle(ca_path: PathBuf, include_ipv6: bool) -> TlsCertBundle {
    if include_ipv6 {
        generate_tls_bundle_with_sans(ca_path, &["localhost", "127.0.0.1", "::1"])
    } else {
        generate_tls_bundle_with_sans(ca_path, &["localhost", "127.0.0.1"])
    }
}

/// A loopback HTTPS server that records requests and delegates response generation.
pub struct TlsMockServer {
    pub site: String,
    pub requests: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl TlsMockServer {
    pub async fn start_sync<F>(acceptor: TlsAcceptor, handler: F) -> Self
    where
        F: Fn(MockRequest) -> MockAction + Send + Sync + 'static,
    {
        let handler = Arc::new(handler);
        Self::start(acceptor, move |req| {
            let h = Arc::clone(&handler);
            Box::pin(async move { h(req) })
        })
        .await
    }

    pub async fn start<F>(acceptor: TlsAcceptor, handler: F) -> Self
    where
        F: Fn(MockRequest) -> Pin<Box<dyn Future<Output = MockAction> + Send>>
            + Send
            + Sync
            + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        );
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let captured = captured.clone();
                let handler = handler.clone();
                tokio::spawn(async move {
                    let Ok(mut stream) = acceptor.accept(socket).await else {
                        return;
                    };
                    let Some(request) = read_http_request(&mut stream).await else {
                        return;
                    };
                    captured.lock().unwrap().push(request.raw.clone());
                    match handler(request).await {
                        MockAction::Respond(resp) => {
                            let header = format!(
                                "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n",
                                resp.status,
                                resp.content_type,
                                resp.body.len(),
                                resp.extra_headers
                            );
                            let _ = stream.write_all(header.as_bytes()).await;
                            let _ = stream.write_all(&resp.body).await;
                            let _ = stream.shutdown().await;
                        }
                        MockAction::Raw(bytes) => {
                            let _ = stream.write_all(&bytes).await;
                            let _ = stream.shutdown().await;
                        }
                        MockAction::PartialAndWait {
                            raw_prefix,
                            raw_suffix,
                            release,
                            disconnected,
                        } => {
                            if stream.write_all(&raw_prefix).await.is_err() {
                                if let Some(notify) = disconnected {
                                    notify.notify_one();
                                }
                                return;
                            }
                            let _ = stream.flush().await;
                            let mut probe = [0u8; 64];
                            tokio::select! {
                                () = release.notified() => {
                                    if !raw_suffix.is_empty() {
                                        let _ = stream.write_all(&raw_suffix).await;
                                    }
                                    let _ = stream.shutdown().await;
                                }
                                read = stream.read(&mut probe) => {
                                    let _ = read;
                                    if let Some(notify) = disconnected {
                                        notify.notify_one();
                                    }
                                }
                            }
                        }
                        MockAction::StreamChunks {
                            status,
                            content_type,
                            content_length,
                            chunks,
                        } => {
                            let header = format!(
                                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {content_length}\r\nConnection: close\r\n\r\n"
                            );
                            if stream.write_all(header.as_bytes()).await.is_err() {
                                return;
                            }
                            for (chunk, repeat) in chunks {
                                for _ in 0..repeat {
                                    if stream.write_all(&chunk).await.is_err() {
                                        return;
                                    }
                                }
                            }
                            let _ = stream.shutdown().await;
                        }
                    }
                });
            }
        });
        Self {
            site,
            requests,
            task,
        }
    }

    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    pub fn clear_requests(&self) {
        self.requests.lock().unwrap().clear();
    }
}

/// Parse the target path and query string from a recorded raw HTTP/1.1 request.
pub fn parse_request_url(request: &str) -> reqwest::Url {
    reqwest::Url::parse(&format!(
        "https://localhost{}",
        request.split_whitespace().nth(1).unwrap()
    ))
    .unwrap()
}

/// Extract a decoded query parameter from a recorded raw HTTP/1.1 request.
pub fn query_param(request: &str, key: &str) -> String {
    parse_request_url(request)
        .query_pairs()
        .find(|(k, _)| k == key)
        .unwrap_or_else(|| panic!("missing query parameter {key} in {request}"))
        .1
        .into_owned()
}

/// Stream a response body 1 byte above `cmd_mcp::OUTPUT_LIMIT` without one giant allocation.
pub fn overflow_stream_action(prefix: &[u8], tail: &[u8]) -> MockAction {
    let total = cmd_mcp::OUTPUT_LIMIT + 1;
    let filler = total - prefix.len() - tail.len();
    let full = filler / (256 * 1024);
    let rem = filler % (256 * 1024);
    MockAction::StreamChunks {
        status: "200 OK".into(),
        content_type: "application/json".into(),
        content_length: total,
        chunks: vec![
            (prefix.to_vec(), 1),
            (vec![b'x'; 256 * 1024], full),
            (vec![b'x'; rem], usize::from(rem > 0)),
            (tail.to_vec(), 1),
        ],
    }
}

/// Assert that an oversized REST response YAML output reports overflow and a redacted tail.
pub fn assert_overflow_yaml(path: &Path, heading: &str, secret: &str) {
    let mut file = std::fs::File::open(path).unwrap();
    let (mut head, mut tail) = (vec![0; 4096], vec![0; 8192]);
    file.read_exact(&mut head).unwrap();
    file.seek(SeekFrom::End(-8192)).unwrap();
    file.read_exact(&mut tail).unwrap();
    let (head, tail) = (
        String::from_utf8(head).unwrap(),
        String::from_utf8(tail).unwrap(),
    );
    assert!(
        head.contains(heading)
            && head.contains("body exceeds 16 MiB")
            && head.contains("incomplete response tail")
    );
    assert!(tail.contains("overflow-tail-marker") && tail.contains("[REDACTED]"));
    assert!(
        !head.contains(secret)
            && !tail.contains(secret)
            && !head.lines().any(|l| l.starts_with("data:"))
    );
}

/// Partial JSON HTTP/1.1 response that stalls until dropped or released.
pub fn stalled_json_action() -> MockAction {
    MockAction::PartialAndWait {
        raw_prefix:
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{"
                .to_vec(),
        raw_suffix: Vec::new(),
        release: Arc::new(tokio::sync::Notify::new()),
        disconnected: None,
    }
}

/// Truncated JSON HTTP/1.1 response that closes immediately after `{`.
pub fn truncated_json_action() -> MockAction {
    MockAction::Raw(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{"
            .to_vec(),
    )
}

impl Drop for TlsMockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn read_http_request(
    stream: &mut tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
) -> Option<MockRequest> {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = stream.read(&mut buf).await.ok()?;
        if n == 0 || bytes.len() > 65_536 {
            return None;
        }
        bytes.extend_from_slice(&buf[..n]);
    };
    let header_text = String::from_utf8(bytes[..header_end].to_vec()).ok()?;
    let content_length = header_text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while bytes.len() < header_end + content_length {
        let n = stream.read(&mut buf).await.ok()?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let body = bytes[header_end..bytes.len().min(header_end + content_length)].to_vec();
    let mut first = header_text.lines().next()?.split_whitespace();
    let method = first.next()?.to_owned();
    let target = first.next()?.to_owned();
    let raw = if body.is_empty() {
        header_text
    } else {
        format!("{header_text}{}", String::from_utf8_lossy(&body))
    };
    Some(MockRequest {
        raw,
        method,
        target,
        body,
    })
}
