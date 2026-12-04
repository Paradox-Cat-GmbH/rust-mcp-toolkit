use reqwest::Url;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::{TlsAcceptor, rustls::ServerConfig};

#[path = "../../../cmd-mcp/tests/support/companion_path.rs"]
pub(crate) mod companion_path;
#[path = "openapi_fixture.rs"]
mod openapi_fixture;

pub(crate) const API_TOKEN: &str = "JIRA_JQL_FIXTURE_TOKEN_DO_NOT_LEAK";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Issue {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) summary: String,
}

impl Issue {
    pub(crate) fn new(
        id: impl Into<String>,
        key: impl Into<String>,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            key: key.into(),
            summary: summary.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RecordedRequest {
    pub(crate) method: String,
    pub(crate) target: String,
    pub(crate) authorization: Option<String>,
    pub(crate) query: HashMap<String, String>,
}

#[derive(Default)]
struct FixtureState {
    matches: HashMap<String, Vec<Issue>>,
    faults: HashMap<(String, usize), (&'static str, Vec<u8>)>,
}

pub(crate) struct JqlFixture {
    root: TempDir,
    pub(crate) site: String,
    openapi: openapi_fixture::OpenApiFixture,
    ca_path: PathBuf,
    state: Arc<Mutex<FixtureState>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    server: JoinHandle<()>,
}

impl JqlFixture {
    pub(crate) async fn start() -> Self {
        let openapi = openapi_fixture::OpenApiFixture::start().await;
        let root = TempDir::new_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        std::fs::create_dir(root.path().join("downloads")).unwrap();
        let certificate = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let ca_path = root.path().join("ca.pem");
        std::fs::write(&ca_path, certificate.cert.pem()).unwrap();
        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        let config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![certificate.cert.der().clone()],
                tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer::from(
                    certificate.signing_key.serialize_der(),
                )
                .into(),
            )
            .unwrap();
        let tls = TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        );
        let state = Arc::new(Mutex::new(FixtureState::default()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let server_state = Arc::clone(&state);
        let server_requests = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((socket, _)) = accepted else { continue };
                        let tls = tls.clone();
                        let state = Arc::clone(&server_state);
                        let requests = Arc::clone(&server_requests);
                        connections.spawn(async move {
                            serve_request(socket, tls, state, requests).await;
                        });
                    }
                    Some(_) = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        });
        Self {
            root,
            site,
            openapi,
            ca_path,
            state,
            requests,
            server,
        }
    }

    pub(crate) fn command(
        &self,
        poll_seconds: u64,
        timeout_seconds: u64,
    ) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
        command
            .args([
                "--openapi-url",
                self.openapi.url(),
                "--jira-site",
                &self.site,
                "--timeout-seconds",
            ])
            .arg(timeout_seconds.to_string())
            .args(["--jql-poll-seconds", &poll_seconds.to_string()])
            .args(["--jira-ca-cert"])
            .arg(&self.ca_path)
            .args(["--download-root"])
            .arg(self.root.path().join("downloads"))
            .env("JIRA_API_TOKEN", API_TOKEN)
            .env(
                "PATH",
                companion_path::path_with_companion(
                    env!("CARGO_BIN_EXE_jira-cli"),
                    std::env::var_os("PATH"),
                ),
            )
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        command
    }

    pub(crate) fn openapi_url(&self) -> &str {
        self.openapi.url()
    }

    pub(crate) fn set_matches(&self, jql: &str, issues: Vec<Issue>) {
        self.state
            .lock()
            .unwrap()
            .matches
            .insert(jql.to_owned(), issues);
    }

    pub(crate) fn fail_next_http(
        &self,
        jql: &str,
        start_at: usize,
        status: &'static str,
        body: Value,
    ) {
        self.state.lock().unwrap().faults.insert(
            (jql.to_owned(), start_at),
            (status, serde_json::to_vec(&body).unwrap()),
        );
    }

    pub(crate) fn fail_next_malformed(&self, jql: &str, start_at: usize) {
        self.state.lock().unwrap().faults.insert(
            (jql.to_owned(), start_at),
            ("200 OK", b"{malformed".to_vec()),
        );
    }

    pub(crate) fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }

    pub(crate) fn request_count(&self, jql: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.query.get("jql").is_some_and(|value| value == jql))
            .count()
    }
}

impl Drop for JqlFixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn serve_request(
    socket: tokio::net::TcpStream,
    tls: TlsAcceptor,
    state: Arc<Mutex<FixtureState>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
) {
    let Ok(mut stream) = tls.accept(socket).await else {
        return;
    };
    let mut input = Vec::new();
    let mut buffer = [0; 4096];
    let header_end = loop {
        if let Some(position) = input.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        let Ok(count) = stream.read(&mut buffer).await else {
            return;
        };
        if count == 0 || input.len() > 64 * 1024 {
            return;
        }
        input.extend_from_slice(&buffer[..count]);
    };
    let headers = String::from_utf8_lossy(&input[..header_end]);
    let Some(request_line) = headers.lines().next() else {
        return;
    };
    let mut request_parts = request_line.split_whitespace();
    let Some(method) = request_parts.next() else {
        return;
    };
    let Some(target) = request_parts.next() else {
        return;
    };
    let authorization = headers.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("authorization")
            .then(|| value.trim().to_owned())
    });
    let query = Url::parse(&format!("https://fixture.invalid{target}"))
        .ok()
        .map(|url| {
            url.query_pairs()
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    requests.lock().unwrap().push(RecordedRequest {
        method: method.to_owned(),
        target: target.to_owned(),
        authorization,
        query: query.clone(),
    });

    if method != "GET" || target.split('?').next() != Some("/rest/api/2/search") {
        respond(&mut stream, "404 Not Found", &[]).await;
        return;
    }
    let jql = query.get("jql").cloned().unwrap_or_default();
    let start_at = query
        .get("startAt")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let fault = state
        .lock()
        .unwrap()
        .faults
        .remove(&(jql.clone(), start_at));
    if let Some((status, body)) = fault {
        respond(&mut stream, status, &body).await;
        return;
    }

    let page_size = query
        .get("maxResults")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let body = {
        let state = state.lock().unwrap();
        let matches = state.matches.get(&jql).cloned().unwrap_or_default();
        let issues = matches
            .iter()
            .skip(start_at)
            .take(page_size)
            .map(|issue| {
                json!({
                    "id":issue.id,
                    "key":issue.key,
                    "fields":{"summary":issue.summary}
                })
            })
            .collect::<Vec<_>>();
        serde_json::to_vec(&json!({
            "startAt":start_at,
            "maxResults":page_size,
            "total":matches.len(),
            "issues":issues
        }))
        .unwrap()
    };
    respond(&mut stream, "200 OK", &body).await;
}

async fn respond(
    stream: &mut tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    status: &str,
    body: &[u8],
) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.shutdown().await;
}
