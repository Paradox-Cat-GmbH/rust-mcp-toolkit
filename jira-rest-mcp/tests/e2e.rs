//! Black-box evidence through the production MCP binary and controlled HTTPS.
#![expect(
    clippy::too_many_lines,
    reason = "consolidated end-to-end scenarios are long by design"
)]
#![cfg(unix)]
#[path = "../../cmd-mcp/tests/support/companion_path.rs"]
mod companion_path;
#[path = "../../cmd-mcp/tests/support/git_fixture.rs"]
mod git_fixture;
#[path = "support/openapi_fixture.rs"]
mod openapi_fixture;
#[path = "../../cmd-mcp/tests/support/cli_response.rs"]
mod structured_response;
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
    transport::TokioChildProcess,
};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{Read, Seek, SeekFrom},
    net::{IpAddr, Ipv6Addr},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type Client = RunningService<RoleClient, ()>;
const OVERFLOW_JSON_PREFIX: &[u8] = br#"{"large":""#;
const OVERFLOW_JSON_TAIL: &[u8] = b"fixture-secret overflow-tail-marker\"}";

struct RecordingCompanion {
    path: OsString,
    log: PathBuf,
}

fn recording_companion(root: &Path) -> RecordingCompanion {
    let bin = root.join("recording-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let companion = bin.join("jira-cli");
    std::fs::write(
        &companion,
        b"#!/bin/sh\nprintf '\\n--- invocation ---\\n' >> \"$JIRA_CLI_ARGV_LOG\"\nprintf '%s\\n' \"$@\" >> \"$JIRA_CLI_ARGV_LOG\"\nexec \"$JIRA_CLI_REAL\" \"$@\"\n",
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&companion).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&companion, permissions).unwrap();

    let mut paths = vec![bin];
    if let Some(inherited) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&inherited));
    }
    RecordingCompanion {
        path: std::env::join_paths(paths).unwrap(),
        log: root.join("jira-cli-argv.log"),
    }
}

fn recorded_cli_invocations(log: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(log)
        .unwrap()
        .split("\n--- invocation ---\n")
        .filter(|invocation| !invocation.is_empty())
        .map(|invocation| invocation.lines().map(str::to_owned).collect())
        .collect()
}

async fn wire_call(client: &Client, name: &str, args: Value) -> Value {
    let result = tokio::time::timeout(
        Duration::from_secs(120),
        client.peer().call_tool(
            CallToolRequestParams::new("jira_command").with_arguments(
                structured_response::arguments(name, args)
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let wire = serde_json::to_value(&result).unwrap();
    for content in wire["content"].as_array().unwrap() {
        if let Some(text) = content["text"].as_str() {
            assert!(text.len() <= cmd_mcp::OUTPUT_LIMIT);
        }
    }
    structured_response::decode(&result).unwrap()
}

async fn call(client: &Client, name: &str, args: Value) -> Value {
    let result = wire_call(client, name, args).await;
    if result.get("error").is_none() {
        assert!(
            result.get("output").is_none(),
            "JSON must not be string-wrapped"
        );
    }
    result
}

async fn call_literal(client: &Client, args: Vec<String>) -> Value {
    wire_call(client, "jira_command", json!({"args":args})).await
}

fn native_catalog(source_url: &str, timeout_seconds: u64) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"));
    command
        .args(["--openapi-url", source_url, "--timeout-seconds"])
        .arg(timeout_seconds.to_string())
        .arg("catalog")
        .env_remove("JIRA_API_TOKEN")
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("http_proxy", "http://127.0.0.1:1")
        .kill_on_drop(true);
    command
}

async fn run_native_catalog(source_url: &str, timeout_seconds: u64) -> std::process::Output {
    tokio::time::timeout(
        Duration::from_secs(15),
        native_catalog(source_url, timeout_seconds).output(),
    )
    .await
    .unwrap()
    .unwrap()
}

fn process_text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}
async fn rejected_schema(client: &Client, name: &str, args: Value) {
    if name == "jira_get" {
        let result = call(client, name, args).await;
        assert!(result["error"].is_string(), "{result}");
        return;
    }
    let result = client
        .peer()
        .call_tool(
            CallToolRequestParams::new(
                (if name == "jira_get" {
                    "jira_command"
                } else {
                    name
                })
                .to_owned(),
            )
            .with_arguments(args.as_object().unwrap().clone()),
        )
        .await;
    assert!(result.is_err() || result.unwrap().is_error == Some(true));
}

struct Fixture {
    root: TempDir,
    site: String,
    foreign: String,
    openapi: openapi_fixture::OpenApiFixture,
    requests: Arc<Mutex<Vec<String>>>,
    identity_response: Arc<Mutex<MockResponse>>,
    assignment_response: Arc<Mutex<MockResponse>>,
    stall_identity: Arc<AtomicBool>,
    stall_assignment: Arc<AtomicBool>,
    identity_delay: Arc<Mutex<Duration>>,
    identity_requested: Arc<tokio::sync::Notify>,
    assignment_requested: Arc<tokio::sync::Notify>,
    release_identity: Arc<tokio::sync::Notify>,
    release_assignment: Arc<tokio::sync::Notify>,
    closed_identity: Arc<tokio::sync::Notify>,
    closed_assignment: Arc<tokio::sync::Notify>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    release_download: Arc<tokio::sync::Notify>,
    closed_download: Arc<tokio::sync::Notify>,
}

#[derive(Clone)]
struct MockResponse {
    status: &'static str,
    content_type: &'static str,
    extra_headers: String,
    body: Vec<u8>,
}
impl MockResponse {
    fn json(status: &'static str, body: Value) -> Self {
        Self {
            status,
            content_type: "application/json",
            extra_headers: String::new(),
            body: serde_json::to_vec(&body).unwrap(),
        }
    }
    fn raw(
        status: &'static str,
        content_type: &'static str,
        extra_headers: impl Into<String>,
        body: Vec<u8>,
    ) -> Self {
        Self {
            status,
            content_type,
            extra_headers: extra_headers.into(),
            body,
        }
    }
    fn no_content() -> Self {
        Self::raw("204 No Content", "application/json", "", Vec::new())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
        self.release_identity.notify_one();
        self.release_assignment.notify_one();
    }
}
impl Fixture {
    async fn start() -> Self {
        let openapi = openapi_fixture::OpenApiFixture::start().await;
        let root = TempDir::new_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        std::fs::create_dir(root.path().join("downloads")).unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        std::fs::write(root.path().join("ca.pem"), cert.cert.pem()).unwrap();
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
        let rogue = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        );
        let foreign = format!("https://localhost:{}", rogue.local_addr().unwrap().port());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let identity_response = Arc::new(Mutex::new(MockResponse::json(
            "200 OK",
            json!({"name":"fixture-reader","active":true}),
        )));
        let assignment_response = Arc::new(Mutex::new(MockResponse::no_content()));
        let stall_identity = Arc::new(AtomicBool::new(false));
        let stall_assignment = Arc::new(AtomicBool::new(false));
        let identity_delay = Arc::new(Mutex::new(Duration::ZERO));
        let identity_requested = Arc::new(tokio::sync::Notify::new());
        let assignment_requested = Arc::new(tokio::sync::Notify::new());
        let release_identity = Arc::new(tokio::sync::Notify::new());
        let release_assignment = Arc::new(tokio::sync::Notify::new());
        let closed_identity = Arc::new(tokio::sync::Notify::new());
        let closed_assignment = Arc::new(tokio::sync::Notify::new());
        let release_download = Arc::new(tokio::sync::Notify::new());
        let closed_download = Arc::new(tokio::sync::Notify::new());
        let mut tasks = Vec::new();
        for (listener, role) in [(listener, "JIRA"), (rogue, "ROGUE")] {
            let tls = tls.clone();
            let log = requests.clone();
            let identity_response = identity_response.clone();
            let assignment_response = assignment_response.clone();
            let stall_identity = stall_identity.clone();
            let stall_assignment = stall_assignment.clone();
            let identity_delay = identity_delay.clone();
            let identity_requested = identity_requested.clone();
            let assignment_requested = assignment_requested.clone();
            let release_identity = release_identity.clone();
            let release_assignment = release_assignment.clone();
            let closed_identity = closed_identity.clone();
            let closed_assignment = closed_assignment.clone();
            let origin = site.clone();
            let foreign = foreign.clone();
            let release_download = release_download.clone();
            let closed_download = closed_download.clone();
            tasks.push(tokio::spawn(async move {
                 loop {
                     let Ok((socket,_)) = listener.accept().await else { break; };
                     let tls = tls.clone(); let log = log.clone(); let origin = origin.clone(); let foreign = foreign.clone(); let release_download = release_download.clone(); let closed_download = closed_download.clone();
                      let identity_response = identity_response.clone(); let assignment_response = assignment_response.clone(); let stall_identity = stall_identity.clone(); let stall_assignment = stall_assignment.clone();
                      let identity_delay = identity_delay.clone();
                      let identity_requested = identity_requested.clone(); let assignment_requested = assignment_requested.clone(); let release_identity = release_identity.clone(); let release_assignment = release_assignment.clone();
                      let closed_identity = closed_identity.clone(); let closed_assignment = closed_assignment.clone();
                      tokio::spawn(async move {
                        let Ok(mut stream) = tls.accept(socket).await else { return; };
                        let mut input = Vec::new(); let mut buffer = [0;4096];
                        let header_end = loop {
                            if let Some(position) = input.windows(4).position(|w| w == b"\r\n\r\n") {
                                break position;
                            }
                            let Ok(n)=stream.read(&mut buffer).await else { return; };
                            if n==0 || input.len()>65536 { return; } input.extend_from_slice(&buffer[..n]);
                        };
                        let headers = String::from_utf8_lossy(&input[..header_end]).into_owned();
                        let content_length = headers.lines().skip(1).find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        }).unwrap_or(0);
                        let body_start = header_end + 4;
                        while input.len() < body_start + content_length {
                            let Ok(n)=stream.read(&mut buffer).await else { return; };
                            if n==0 || input.len()>131072 { return; } input.extend_from_slice(&buffer[..n]);
                        }
                        let request_line = headers.lines().next().unwrap();
                        let mut request_parts = request_line.split_whitespace();
                        let method = request_parts.next().unwrap();
                        let target = request_parts.next().unwrap().to_owned();
                        let request_body = &input[body_start..body_start + content_length];
                        let request = format!(
                            "{headers}\r\n\r\n{}",
                            String::from_utf8_lossy(request_body)
                        );
                        log.lock().unwrap().push(format!("{role}: {request}"));
                        if role == "JIRA" && method == "GET" && target == "/rest/api/2/myself" && stall_identity.load(Ordering::Acquire) {
                            identity_requested.notify_one();
                            let mut closed = [0; 1];
                            tokio::select! {
                                _ = release_identity.notified() => {},
                                _ = stream.read(&mut closed) => {
                                    closed_identity.notify_one();
                                    return;
                                },
                            }
                            return;
                        }
                        if role == "JIRA" && method == "PUT" && target.starts_with("/rest/api/2/issue/") && target.ends_with("/assignee") && stall_assignment.load(Ordering::Acquire) {
                            assignment_requested.notify_one();
                            let mut closed = [0; 1];
                            tokio::select! {
                                _ = release_assignment.notified() => {},
                                _ = stream.read(&mut closed) => {
                                    closed_assignment.notify_one();
                                    return;
                                },
                            }
                            return;
                        }
                        if role == "JIRA" && method == "GET" && target == "/rest/api/2/priority/response-overflow" {
                            let body_length = cmd_mcp::OUTPUT_LIMIT + 1;
                            let filler_length = body_length - OVERFLOW_JSON_PREFIX.len() - OVERFLOW_JSON_TAIL.len();
                            let header = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {body_length}\r\nConnection: close\r\n\r\n");
                            if stream.write_all(header.as_bytes()).await.is_err()
                                || stream.write_all(OVERFLOW_JSON_PREFIX).await.is_err()
                            {
                                return;
                            }
                            let chunk = [b'x'; 256 * 1024];
                            let mut remaining = filler_length;
                            while remaining > 0 {
                                let size = remaining.min(chunk.len());
                                if stream.write_all(&chunk[..size]).await.is_err() {
                                    return;
                                }
                                remaining -= size;
                            }
                            if stream.write_all(OVERFLOW_JSON_TAIL).await.is_ok() {
                                let _ = stream.shutdown().await;
                            }
                            return;
                        }
                        let mut status = "200 OK"; let mut kind = "application/json"; let mut extra = String::new();
                        let mut known_length = true;
                        let body = if role == "JIRA" && method == "GET" && target == "/rest/api/2/myself" {
                            let delay = *identity_delay.lock().unwrap();
                            if !delay.is_zero() {
                                tokio::time::sleep(delay).await;
                            }
                            let response = identity_response.lock().unwrap().clone();
                            status = response.status;
                            kind = response.content_type;
                            extra = response.extra_headers;
                            known_length = status != "204 No Content";
                            response.body
                        } else if role == "JIRA" && method == "PUT" && target.starts_with("/rest/api/2/issue/") && target.ends_with("/assignee") {
                            let response = assignment_response.lock().unwrap().clone();
                            status = response.status;
                            kind = response.content_type;
                            extra = response.extra_headers;
                            known_length = status != "204 No Content";
                            response.body
                        } else if target.contains("/attachment/") && target.starts_with("/rest/") {
                            let id = target.rsplit('/').next().unwrap();
                            let content = match id {
                                "5" => format!("{foreign}/secure/attachment/5/proof.bin"),
                                "6" => format!("{origin}/rest/api/2/myself"),
                                "7" => format!("{origin}/secure/attachment/7/a%2fb"),
                                "8" => format!("{origin}/secure/attachment/8/a?x=y"),
                                _ => format!("{origin}/secure/attachment/{id}/proof.bin"),
                            };
                            serde_json::to_vec(&json!({"id":id,"content":content})).unwrap()
                        } else if target.starts_with("/secure/attachment/2/") {
                            kind="application/octet-stream"; known_length=false; vec![42;25*1024*1024+1]
                        } else if target.starts_with("/secure/attachment/3/") || target.contains("/slow") {
                            let _=stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 100\r\nConnection: close\r\n\r\npartial").await;
                            tokio::time::sleep(Duration::from_secs(4)).await; return;
                        } else if target.starts_with("/secure/attachment/4/") {
                            let _=stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 100\r\nConnection: close\r\n\r\npartial").await; return;
                        } else if target.starts_with("/secure/attachment/9/") || target.contains("/redirect-test") {
                            status="302 Found"; extra=format!("Location: {foreign}/capture\r\n"); Vec::new()
                        } else if target.starts_with("/secure/attachment/10/") {
                            kind="text/html"; b"<html>fixture attachment; do not execute</html>".to_vec()
                        } else if ["11", "12", "13"].iter().any(|id| target.starts_with(&format!("/secure/attachment/{id}/"))) {
                            let complete = target.starts_with("/secure/attachment/11/");
                            let length = if complete {14} else {100};
                            let header = format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {length}\r\nConnection: close\r\n\r\npartial");
                            let _=stream.write_all(header.as_bytes()).await;
                            let mut closed = [0u8; 1];
                            tokio::select! {
                                _ = release_download.notified() => {},
                                _ = stream.read(&mut closed) => { closed_download.notify_one(); return; },
                            }
                            if complete { let _=stream.write_all(b"ending!").await; }
                            if target.starts_with("/secure/attachment/13/") { tokio::time::sleep(Duration::from_secs(4)).await; }
                            let _=stream.shutdown().await; return;
                        } else if target.starts_with("/secure/") || target.contains("/binary") {
                            kind="application/octet-stream"; vec![0,1,2,255]
                        } else if target.contains("/failure") {
                            status="403 Forbidden"; b"fixture-secret".to_vec()
                        } else if target.contains("diagnostic-large") {
                            status="400 Bad Request"; serde_json::to_vec(&json!({"errorMessages":["validation detail ".repeat(1500)]})).unwrap()
                        } else if target.contains("diagnostic-overflow") {
                            status="400 Bad Request"; vec![b'x';64*1024+1]
                        } else if target.contains("diagnostic-html") {
                            status="400 Bad Request"; kind="text/html"; b"<html>private content fixture-secret</html>".to_vec()
                        } else if target.contains("diagnostic-malformed") {
                            status="400 Bad Request"; b"{broken fixture-secret".to_vec()
                        } else if target.contains("diagnostic") {
                            status="400 Bad Request";
                             br#"{"errorMessages":["Unknown function commentedBy; fixture-reader; fixture%2Dreader; fixture\u002dsecret; fixture%2Dsecret; Bearer another-secret; https://user:password@example.org/path?q=private-query"],"errors":{"jql":"Invalid syntax near fixture-reader","maxResults":"Invalid parameter value"},"request":"unrelated-private-data","stackTrace":"withheld"}"#.to_vec()
                        } else if target.contains("/wire-large") {
                            kind="text/plain"; vec![b'x';2*1024*1024+1]
                        } else if target.contains("/retained") {
                            serde_json::to_vec(&json!({"rows":(0..320).map(|i| json!({"index":i,"displayName":"Fixture User","message":format!("readable-λ-{i:03}-{}", "z".repeat(80)),"secret":"fixture-secret"})).collect::<Vec<_>>(),"fixture-secret":"fixture-secret"})).unwrap()
                        } else if target.contains("/table") {
                             serde_json::to_vec(&json!({"body":format!("fixture_report:\n|column|{}|\n|value|end|", " ".repeat(20000))})).unwrap()
                        } else if target.contains("/giant") {
                            serde_json::to_vec(&json!({"giant":"x".repeat(1100000)})).unwrap()
                         } else if target.contains("/large") {
                             serde_json::to_vec(&json!({"large":"λ🚀".repeat(7000)})).unwrap()
                         } else if target.contains("/key-collision") {
                             br#"{"redactionProbe":{"prefix-fixture-secret-suffix":"collision-private-value","prefix-[REDACTED]-suffix":"existing-redacted-value"},"safe":"success-only-data"}"#.to_vec()
                         } else if target.contains("/escaped") {
                            br#"{"token":"fixture\u002dsecret","fixture\u002dsecret":"fixture\u002dsecret"}"#.to_vec()
                        } else if target.contains("/malformed") {
                            b"{broken".to_vec()
                        } else if target.contains("/text") {
                            kind="text/plain"; b"hello fixture-secret".to_vec()
                        } else if target.starts_with("/rest/api/2/search?")
                            && target.contains("fields=summary")
                            && target.contains("maxResults=100")
                        {
                            serde_json::to_vec(&json!({"startAt":0,"maxResults":100,"total":0,"issues":[]})).unwrap()
                        } else {
                            serde_json::to_vec(&json!({"key":"TEST-123","summary":"fixture-secret","startAt":0,"maxResults":1})).unwrap()
                        };
                        let length=if known_length {format!("Content-Length: {}\r\n",body.len())} else {String::new()};
                        let header=format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n{extra}{length}Connection: close\r\n\r\n");
                        if stream.write_all(header.as_bytes()).await.is_ok() { let _=stream.write_all(&body).await; }
                        let _=stream.shutdown().await;
                    });
                }
            }));
        }
        Self {
            root,
            site,
            foreign,
            openapi,
            requests,
            identity_response,
            assignment_response,
            stall_identity,
            stall_assignment,
            identity_delay,
            identity_requested,
            assignment_requested,
            release_identity,
            release_assignment,
            closed_identity,
            closed_assignment,
            tasks,
            release_download,
            closed_download,
        }
    }
    fn command(&self, ca: bool) -> tokio::process::Command {
        self.command_with_root(ca, true)
    }
    fn command_with_root(&self, ca: bool, explicit_root: bool) -> tokio::process::Command {
        self.command_with_timeout(ca, explicit_root, 1)
    }
    fn command_with_timeout(
        &self,
        ca: bool,
        explicit_root: bool,
        timeout: u64,
    ) -> tokio::process::Command {
        let download_root = explicit_root.then(|| self.root.path().join("downloads"));
        self.command_at(ca, self.root.path(), download_root.as_deref(), timeout)
    }
    fn command_at(
        &self,
        ca: bool,
        startup_root: &Path,
        download_root: Option<&Path>,
        timeout: u64,
    ) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
        cmd.args([
            "--openapi-url",
            self.openapi.url(),
            "--jira-site",
            &self.site,
        ])
        .arg("--timeout-seconds")
        .arg(timeout.to_string())
        .current_dir(startup_root)
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_jira-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .env("JIRA_API_TOKEN", "fixture-secret")
        .env("HTTPS_PROXY", "http://127.0.0.1:1");
        if let Some(download_root) = download_root {
            cmd.arg("--download-root").arg(download_root);
        }
        if ca {
            cmd.arg("--jira-ca-cert")
                .arg(self.root.path().join("ca.pem"));
        }
        cmd
    }
    fn write_command_with_timeout(
        &self,
        ca: bool,
        explicit_root: bool,
        timeout: u64,
    ) -> tokio::process::Command {
        let mut cmd = self.command_with_timeout(ca, explicit_root, timeout);
        cmd.arg("--write");
        cmd
    }
    fn native_cli(&self, write: bool, timeout: u64) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"));
        cmd.args([
            "--openapi-url",
            self.openapi.url(),
            "--jira-site",
            &self.site,
            "--timeout-seconds",
        ])
        .arg(timeout.to_string())
        .arg("--jira-ca-cert")
        .arg(self.root.path().join("ca.pem"))
        .current_dir(self.root.path())
        .env("JIRA_API_TOKEN", "fixture-secret")
        .env("HTTPS_PROXY", "http://127.0.0.1:1");
        if write {
            cmd.arg("--write");
        }
        cmd
    }
    fn native_cli_without_source(&self, write: bool, timeout: u64) -> tokio::process::Command {
        let timeout = timeout.to_string();
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"));
        cmd.args([
            "--jira-site",
            &self.site,
            "--timeout-seconds",
            &timeout,
            "--jira-ca-cert",
        ])
        .arg(self.root.path().join("ca.pem"))
        .arg("--download-root")
        .arg(self.root.path().join("downloads"))
        .current_dir(self.root.path())
        .env("JIRA_API_TOKEN", "fixture-secret")
        .env("HTTPS_PROXY", "http://127.0.0.1:1");
        if write {
            cmd.arg("--write");
        }
        cmd
    }
    fn command_without_openapi(&self, write: bool, timeout: u64) -> tokio::process::Command {
        let timeout = timeout.to_string();
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
        cmd.args(["--jira-site", &self.site, "--timeout-seconds", &timeout])
            .arg("--jira-ca-cert")
            .arg(self.root.path().join("ca.pem"))
            .arg("--download-root")
            .arg(self.root.path().join("downloads"))
            .current_dir(self.root.path())
            .env(
                "PATH",
                companion_path::path_with_companion(
                    env!("CARGO_BIN_EXE_jira-cli"),
                    std::env::var_os("PATH"),
                ),
            )
            .env("JIRA_API_TOKEN", "fixture-secret")
            .env("HTTPS_PROXY", "http://127.0.0.1:1");
        if write {
            cmd.arg("--write");
        }
        cmd
    }
    fn assignment_wrapper(&self) -> cmd_mcp::CliWrapper {
        cmd_mcp::CliWrapper::from_executable(
            std::path::Path::new(env!("CARGO_BIN_EXE_jira-cli")),
            vec![
                "--jira-site".into(),
                self.site.clone(),
                "--jira-ca-cert".into(),
                self.root
                    .path()
                    .join("ca.pem")
                    .to_string_lossy()
                    .into_owned(),
                "--openapi-snapshot".into(),
                "snapshot-placeholder".into(),
                "--timeout-seconds".into(),
                "60".into(),
                "--write".into(),
            ],
            vec![
                "--jira-site",
                "--jira-ca-cert",
                "--openapi-url",
                "--openapi-snapshot",
                "--timeout-seconds",
                "--write",
            ],
            Duration::from_secs(60),
            "jira-assignment-cancel-e2e",
        )
        .unwrap()
        .with_environment("JIRA_API_TOKEN", "fixture-secret")
        .with_startup_file(
            "--openapi-snapshot",
            &serde_json::to_vec(&openapi_fixture::synthetic_document()).unwrap(),
        )
        .unwrap()
    }
    fn set_identity_response(&self, response: MockResponse) {
        *self.identity_response.lock().unwrap() = response;
    }
    fn set_assignment_response(&self, response: MockResponse) {
        *self.assignment_response.lock().unwrap() = response;
    }
    async fn client(&self) -> Client {
        ().serve(TokioChildProcess::new(self.command(true)).unwrap())
            .await
            .unwrap()
    }
    async fn write_client(&self) -> Client {
        ().serve(TokioChildProcess::new(self.write_command_with_timeout(true, true, 1)).unwrap())
            .await
            .unwrap()
    }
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

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// Documented routes and queries are authorized subject to fixed safety boundaries.
// Scenario: (JIRA-009-d) | specs/jira/spec.md#scenario-hostile-document-cannot-broaden-policy
// Dynamic endpoint tools respect write-only shadowing and the safety denylist.
// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Codemode exposes typed endpoint operations with the same authorization boundaries.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Generated schemas accept scalar arguments and calls retain policy checks.
// Proves: configured GET tools reach the fixed Jira server while blocked and write-only paths do not.
// Flow: start a custom OpenAPI fixture and codemode daemon, inspect tools, and call permitted and blocked endpoints.
#[tokio::test]
async fn dynamic_openapi_routes_and_tools() {
    let fixture = Fixture::start().await;
    let overview = run_native_catalog(fixture.openapi.url(), 10).await;
    let text = process_text(&overview);
    assert!(text.contains("callable_endpoint_count: 181"), "{text}");

    fixture.openapi.replace_document(json!({
        "openapi":"3.0.1", "info":{"title":"Custom","version":"1"},
        "paths":{
            "/rest/api/3/widgets/{id}":{"get":{"operationId":"fetchWidget", "parameters":[
                {"in":"path","name":"id","required":true,"schema":{"type":"string"}},
                {"in":"query","name":"view","required":true,"schema":{"type":"string"}}
            ]}},
            "/rest/api/3/widgets/delete":{"post":{}},
            "/rest/agile/1.0/board":{"get":{"operationId":"listBoards"}},
            "/rest/api/2/search":{"get":{"operationId":"search_1","parameters":[
                {"in":"query","name":"jql","schema":{"type":"string"}},
                {"in":"query","name":"maxResults","schema":{"type":"integer","minimum":1,"maximum":100,"default":50}},
                {"in":"query","name":"bigLimit","schema":{"type":"integer","maximum":1e18}}
            ]}},
            "/rest/api/2/applicationrole/{key}":{"get":{"operationId":"get_4"}},
            "/rest/api/2/issue/{issueIdOrKey}/properties/{propertyKey}":{"get":{"operationId":"getProperty"}},
            "/rest/api/2/comment/{commentId}/properties/{propertyKey}":{"get":{"operationId":"getProperty"}},
            "/rest/api/2/alpha":{"get":{"operationId":"getFoo"}},
            "/rest/api/2/beta":{"get":{"operationId":"get_foo"}},
            "/rest/api/2/a":{"get":{"operationId":"get"}},
            "/rest/api/2/z":{"get":{"operationId":"a"}},
            "/rest/api/2/{resource}":{"get":{"operationId":"readResource"}},
            "/rest/api/3/admin/{action}":{"get":{"operationId":"readAdmin"}},
            "/rest/api/3/scalars":{"get":{"operationId":"readScalars", "parameters":[
                {"in":"query","name":"list","required":true,"description":"parameter description","schema":{"type":"array","items":{"type":"string"},"description":"schema description"}},
                {"in":"query","name":"identifier","required":true,"schema":{"$ref":"#/components/schemas/Identifier"}},
                {"in":"query","name":"choice","schema":{"type":"string","enum":["a","b"],"description":"fallback"}},
                {"in":"query","name":"invalid","schema":{"type":"string","enum":["a",null],"oneOf":[{"$ref":"#/components/schemas/Identifier"}]}},
                {"in":"query","name":"whole","schema":{"type":"integer","enum":[1,2]}},
                {"in":"query","name":"fraction","schema":{"type":"integer","enum":[1,1.5]}},
                {"in":"query","name":"flag","schema":{"type":"boolean","enum":[true,false]}},
                {"in":"query","name":"amount","schema":{"type":"number","enum":[1,1.5]}},
                {"in":"query","name":"object","schema":{"type":"object","properties":{"id":{"$ref":"#/components/schemas/Identifier"}}}}
            ]}}
        },
        "components":{"schemas":{"Identifier":{"type":"string"}}}
    }));
    let mut command = fixture.command(true);
    command.args(["--tool-mode", "codemode"]);
    let client = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();
    let tools = client.peer().list_all_tools().await.unwrap();
    let names: Vec<_> = tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert!(names.contains(&"jira_fetch_widget"));
    assert!(names.contains(&"jira_list_boards"));
    assert!(names.contains(&"jira_search"), "{names:?}");
    assert!(!names.contains(&"jira_search_1"), "{names:?}");
    assert!(names.contains(&"jira_applicationrole_by_key"), "{names:?}");
    assert!(!names.contains(&"jira_get_4"), "{names:?}");
    assert!(
        names.contains(&"jira_issue_properties_by_property_key"),
        "{names:?}"
    );
    assert!(
        names.contains(&"jira_comment_properties_by_property_key"),
        "{names:?}"
    );
    assert!(!names.contains(&"jira_get_property"), "{names:?}");
    assert!(!names.contains(&"jira_get_property_2"), "{names:?}");
    // Normalized camelCase/snake_case duplicates both fall back to path names.
    assert!(names.contains(&"jira_alpha"), "{names:?}");
    assert!(names.contains(&"jira_beta"), "{names:?}");
    assert!(!names.contains(&"jira_get_foo"), "{names:?}");
    // Fallback path name for /rest/api/2/a does not displace clean unique operationId "a" on /rest/api/2/z.
    assert!(names.contains(&"jira_a"), "{names:?}");
    assert!(names.contains(&"jira_read_jira_a"), "{names:?}");
    assert!(!names.contains(&"jira_a_2"), "{names:?}");
    let search_tool = tools
        .iter()
        .find(|tool| tool.name == "jira_search")
        .unwrap();
    let search_schema = serde_json::to_value(&search_tool.input_schema).unwrap();
    assert_eq!(
        search_schema["properties"]["maxResults"],
        json!({"type":"integer","minimum":1,"maximum":100,"default":50})
    );
    assert_eq!(
        search_schema["properties"]["bigLimit"],
        json!({"type":"integer","maximum":1e18})
    );
    let scalar_tool = tools
        .iter()
        .find(|tool| tool.name == "jira_read_scalars")
        .unwrap();
    let schema = serde_json::to_value(&scalar_tool.input_schema).unwrap();
    let properties = &schema["properties"];
    assert_eq!(
        properties["list"],
        json!({"type":"string","description":"parameter description"})
    );
    assert_eq!(properties["identifier"], json!({"type":"string"}));
    assert_eq!(
        properties["choice"],
        json!({"type":"string","enum":["a","b"],"description":"fallback"})
    );
    assert_eq!(properties["invalid"], json!({"type":"string"}));
    assert_eq!(properties["whole"], json!({"type":"integer","enum":[1,2]}));
    assert_eq!(properties["fraction"], json!({"type":"integer"}));
    assert_eq!(
        properties["flag"],
        json!({"type":"boolean","enum":[true,false]})
    );
    assert_eq!(
        properties["amount"],
        json!({"type":"number","enum":[1,1.5]})
    );
    assert_eq!(properties["object"], json!({"type":"string"}));
    assert!(!schema.to_string().contains("$ref"), "{schema}");
    for name in [
        "jira_get",
        "jira_catalog",
        "jira_command",
        "jira_admin_start",
        "jira_screens",
    ] {
        assert!(!names.contains(&name), "{names:?}");
    }
    let missing = client
        .peer()
        .call_tool(CallToolRequestParams::new("jira_fetch_widget"))
        .await;
    assert!(missing.is_err());
    let before = fixture.requests.lock().unwrap().len();
    let blocked = semantic_call(
        &client,
        "jira_fetch_widget",
        json!({"id":"delete","view":"x"}),
    )
    .await;
    assert!(blocked["error"].is_string(), "{blocked}");
    for (name, args) in [
        ("jira_read_resource", json!({"resource":"email-templates"})),
        ("jira_read_resource", json!({"resource":"screens"})),
        ("jira_read_admin", json!({"action":"start"})),
        ("jira_read_admin", json!({"action":"apply-changes"})),
    ] {
        let blocked = semantic_call(&client, name, args).await;
        assert!(blocked["error"].is_string(), "{blocked}");
    }
    assert_eq!(fixture.requests.lock().unwrap().len(), before);
    let scalar_result = semantic_call(
        &client,
        "jira_read_scalars",
        json!({"list":"one,two","identifier":"abc"}),
    )
    .await;
    assert!(scalar_result["error"].is_null(), "{scalar_result}");
    let safe = semantic_call(&client, "jira_read_admin", json!({"action":"status"})).await;
    assert!(safe["error"].is_null(), "{safe}");
    let _ = semantic_call(
        &client,
        "jira_fetch_widget",
        json!({"id":"123","view":"one two"}),
    )
    .await;
    let requests = fixture.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .any(|r| r.contains("GET /rest/api/3/scalars?identifier=abc&list=one%2Ctwo")),
        "{requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|r| r.contains("GET /rest/api/3/admin/status ")),
        "{requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|r| r.contains("GET /rest/api/3/widgets/123?view=one+two")),
        "{requests:?}"
    );
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Typed calls preserve read-only policy and encoding.
// Scenario: (JIRA-001-e) | specs/jira/spec.md#scenario-strict-read-only-execution-policy
// Unknown routes are rejected before contacting Jira.
// Requirement: (JIRA-003) | specs/jira/spec.md#requirement-jira-003-progressive-catalog
// Codemode exposes source-derived endpoint tools rather than the direct adapter.
// Scenario: (JIRA-003-b) | specs/jira/spec.md#scenario-search-and-exact-endpoint-details
// Discovered endpoint tools enforce the same GET safety policy and startup write gate.
// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-a) | specs/cmd/spec.md#scenario-startup-tool-mode-selection-and-validation
// Startup accepts direct or codemode, defaults to direct, documents both in help, and rejects unsupported values.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: Jira mode-specific tools expose typed JSON and downloads while retaining read and write policies.
// Flow: launch each mode against TLS, inspect tools, invoke fixture operations, and reject requests outside startup policy.
#[tokio::test]
async fn semantic_tool_mode_and_policies() {
    let help = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"))
        .arg("--help")
        .output()
        .await
        .unwrap();
    assert!(help.status.success() && process_text(&help).contains("--tool-mode"));
    let invalid = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"))
        .args(["--tool-mode", "invalid"])
        .output()
        .await
        .unwrap();
    assert!(!invalid.status.success());
    let fixture = Fixture::start().await;
    for (mode, write) in [
        (None, false),
        (Some("direct"), false),
        (Some("codemode"), false),
        (Some("codemode"), true),
    ] {
        let mut command = fixture.command(true);
        if let Some(mode) = mode {
            command.args(["--tool-mode", mode]);
        }
        if write {
            command.arg("--write");
        }
        let client = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();
        let tools = client.peer().list_all_tools().await.unwrap();
        let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
        names.sort();
        if mode != Some("codemode") {
            assert_eq!(names, ["jira_command", "jira_jql_watch"]);
            assert_eq!(
                call(&client, "jira_catalog", json!({})).await["cli"]["tool"],
                "jira_command"
            );
            assert!(
                call(
                    &client,
                    "jira_get",
                    json!({"path":"/rest/api/2/issue/TEST-123"})
                )
                .await["data"]
                    .is_object()
            );
            continue;
        }
        for name in [
            "jira_issue_by_issue_id_or_key",
            "jira_download_attachment",
            "jira_jql_watch",
        ] {
            assert!(names.iter().any(|entry| entry == name), "{names:?}");
        }
        assert_eq!(names.iter().any(|name| name == "jira_assign_self"), write);
        for (name, keys) in [
            (
                "jira_download_attachment",
                &["filename", "path", "bytes", "error"][..],
            ),
            (
                "jira_jql_watch",
                &["watch_id", "state", "matches", "plain text"][..],
            ),
        ] {
            let description = tools
                .iter()
                .find(|t| t.name == name)
                .unwrap()
                .description
                .as_deref()
                .unwrap();
            for key in keys {
                assert!(description.contains(key), "{description}");
            }
        }
        if write {
            let description = tools
                .iter()
                .find(|t| t.name == "jira_assign_self")
                .unwrap()
                .description
                .as_deref()
                .unwrap();
            for key in ["issue", "accepted", "message", "error"] {
                assert!(description.contains(key));
            }
        }
        for name in if write {
            vec!["jira_command", "jira_get", "jira_catalog"]
        } else {
            vec![
                "jira_command",
                "jira_get",
                "jira_catalog",
                "jira_assign_self",
            ]
        } {
            let result = client
                .peer()
                .call_tool(
                    CallToolRequestParams::new(name).with_arguments(
                        json!({"issue":"TEST-123","args":[]})
                            .as_object()
                            .unwrap()
                            .clone(),
                    ),
                )
                .await;
            let error = result.expect_err("removed tools must be unknown");
            assert!(error.to_string().contains("Unknown tool"), "{error}");
        }
        let result = semantic_call(
            &client,
            "jira_issue_by_issue_id_or_key",
            json!({"issueIdOrKey":"TEST-123","fields":"summary"}),
        )
        .await;
        assert_eq!(result["data"]["key"], "TEST-123");
        let before = fixture.requests.lock().unwrap().len();
        let denied = semantic_call(
            &client,
            "jira_issue_by_issue_id_or_key",
            json!({"issueIdOrKey":"../assignee"}),
        )
        .await;
        assert!(denied["error"].is_string(), "{denied}");
        assert!(denied.get("output").is_none());
        assert_eq!(fixture.requests.lock().unwrap().len(), before);
        let bad = client
            .peer()
            .call_tool(
                CallToolRequestParams::new("jira_issue_by_issue_id_or_key").with_arguments(
                    json!({"issueIdOrKey":"TEST-123","extra":true})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await;
        assert!(bad.is_err() || bad.unwrap().is_error == Some(true));
        let download = semantic_call(
            &client,
            "jira_download_attachment",
            json!({"attachment_id":"1","save_as":if write {"second.bin"} else {"first.bin"}}),
        )
        .await;
        assert_eq!(download["bytes"], 4, "{download}");
        assert!(download["filename"].is_string() && download["path"].is_string());
        let failed_download = semantic_call(
            &client,
            "jira_download_attachment",
            json!({"attachment_id":"1","save_as":"../escape"}),
        )
        .await;
        assert!(failed_download["error"].is_string(), "{failed_download}");
        assert!(failed_download.get("output").is_none());
        if write {
            let assigned =
                semantic_call(&client, "jira_assign_self", json!({"issue":"TEST-123"})).await;
            assert_eq!(assigned["accepted"], true, "{assigned}");
            assert_eq!(assigned["issue"], "TEST-123");
            assert!(assigned["message"].is_string());
            let failed =
                semantic_call(&client, "jira_assign_self", json!({"issue":"../bad"})).await;
            assert!(failed["error"].is_string(), "{failed}");
            assert!(failed.get("output").is_none());
        }
        let watch = semantic_call(
            &client,
            "jira_jql_watch",
            json!({"action":"create","jql":"project = TEST"}),
        )
        .await;
        assert!(watch["watch_id"].is_string() && watch["state"].is_string());
        assert!(watch["matches"].is_array());
        let cancelled = semantic_call(
            &client,
            "jira_jql_watch",
            json!({"action":"cancel","watch_id":watch["watch_id"]}),
        )
        .await;
        assert_eq!(cancelled["state"], "cancelled");
    }
}

fn git_at(root: &Path, args: &[&str]) {
    let output = git_fixture::git_command(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn make_linked_worktree(repository: &Path, worktree: &Path) {
    git_at(repository, &["init"]);
    git_at(repository, &["config", "user.name", "Jira E2E"]);
    git_at(
        repository,
        &["config", "user.email", "jira-e2e@example.invalid"],
    );
    std::fs::write(repository.join("tracked.txt"), "linked-worktree fixture\n").unwrap();
    git_at(repository, &["add", "tracked.txt"]);
    git_at(repository, &["commit", "-m", "linked-worktree fixture"]);
    git_at(
        repository,
        &[
            "worktree",
            "add",
            "--detach",
            worktree.to_str().unwrap(),
            "HEAD",
        ],
    );
    assert!(worktree.join(".git").is_file());
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// GET is authenticated internally and arguments cannot override its boundary.
// Scenario: (JIRA-001-a) | specs/jira/spec.md#scenario-bearer-get-and-query-encoding
// A real TLS endpoint observes the internally supplied Bearer token and encoded query.
// Scenario: (JIRA-001-b) | specs/jira/spec.md#scenario-url-and-schema-escapes-fail-closed
// Invalid paths and caller headers/methods are rejected before network access.
// Scenario: (JIRA-001-c) | specs/jira/spec.md#scenario-redirects-tls-and-secrets-are-contained
// Redirect targets are not contacted, untrusted TLS fails, and colliding redacted keys withhold partial results.
// Requirement: (TRANS-001) | specs/transport/spec.md#requirement-trans-001-stdio-default-transport
// Jira uses the shared default stdio boundary.
// Scenario: (TRANS-001-a) | specs/transport/spec.md#scenario-a-server-started-without-bind-serves-over-stdio
// The production binary is launched without --bind.
// Proves: real MCP GET is fixed-origin, Bearer-authenticated and read-only; colliding credential-redacted keys withhold the complete result without exposing keys, values or partial data.
// Flow: launch TLS fixtures and production server, GET, reject bypasses, exercise redirect/TLS/secret and collision handling, inspect logs and close.
#[tokio::test]
async fn get_isolation_and_authentication() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let value=call(&c,"jira_get",json!({"path":"/rest/api/2/issue/TEST-123","query":{"fields":"summary,status","properties":"a & b=https://evil/#x"}})).await;
    assert_eq!(value["data"]["key"], "TEST-123");
    assert_eq!(value["data"]["summary"], "[REDACTED]");
    let request = f.requests.lock().unwrap()[0].clone();
    assert!(request.starts_with("JIRA: GET "));
    assert!(request.contains("properties=a+%26+b%3Dhttps%3A%2F%2Fevil%2F%23x"));
    assert!(request.contains("authorization: Bearer fixture-secret"));
    assert!(!request.to_ascii_lowercase().contains("x-experimentalapi:"));
    for path in [
        "https://evil/rest/api/2/myself",
        "//evil/rest/api/2/myself",
        "/rest/api/3/myself",
        "/rest/api/2/../myself",
        "/rest/api/2/%2e%2e/myself",
        "/rest/api/2/%252e/myself",
        "/rest/api/2/a?x=y",
        "/rest/api/2/a#x",
        "/rest/api/2/a\\b",
        "/rest/api/2//a",
        "/secure/attachment/1/file",
    ] {
        assert!(call(&c, "jira_get", json!({"path":path})).await["error"].is_string());
    }
    for extra in [
        json!({"method":"POST"}),
        json!({"headers":{"Authorization":"bad"}}),
        json!({"token":"bad"}),
        json!({"url":"https://evil"}),
    ] {
        let mut args = json!({"path":"/rest/api/2/myself"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        rejected_schema(&c, "jira_get", args).await;
    }
    for args in [
        json!({}),
        json!({"path":"/rest/api/2/myself","save_as":"file"}),
        json!({"path":"/rest/api/2/myself","attachment_id":"1","save_as":"file"}),
        json!({"attachment_id":"1","save_as":"file","query":{"fields":"summary"}}),
    ] {
        assert!(call(&c, "jira_get", args).await["error"].is_string());
    }
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    for (path, key) in [
        ("/rest/api/2/issue/TEST-123", "updateHistory"),
        ("/rest/api/2/user/duplicated/count", "flush"),
        ("/rest/api/2/user/duplicated/list", "flush"),
        ("/rest/api/2/issue/TEST-123", "UPDATEHISTORY"),
    ] {
        for value in ["true", "TRUE", "1", "yes", "", " false "] {
            assert!(
                call(&c, "jira_get", json!({"path":path,"query":{(key):value}})).await["error"]
                    .as_str()
                    .unwrap()
                    .contains("Read-only GET")
            );
        }
    }
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    let readonly = call(
        &c,
        "jira_get",
        json!({"path":"/rest/api/2/issue/TEST-123","query":{"updateHistory":"false"}}),
    )
    .await;
    assert!(readonly["data"].is_object());
    assert!(f.requests.lock().unwrap()[1].contains("updateHistory=false"));
    for path in ["redirect-test", "failure"] {
        let value = call(
            &c,
            "jira_get",
            json!({"path":format!("/rest/api/2/priority/{path}")}),
        )
        .await;
        assert!(value["error"].is_string());
        assert!(!value.to_string().contains("fixture-secret"));
    }
    for path in ["escaped", "text"] {
        let value = call(
            &c,
            "jira_get",
            json!({"path":format!("/rest/api/2/priority/{path}")}),
        )
        .await;
        assert!(!value.to_string().contains("fixture-secret"));
        assert!(value.to_string().contains("[REDACTED]"));
    }
    let collision = call(
        &c,
        "jira_get",
        json!({"path":"/rest/api/2/priority/key-collision"}),
    )
    .await;
    assert!(collision["error"].is_string(), "{collision}");
    assert!(collision.get("data").is_none(), "{collision}");
    let collision_text = collision.to_string();
    for withheld in [
        "fixture-secret",
        "prefix-",
        "collision-private-value",
        "existing-redacted-value",
        "success-only-data",
    ] {
        assert!(!collision_text.contains(withheld), "{collision_text}");
    }
    assert!(
        !f.requests
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.starts_with("ROGUE"))
    );
    let mut untrusted = ().serve(TokioChildProcess::new(f.command(false)).unwrap()).await.unwrap();
    assert!(
        call(&untrusted, "jira_get", json!({"path":"/rest/api/2/myself"})).await["error"]
            .is_string()
    );
    untrusted.close().await.unwrap();
    c.close().await.unwrap();
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Only the pinned documented read surface can reach the Jira HTTP boundary.
// Scenario: (JIRA-001-e) | specs/jira/spec.md#scenario-strict-read-only-execution-policy
// Mutating/ambiguous GETs, unknown/write-only routes and parameter/method overrides fail before HTTP.
// Proves: rejected write attempts emit no requests, while permitted operations emit GET only.
// Flow: launch loopback TLS fixture, try unsafe methods/routes/queries, assert no traffic, perform supported reads and inspect every wire request.
#[tokio::test]
async fn strict_read_only_policy() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    for path in [
        "/rest/api/2/unknown-read",
        "/rest/api/2/issue/archive",
        "/rest/api/2/issue/bulk",
        "/rest/api/2/issue/TEST-123/archive",
        "/rest/api/2/issue/TEST-123/notify",
        "/rest/api/2/screens/addToDefault/summary",
        "/rest/api/2/worklog/list",
        "/rest/api/2/settings/baseUrl",
        "/rest/api/2/cluster/zdu/start",
        "/rest/api/2/email-templates",
        "/rest/api/2/screens",
    ] {
        let result = call(&c, "jira_get", json!({"path":path})).await;
        assert!(result["error"].is_string(), "{path}: {result}");
        let expected_reason = match path {
            "/rest/api/2/email-templates" => Some(
                "This GET creates a ZIP file on the Jira server; blocked by the read-only policy.",
            ),
            "/rest/api/2/screens" => Some(
                "Upstream GET description/responses describe adding a field; ambiguous remote mutation is blocked.",
            ),
            _ => None,
        };
        if let Some(reason) = expected_reason {
            assert_eq!(result["error"], reason, "{path}");
        }
    }
    for method in [
        "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT", "GET",
    ] {
        rejected_schema(
            &c,
            "jira_get",
            json!({"path":"/rest/api/2/issue/TEST-123","method":method}),
        )
        .await;
    }
    for key in [
        "_method",
        "method",
        "os_authType",
        "unknown",
        "flush",
        "updatehistory",
    ] {
        assert!(
            call(
                &c,
                "jira_get",
                json!({"path":"/rest/api/2/issue/TEST-123","query":{(key):"false"}})
            )
            .await["error"]
                .is_string()
        );
    }
    for extra in [
        json!({"body":{"fields":{"summary":"changed"}}}),
        json!({"command":"curl"}),
        json!({"headers":{"X-HTTP-Method-Override":"DELETE"}}),
    ] {
        let mut args = json!({"path":"/rest/api/2/issue/TEST-123"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        rejected_schema(&c, "jira_get", args).await;
    }
    assert!(
        f.requests.lock().unwrap().is_empty(),
        "Rejected operations must never reach Jira"
    );
    for args in [
        json!({"path":"/rest/api/2/issue/TEST-123","query":{"updateHistory":"false"}}),
        json!({"path":"/rest/api/2/search","query":{"jql":"project = TEST","startAt":"0","maxResults":"1"}}),
        json!({"path":"/rest/api/2/user/duplicated/count","query":{"flush":"false"}}),
        json!({"path":"/rest/api/2/user/duplicated/list","query":{"flush":"FALSE"}}),
        json!({"path":"/rest/api/2/priority/123"}),
    ] {
        assert!(call(&c, "jira_get", args).await["data"].is_object());
    }
    let requests = f.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 5);
    assert!(
        requests
            .iter()
            .all(|request| request.starts_with("JIRA: GET "))
    );
    assert!(
        requests
            .iter()
            .all(|request| !request.contains("x-http-method-override"))
    );
    c.close().await.unwrap();
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// REST responses exceeding 64 MiB fail explicitly with a redacted diagnostic tail.
// Scenario: (JIRA-001-d) | specs/jira/spec.md#scenario-response-bounds-and-pagination-guidance
// Oversized bodies report incompleteness and cause while invalid/stalled responses fail safely.
// Requirement: (JIRA-005) | specs/jira/spec.md#requirement-jira-005-complete-response-output
// REST overflow returns an explicitly incomplete diagnostic tail rather than partial data.
// Scenario: (JIRA-005-b) | specs/jira/spec.md#scenario-overflow-returns-a-redacted-tail
// Oversized response diagnostics retain a redacted tail within the bounded result.
// Requirement: (CMD-001) | specs/cmd/spec.md#requirement-cmd-001-bounded-timeout-parser
// Jira uses the shared timeout parser.
// Scenario: (CMD-001-a) | specs/cmd/spec.md#scenario-valid-timeout-values-are-accepted
// One second is accepted and bounds a stalled HTTP body.
// Proves: invalid bodies fail explicitly, a configured deadline bounds a stalled response, later valid reads succeed, and an oversized HTTPS response yields an explicit incomplete error with a redacted tail and no partial data.
// Flow: issue binary, malformed, stalled and valid-search GETs through the production adapter, then request a streamed >64 MiB JSON response through the native CLI with a longer deadline; assert the overflow cause, redacted tail, no token/partial data and exact request count, close the MCP client.
#[tokio::test]
async fn response_limits_and_guidance() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    for path in ["binary", "slow", "malformed"] {
        let started = tokio::time::Instant::now();
        let value = call(
            &c,
            "jira_get",
            json!({"path":format!("/rest/api/2/priority/{path}")}),
        )
        .await;
        assert!(value["error"].is_string(), "{value}");
        assert!(value.to_string().len() < 32768);
        if path == "slow" {
            assert!(
                value["error"].as_str().unwrap().contains("timed out"),
                "{value}"
            );
            assert!(
                started.elapsed() < Duration::from_secs(4),
                "Deadline must fire before the fixture closes its stalled response"
            );
        }
    }
    let value=call(&c,"jira_get",json!({"path":"/rest/api/2/search","query":{"startAt":"0","maxResults":"1","fields":"key"}})).await;
    assert!(value["data"].is_object());
    let mut native = f.native_cli(false, 60);
    native.args(["get", "--path", "/rest/api/2/priority/response-overflow"]);
    let output_path = f.root.path().join("oversized-output.yaml");
    native
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(
            std::fs::File::create(&output_path).unwrap(),
        ))
        .stderr(std::process::Stdio::null());
    let status = tokio::time::timeout(Duration::from_secs(90), native.status())
        .await
        .unwrap()
        .unwrap();
    assert!(!status.success(), "oversized Jira CLI call succeeded");
    let mut output = std::fs::File::open(output_path).unwrap();
    let mut head = vec![0; 4096];
    output.read_exact(&mut head).unwrap();
    let head = String::from_utf8(head).unwrap();
    output.seek(SeekFrom::End(-8192)).unwrap();
    let mut tail = vec![0; 8192];
    output.read_exact(&mut tail).unwrap();
    let tail = String::from_utf8(tail).unwrap();
    assert!(
        head.contains("Jira response output limit exceeded"),
        "overflow cause is missing"
    );
    assert!(
        head.contains("body exceeds 64 MiB"),
        "limit cause is missing"
    );
    assert!(
        head.contains("incomplete response tail"),
        "incomplete tail is missing"
    );
    assert!(
        tail.contains("overflow-tail-marker"),
        "tail marker is missing"
    );
    assert!(tail.contains("[REDACTED]"), "tail token was not redacted");
    assert!(
        !head.contains("fixture-secret") && !tail.contains("fixture-secret"),
        "tail leaked the token"
    );
    assert!(
        !head.lines().any(|line| line.starts_with("data:")),
        "overflow returned partial data"
    );
    assert_eq!(f.requests.lock().unwrap().len(), 5);
    c.close().await.unwrap();
}

// Requirement: (JIRA-005) | specs/jira/spec.md#requirement-jira-005-complete-response-output
// Complete redacted response data is returned in the originating call.
// Scenario: (JIRA-005-a) | specs/jira/spec.md#scenario-complete-json-without-refetching
// Row extent and redaction, complete Unicode and table strings, and request counts are checked without auxiliary inspection.
// Scenario: (JIRA-005-c) | specs/jira/spec.md#scenario-direct-readable-structured-text
// REST payloads contain nested JSON values without an encoded output string.
// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Large successful REST responses remain complete below the safety ceiling.
// Scenario: (JIRA-001-d) | specs/jira/spec.md#scenario-response-bounds-and-pagination-guidance
// A valid large response is returned without presentation truncation.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// REST payloads use readable structured fields and literal multiline values.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// The production tool returns YAML text without a JSON wrapper.
// Proves: row extent and redaction plus complete large Unicode and table strings arrive as readable text after one remote request per call.
// Flow: fetch rows, Unicode text and a whitespace-heavy table, assert non-JSON text, row-count/redaction checks, exact complete Unicode/table strings and request counts, close.
#[tokio::test]
async fn complete_response_output() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let result = call(
        &c,
        "jira_get",
        json!({"path":"/rest/api/2/priority/retained"}),
    )
    .await;
    assert!(!result.to_string().contains("fixture-secret"));
    assert_eq!(result["data"]["rows"].as_array().unwrap().len(), 320);
    assert_eq!(result["data"]["[REDACTED]"], "[REDACTED]");
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    let long = call(&c, "jira_get", json!({"path":"/rest/api/2/priority/large"})).await;
    assert_eq!(long["data"]["large"], "λ🚀".repeat(7000));
    let table = call(&c, "jira_get", json!({"path":"/rest/api/2/priority/table"})).await;
    assert_eq!(
        table["data"]["body"],
        format!(
            "fixture_report:\n|column|{}|\n|value|end|",
            " ".repeat(20000)
        )
    );
    assert_eq!(f.requests.lock().unwrap().len(), 3);
    c.close().await.unwrap();
}

// Requirement: (JIRA-002) | specs/jira/spec.md#requirement-jira-002-confined-downloads
// Attachment mode obtains a content URL from REST metadata, not the caller.
// Scenario: (JIRA-002-a) | specs/jira/spec.md#scenario-metadata-to-confined-file
// Bytes/private mode are correct; root replacement fails without a misleading saved path.
// Scenario: (JIRA-002-b) | specs/jira/spec.md#scenario-destination-and-content-url-escapes-are-rejected
// Unsafe names/IDs/content URLs, redirects, symlinks and overwrites fail safely.
// Scenario: (JIRA-002-c) | specs/jira/spec.md#scenario-partial-downloads-are-cleaned-up
// Unknown-length overflow, truncation and deadline failures remove partial files.
// Requirement: (JIRA-005) | specs/jira/spec.md#requirement-jira-005-complete-response-output
// Download metadata is directly returned as readable structured text.
// Scenario: (JIRA-005-c) | specs/jira/spec.md#scenario-direct-readable-structured-text
// Successful downloads have direct typed metadata rather than a JSON string wrapper.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Download metadata uses readable structured fields.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// The production tool returns YAML metadata without a JSON wrapper.
// Proves: Data Center downloads remain bounded, fixed-origin and descriptor-confined with readable metadata.
// Flow: download via metadata, verify file/mode, attempt URL and filesystem escapes, fail streams and replace root pathname.
#[tokio::test]
async fn attachment_mode_safety() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let root = f.root.path().join("downloads");
    let value = call(
        &c,
        "jira_get",
        json!({"attachment_id":"1","save_as":"proof.bin"}),
    )
    .await;
    assert_eq!(
        value,
        json!({"filename":"proof.bin","path":root.join("proof.bin"),"bytes":4})
    );
    assert_eq!(
        std::fs::read(root.join("proof.bin")).unwrap(),
        [0, 1, 2, 255]
    );
    assert_eq!(
        std::fs::metadata(root.join("proof.bin"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(f.requests.lock().unwrap()[0].contains("GET /rest/api/2/attachment/1 "));
    assert!(f.requests.lock().unwrap()[1].contains("GET /secure/attachment/1/proof.bin "));
    let outside = f.root.path().join("outside");
    std::fs::write(&outside, "keep").unwrap();
    symlink(&outside, root.join("link")).unwrap();
    for name in [
        "proof.bin",
        "link",
        "../outside",
        "/tmp/file",
        "a/b",
        "a\\b",
        ".",
        "..",
        "",
        "x:y",
    ] {
        assert!(
            call(&c, "jira_get", json!({"attachment_id":"1","save_as":name})).await["error"]
                .is_string()
        );
    }
    for id in ["0", "-1", "https://evil", "../1", "1?x=y"] {
        assert!(
            call(
                &c,
                "jira_get",
                json!({"attachment_id":id,"save_as":"safe.bin"})
            )
            .await["error"]
                .is_string()
        );
    }
    for id in ["2", "3", "4", "5", "6", "7", "8", "9"] {
        let name = format!("failed-{id}");
        let value = call(&c, "jira_get", json!({"attachment_id":id,"save_as":name})).await;
        assert!(value["error"].is_string(), "{id}: {value}");
        assert!(!root.join(name).exists());
    }
    assert!(
        !f.requests
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.starts_with("ROGUE"))
    );
    assert_eq!(std::fs::read_to_string(outside).unwrap(), "keep");
    // SAFETY: geteuid has no pointer arguments or other preconditions.
    if unsafe { libc::geteuid() } != 0 {
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500)).unwrap();
        let denied = call(
            &c,
            "jira_get",
            json!({"attachment_id":"1","save_as":"denied.bin"}),
        )
        .await;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            denied["error"]
                .as_str()
                .unwrap()
                .contains("permission denied")
        );
        assert!(!root.join("denied.bin").exists());
    }
    std::fs::rename(&root, f.root.path().join("pinned")).unwrap();
    symlink(f.root.path(), &root).unwrap();
    assert!(
        call(
            &c,
            "jira_get",
            json!({"attachment_id":"1","save_as":"pinned.bin"})
        )
        .await["error"]
            .as_str()
            .unwrap()
            .contains("root pathname changed")
    );
    assert!(!f.root.path().join("pinned/pinned.bin").exists());
    assert!(!f.root.path().join("pinned.bin").exists());
    assert!(
        f.requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| request.starts_with("JIRA: GET "))
    );
    c.close().await.unwrap();
}

// Requirement: (JIRA-002) | specs/jira/spec.md#requirement-jira-002-confined-downloads
// Roots are resolved and pinned at startup, not selected by the client.
// Scenario: (JIRA-002-d) | specs/jira/spec.md#scenario-startup-cwd-default-and-explicit-override
// A .git-file linked worktree is the omitted startup root; explicit roots still override it and replacement cannot redirect writes.
// Proves: attachment downloads go only beneath the linked-worktree startup root or explicit override, with existing descriptor pinning intact.
// Flow: create a real linked worktree, launch production fixture servers with default/explicit roots, verify private bytes under only the selected directory, reject collisions, replace the pinned worktree path and verify cleanup.
#[tokio::test]
async fn default_download_root_and_override() {
    let f = Fixture::start().await;
    let worktree_parent = TempDir::new().unwrap();
    let worktree = worktree_parent.path().join("linked");
    make_linked_worktree(f.root.path(), &worktree);
    let mut default =
        ().serve(TokioChildProcess::new(f.command_at(true, &worktree, None, 1)).unwrap())
            .await
            .unwrap();
    let result = call(
        &default,
        "jira_get",
        json!({"attachment_id":"10","save_as":"default.html"}),
    )
    .await;
    let path = worktree.canonicalize().unwrap().join("default.html");
    assert_eq!(result["path"], path.to_str().unwrap());
    assert_eq!(result["bytes"], std::fs::metadata(&path).unwrap().len());
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"<html>fixture attachment; do not execute</html>"
    );
    assert!(!f.root.path().join("default.html").exists());
    assert!(!f.root.path().join("downloads/default.html").exists());
    let collision = call(
        &default,
        "jira_get",
        json!({"attachment_id":"1","save_as":"default.html"}),
    )
    .await;
    assert!(
        collision["error"]
            .as_str()
            .unwrap()
            .contains("already exists")
    );
    let mut explicit = f.client().await;
    let result = call(
        &explicit,
        "jira_get",
        json!({"attachment_id":"1","save_as":"override.bin"}),
    )
    .await;
    assert_eq!(
        result["path"],
        f.root
            .path()
            .join("downloads/override.bin")
            .to_str()
            .unwrap()
    );
    assert!(!f.root.path().join("override.bin").exists());
    explicit.close().await.unwrap();
    // Rename the launch directory and replace its name: descriptor-relative
    // creation still targets the original, then path verification removes it.
    let parent = TempDir::new().unwrap();
    let moved = parent.path().join("moved");
    std::fs::rename(&worktree, &moved).unwrap();
    symlink(parent.path(), &worktree).unwrap();
    let result = call(
        &default,
        "jira_get",
        json!({"attachment_id":"1","save_as":"pinned.bin"}),
    )
    .await;
    assert!(
        result["error"]
            .as_str()
            .unwrap()
            .contains("root pathname changed")
    );
    assert!(!moved.join("pinned.bin").exists());
    assert!(!parent.path().join("pinned.bin").exists());
    default.close().await.unwrap();
}

// Requirement: (JIRA-002) | specs/jira/spec.md#requirement-jira-002-confined-downloads
// Saved-path verification and cleanup must not act on a known replacement.
// Scenario: (JIRA-002-e) | specs/jira/spec.md#scenario-destination-replacement-during-streaming
// Replacing the basename during success, truncation or cancellation does not produce misleading success or remove replacement data.
// Proves: download completion checks the created file's identity and cleanup leaves known replacement files/symlinks untouched.
// Flow: pause real HTTPS streams after file creation, replace destinations with a symlink/file, complete/truncate/time out requests, verify errors and preserved replacement data, close servers.
#[tokio::test]
async fn destination_replacement_during_streaming() {
    let f = Fixture::start().await;
    let root = f.root.path().join("downloads");
    let outside = f.root.path().join("outside");
    std::fs::write(&outside, "keep outside").unwrap();
    for id in ["11", "12", "13"] {
        let timeout = if id == "13" { 1 } else { 10 };
        let mut client =
            ().serve(TokioChildProcess::new(f.command_with_timeout(true, true, timeout)).unwrap())
                .await
                .unwrap();
        let peer = client.peer().clone();
        let task = tokio::spawn(async move {
            let result = peer
                .call_tool(
                    CallToolRequestParams::new("jira_command").with_arguments(
                        structured_response::arguments(
                            "jira_get",
                            json!({"attachment_id":id,"save_as":"race.bin"}),
                        )
                        .as_object()
                        .unwrap()
                        .clone(),
                    ),
                )
                .await
                .unwrap();
            structured_response::decode(&result).unwrap()
        });
        let path = root.join("race.bin");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if std::fs::metadata(&path).is_ok_and(|meta| meta.len() >= 7) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        std::fs::rename(&path, root.join(format!("moved-{id}"))).unwrap();
        if id == "11" {
            symlink(&outside, &path).unwrap();
        } else {
            std::fs::write(&path, "keep replacement").unwrap();
        }
        f.release_download.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(15), task)
            .await
            .unwrap()
            .unwrap();
        assert!(result["error"].is_string(), "{result}");
        if id == "11" {
            assert!(
                result["error"]
                    .as_str()
                    .unwrap()
                    .contains("destination changed")
            );
            assert!(
                std::fs::symlink_metadata(&path)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep outside");
        } else {
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep replacement");
        }
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep outside");
        std::fs::remove_file(&path).unwrap();
        client.close().await.unwrap();
    }
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Jira validation details are sanitized before returning the complete result.
// Scenario: (JIRA-001-f) | specs/jira/spec.md#scenario-sanitized-validation-diagnostics
// Structured errors distinguish unknown functions/syntax/parameters without exposing credentials or echoed literals.
// Proves: The initial failing search returns redacted details after exactly one request; later JQL and response-body variants are checked for nonrecursive/bounded rendering, diagnostic retention, or safe unknown-cause errors.
// Flow: launch the TLS fixture and production MCP, issue the initial failing search and assert its redacted diagnostics plus one recorded request, then exercise later JQL and large/overflow/HTML/malformed responses using their focused assertions before closing.
#[tokio::test]
async fn sanitized_validation_diagnostics() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let result = wire_call(&c,"jira_get",json!({"path":"/rest/api/2/search","query":{"jql":"issue in commentedBy(\"fixture-reader\") AND text ~ \"diagnostic\""}})).await;
    assert!(result["error"].as_str().unwrap().contains("HTTP 400"));
    let full = result.to_string();
    assert!(full.contains("Unknown function commentedBy"));
    assert!(full.contains("Invalid syntax"));
    assert!(full.contains("Invalid parameter"));
    for secret in [
        "fixture-secret",
        "fixture%2Dsecret",
        "another-secret",
        "password",
        "fixture-reader",
        "fixture%2Dreader",
        "private-query",
        "unrelated-private-data",
        "stackTrace",
    ] {
        assert!(!full.contains(secret), "{secret}: {full}");
        assert!(!result.to_string().contains(secret));
    }
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    let extension = call(&c,"jira_get",json!({"path":"/rest/api/2/search","query":{"jql":"issueFunction in commented(\"by fixture-reader after 2026-01-01\") AND key = diagnostic"}})).await;
    assert!(!extension.to_string().contains("fixture-reader"));
    assert!(
        extension["error"]
            .as_str()
            .unwrap()
            .contains("Unknown function commentedBy")
    );
    let short_literals = call(&c,"jira_get",json!({"path":"/rest/api/2/search","query":{"jql":"text ~ \"diagnostic\" AND text ~ \"R\" AND text ~ \"REDACTED\""}})).await;
    assert!(
        !short_literals.to_string().contains("[["),
        "replacement markers must not be redacted recursively"
    );
    assert!(short_literals.to_string().len() < 4096);
    let large = call(
        &c,
        "jira_get",
        json!({"path":"/rest/api/2/priority/diagnostic-large"}),
    )
    .await;
    assert!(large["error"].as_str().unwrap().len() > 16 * 1024);
    for suffix in ["overflow", "html", "malformed"] {
        let result = call(
            &c,
            "jira_get",
            json!({"path":format!("/rest/api/2/priority/diagnostic-{suffix}")}),
        )
        .await;
        assert!(result["error"].as_str().unwrap().contains("cause unknown"));
        assert!(!result.to_string().contains("fixture-secret"));
        assert!(!result.to_string().contains("private content"));
    }
    c.close().await.unwrap();
}

// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Structured JQL travels as data with one HTTP encoding pass.
// Scenario: (JIRA-001-a) | specs/jira/spec.md#scenario-bearer-get-and-query-encoding
// Quotes, backslashes, Unicode and reserved characters survive the production GET boundary.
// Requirement: (JIRA-003) | specs/jira/spec.md#requirement-jira-003-progressive-catalog
// Endpoint guidance distinguishes minimal projections, deployment discovery, JQL, pagination and chronology.
// Scenario: (JIRA-003-c) | specs/jira/spec.md#scenario-endpoint-specific-query-and-inspection-guidance
// Exact endpoints disclose projections/defaults, separate JQL/REST sorting, workflow, discovery limits and diagnostics.
// Proves: agents receive local endpoint guidance and documented examples/plain JQL reach Jira unchanged, without injected defaults.
// Flow: launch fixture and production MCP, inspect issue/search/comments/discovery/user guidance, execute examples and escaped JQL, verify decoded requests and an unprojected legacy call, close.
#[tokio::test]
async fn query_guidance_and_encoding() {
    let f = Fixture::start().await;
    let mut c = f.client().await;
    let search = call(&c, "jira_catalog", json!({"path":"/rest/api/2/search"})).await;
    assert!(
        search["version_kind"]
            .as_str()
            .unwrap()
            .contains("metadata only")
    );
    let guidance = &search["guidance"];
    assert!(
        guidance["parameters_vs_jql"]
            .as_str()
            .unwrap()
            .contains("ORDER BY")
    );
    assert_eq!(
        guidance["latest_tickets_commented_by_user"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    for phrase in ["updateAuthor", "created", "latest", "visibility"] {
        assert!(
            guidance["latest_tickets_commented_by_user"]
                .to_string()
                .contains(phrase)
        );
    }
    assert!(
        guidance["functions"]
            .as_str()
            .unwrap()
            .contains("unconfirmed")
    );
    assert!(
        guidance["extension_date_identity_limits"]
            .as_str()
            .unwrap()
            .contains("remain unproved")
    );
    assert_eq!(
        guidance["extension_date_examples"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(
        guidance["diagnostics"]
            .as_str()
            .unwrap()
            .contains("cause unknown")
    );
    assert!(
        guidance["cost_and_completeness"]
            .as_str()
            .unwrap()
            .contains("does NOT expose POST")
    );
    let comments = call(
        &c,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}/comment"}),
    )
    .await;
    assert_eq!(
        comments["guidance"]["example"]["query"]["orderBy"],
        "-created"
    );
    for path in [
        "/rest/api/2/serverInfo",
        "/rest/api/2/jql/autocompletedata",
        "/rest/api/2/jql/autocompletedata/suggestions",
        "/rest/api/2/user/search",
    ] {
        assert!(call(&c, "jira_catalog", json!({"path":path})).await["guidance"].is_object());
    }
    assert!(f.requests.lock().unwrap().is_empty());
    let jql =
        r#"project = TEST AND text ~ "λ + & % \"quoted\" \\ path" ORDER BY updated DESC, key ASC"#;
    call(&c,"jira_get",json!({"path":"/rest/api/2/search","query":{"jql":jql,"fields":"key,updated","maxResults":"1","startAt":"0"}})).await;
    let request = f.requests.lock().unwrap()[0].clone();
    let target = request.split_whitespace().nth(2).unwrap();
    let url = reqwest::Url::parse(&format!("https://example.org{target}")).unwrap();
    let query: std::collections::BTreeMap<_, _> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    assert_eq!(query["jql"], jql);
    assert_eq!(query["fields"], "key,updated");
    assert_eq!(query["startAt"], "0");
    let issue = call(
        &c,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}"}),
    )
    .await;
    let selection = issue["guidance"]["response_selection"].as_str().unwrap();
    for topic in [
        "fields",
        "expand",
        "*all",
        "*navigable",
        "comment",
        "changelog",
    ] {
        assert!(
            selection.contains(topic),
            "Missing selection topic: {topic}"
        );
    }
    assert_eq!(
        issue["guidance"]["projections"].as_array().unwrap().len(),
        6
    );
    assert!(
        guidance["response_selection"]
            .as_str()
            .unwrap()
            .contains("maxResults")
    );
    assert!(
        guidance["counts"]
            .as_str()
            .unwrap()
            .contains("cannot establish an exact total")
    );
    let custom = call(
        &c,
        "jira_catalog",
        json!({"path":"/rest/api/2/customFields"}),
    )
    .await;
    let mut examples = issue["guidance"]["examples"].as_array().unwrap().clone();
    examples.extend([
        guidance["identification_example"].clone(),
        guidance["count_fallback_example"].clone(),
        custom["guidance"]["example"].clone(),
        // Existing unprojected calls remain supported; the wrapper adds no fields/expand defaults.
        json!({"path":"/rest/api/2/issue/TEST-123"}),
    ]);
    for example in examples {
        let before = f.requests.lock().unwrap().len();
        assert!(call(&c, "jira_get", example.clone()).await["data"].is_object());
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), before + 1);
        let target = requests.last().unwrap().split_whitespace().nth(2).unwrap();
        let url = reqwest::Url::parse(&format!("https://example.org{target}")).unwrap();
        assert_eq!(url.path(), example["path"].as_str().unwrap());
        let actual: std::collections::BTreeMap<String, String> =
            url.query_pairs().into_owned().collect();
        let expected: std::collections::BTreeMap<String, String> =
            serde_json::from_value(example.get("query").cloned().unwrap_or(json!({}))).unwrap();
        assert_eq!(
            actual, expected,
            "Example queries must pass through unchanged"
        );
    }
    c.close().await.unwrap();
}

// Requirement: (JIRA-003) | specs/jira/spec.md#requirement-jira-003-progressive-catalog
// Catalog-only Jira startup exposes the command adapter without Jira credentials and uses a configured documentation source.
// Scenario: (JIRA-003-a) | specs/jira/spec.md#scenario-catalog-overview
// Catalog-only discovery returns the scoped overview and minimal request guidance after one bounded source fetch.
// Scenario: (JIRA-003-b) | specs/jira/spec.md#scenario-search-and-exact-endpoint-details
// Documented GET summaries paginate and exact templates disclose source parameters/examples and safety status.
// Requirement: (JIRA-005) | specs/jira/spec.md#requirement-jira-005-complete-response-output
// Catalog payloads are directly returned as readable structured text.
// Scenario: (JIRA-005-c) | specs/jira/spec.md#scenario-direct-readable-structured-text
// Configured-source catalog objects are directly parseable without an output string wrapper.
// Requirement: (CMD-014) | specs/cmd/spec.md#requirement-cmd-014-readable-structured-responses
// Catalog pages use readable structured fields.
// Scenario: (CMD-014-b) | specs/cmd/spec.md#scenario-structured-tools-return-readable-fields
// The source-backed tool returns YAML fields without a JSON wrapper.
// Proves: progressive documentation is readable, bounded and available without Jira network access.
// Flow: start a loopback OpenAPI fixture, launch without Jira credentials/site, inspect overview/pages/details and invalid combinations, then assert one unauthenticated documentation request and zero Jira requests.
#[tokio::test]
async fn catalog_progressive_disclosure() {
    let f = Fixture::start().await;
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
    cmd.args(["--openapi-url", f.openapi.url()])
        .current_dir(f.root.path())
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_jira-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .env_remove("JIRA_API_TOKEN");
    let mut c = ().serve(TokioChildProcess::new(cmd).unwrap()).await.unwrap();
    let source_requests = f.openapi.requests();
    assert_eq!(source_requests.len(), 1);
    assert!(source_requests[0].authorization.is_none());
    assert!(f.requests.lock().unwrap().is_empty());
    let tools = c.peer().list_tools(Default::default()).await.unwrap();
    let mut names: Vec<_> = tools.tools.iter().map(|t| t.name.as_ref()).collect();
    names.sort();
    assert_eq!(names, ["jira_command", "jira_jql_watch"]);
    let command = tools
        .tools
        .iter()
        .find(|tool| tool.name == "jira_command")
        .expect("jira_command is listed");
    let description = command.description.as_deref().unwrap();
    for topic in ["--help", "catalog", "literal", "pinned"] {
        assert!(
            description.contains(topic),
            "{}: missing {topic}",
            command.name
        );
    }
    let overview = call(&c, "jira_catalog", json!({})).await;
    assert_eq!(overview["version"], "fixture-1.0");
    assert_eq!(overview["source"], "startup-configured OpenAPI document");
    let scope = overview["scope"].as_str().unwrap();
    assert!(scope.contains("metadata only"));
    assert!(scope.contains("not live version discovery"));
    assert!(scope.contains("safety denylist"));
    assert!(overview.get("version_kind").is_none());
    assert!(overview.get("authorization_scope").is_none());
    assert!(overview.to_string().len() < 6000);
    assert!(overview["categories"].is_array());
    assert!(
        overview["response_selection"]
            .as_str()
            .unwrap()
            .contains("*all")
    );
    assert_eq!(overview["get_example"]["query"]["fields"], "summary,status");
    assert_eq!(overview["endpoint_count"], 183);
    assert_eq!(overview["callable_endpoint_count"], 181);
    let mut listed = Vec::new();
    let mut offset = 0;
    loop {
        let page = call(&c, "jira_catalog", json!({"offset":offset,"limit":50})).await;
        assert!(page.to_string().len() <= 32768);
        assert_eq!(page["total"], 183);
        for entry in page["endpoints"].as_array().unwrap() {
            assert_eq!(
                entry.as_object().unwrap().len(),
                3,
                "Summaries must not dump details"
            );
            listed.push(entry["path"].as_str().unwrap().to_owned());
        }
        let Some(next) = page["next_offset"].as_u64() else {
            break;
        };
        assert!(next > offset);
        offset = next;
    }
    assert_eq!(listed.len(), 183);
    for path in [
        "/rest/api/2/issue/{issueIdOrKey}",
        "/rest/api/2/search",
        "/rest/api/2/worklog/deleted",
        "/rest/api/2/worklog/updated",
    ] {
        assert!(listed.iter().any(|entry| entry == path), "{path}");
    }
    assert!(!listed.iter().any(|entry| entry.ends_with("/worklog/list")));
    assert!(
        overview["categories"]
            .as_array()
            .unwrap()
            .contains(&json!("synthetic"))
    );
    let category = call(
        &c,
        "jira_catalog",
        json!({"category":"synthetic","limit":50}),
    )
    .await;
    assert_eq!(category["total"], 183);
    assert!(
        category["endpoints"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["category"] == "synthetic")
    );
    let excluded = call(&c, "jira_catalog", json!({"search":"/rest/agile/"})).await;
    assert_eq!(excluded["total"], 0);
    let page = call(&c, "jira_catalog", json!({"search":"","limit":1})).await;
    assert_eq!(page["endpoints"].as_array().unwrap().len(), 1);
    assert_eq!(page["next_offset"], 1);
    let next = call(
        &c,
        "jira_catalog",
        json!({"search":"","limit":1,"offset":1}),
    )
    .await;
    assert_ne!(page["endpoints"][0]["path"], next["endpoints"][0]["path"]);
    let found = call(&c, "jira_catalog", json!({"search":"ATTACHMENT"})).await;
    assert!(found["total"].as_u64().unwrap() > 0);
    let detail = call(
        &c,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}"}),
    )
    .await;
    assert!(detail["endpoint"]["parameters"].is_array());
    assert!(detail["endpoint"]["example"].is_object());
    assert_eq!(
        detail["endpoint"]["example"]["path"],
        "/rest/api/2/issue/<issueIdOrKey>"
    );
    assert_eq!(
        detail["endpoint"]["example"]["query"]["updateHistory"],
        "false"
    );
    let fields = detail["endpoint"]["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|parameter| parameter["name"] == "fields" && parameter["in"] == "query")
        .unwrap();
    assert_eq!(fields["description"], "Synthetic operation-level override.");
    let search = call(&c, "jira_catalog", json!({"path":"/rest/api/2/search"})).await;
    let max_results = search["endpoint"]["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|parameter| parameter["name"] == "maxResults")
        .unwrap();
    assert_eq!(
        max_results["description"],
        "Synthetic referenced page-size parameter."
    );
    assert_eq!(
        search["endpoint"]["example"]["query"]["maxResults"],
        "<maxResults>"
    );
    for (path, reason) in [
        (
            "/rest/api/2/email-templates",
            "This GET creates a ZIP file on the Jira server; blocked by the read-only policy.",
        ),
        (
            "/rest/api/2/screens",
            "Upstream GET description/responses describe adding a field; ambiguous remote mutation is blocked.",
        ),
    ] {
        let detail = call(&c, "jira_catalog", json!({"path":path})).await;
        assert_eq!(detail["endpoint"]["jira_get_supported"], false);
        assert_eq!(detail["endpoint"]["blocked_reason"], reason);
    }
    assert!(
        call(&c, "jira_catalog", json!({"path":"/rest/api/2/screens"})).await["endpoint"]["warnings"]
            .to_string()
            .contains("OpenAPI inconsistency")
    );
    for args in [
        json!({"path":"missing"}),
        json!({"path":"/rest/api/2/myself","search":"user"}),
        json!({"limit":0}),
        json!({"limit":51}),
        json!({"offset":usize::MAX}),
        json!({"search":"x".repeat(257)}),
        json!({"path":"/rest/agile/1.0/board"}),
        json!({"path":"/rest/auth/1/session"}),
        json!({"path":"/rest/api/2/worklog/list"}),
    ] {
        assert!(call(&c, "jira_catalog", args).await["error"].is_string());
    }
    rejected_schema(&c, "jira_catalog", json!({"headers":{}})).await;
    assert!(call(&c, "jira_get", json!({"path":"/rest/api/2/myself"})).await["error"].is_string());
    assert_eq!(
        f.openapi.requests().len(),
        1,
        "MCP children must use the pinned snapshot"
    );
    assert!(
        f.requests.lock().unwrap().is_empty(),
        "catalog-only mode must not contact Jira"
    );
    c.close().await.unwrap();
}

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// Runtime documentation is fetched once at MCP startup and retained independently of the remote source.
// Scenario: (JIRA-009-b) | specs/jira/spec.md#scenario-mcp-pins-one-startup-document-snapshot
// Catalog metadata stays pinned across source changes until restart; the next daemon sees the changed source.
// Requirement: (CMD-015) | specs/cmd/spec.md#requirement-cmd-015-cli-first-mcp-adapters
// Startup file snapshots and executable configuration stay pinned across child invocations.
// Scenario: (CMD-015-c) | specs/cmd/spec.md#scenario-pinned-startup-configuration
// Source changes and exact/equals source or snapshot overrides cannot change the active Jira adapter configuration.
// Proves: each daemon startup makes one unauthenticated source request; the active daemon retains its original catalog metadata after the source changes, while a restarted daemon observes the new metadata and neither source queries nor URLs are returned.
// Flow: start the production MCP binary with a query-marked loopback document URL and synthetic Jira TLS server, inspect catalog/help, replace the fixture document, run check-config/catalog/GET/JQL and protected-flag calls, assert pinned metadata and one source request, stop it, restart against the changed fixture, then assert one additional source request and fresh catalog metadata.
#[tokio::test]
async fn runtime_openapi_snapshot_lifecycle() {
    let f = Fixture::start().await;
    let source_secret = "OPENAPI_SOURCE_QUERY_SECRET";
    let source_url = f.openapi.url_with_query(&format!("source={source_secret}"));
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
    command
        .args([
            "--openapi-url",
            &source_url,
            "--jira-site",
            &f.site,
            "--timeout-seconds",
            "5",
            "--jira-ca-cert",
        ])
        .arg(f.root.path().join("ca.pem"))
        .arg("--download-root")
        .arg(f.root.path().join("downloads"))
        .current_dir(f.root.path())
        .env("JIRA_API_TOKEN", "fixture-secret")
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_jira-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut client = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();
    let source_requests = f.openapi.requests();
    assert_eq!(source_requests.len(), 1);
    assert!(source_requests[0].target.contains(source_secret));
    assert!(source_requests[0].authorization.is_none());

    let help = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("jira_command")
                .with_arguments(json!({"args":["--help"]}).as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    let help_text = &help.content[0].as_text().unwrap().text;
    assert!(help_text.contains("Usage:"));
    assert!(!help_text.contains(source_secret));
    let initial = call(
        &client,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}"}),
    )
    .await;
    assert_eq!(initial["version"], "fixture-1.0");
    assert_eq!(
        initial["endpoint"]["summary"],
        "Synthetic GET for /rest/api/2/issue/{issueIdOrKey}"
    );

    let mut changed = openapi_fixture::synthetic_document();
    changed["info"]["version"] = json!("changed-after-startup");
    changed["paths"]["/api/2/issue/{issueIdOrKey}"]["get"]["summary"] =
        json!("Changed after the daemon fetched its source");
    changed["servers"] = json!([{"url":f.foreign}]);
    f.openapi.replace_document(changed);

    let check = call_literal(&client, vec!["check-config".into()]).await;
    assert_eq!(check["valid"], true);
    let overview = call(&client, "jira_catalog", json!({})).await;
    assert_eq!(overview["version"], "fixture-1.0");
    assert!(!overview.to_string().contains(source_secret));
    let pinned = call(
        &client,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}"}),
    )
    .await;
    assert_eq!(pinned["version"], "fixture-1.0");
    assert_eq!(
        pinned["endpoint"]["summary"],
        initial["endpoint"]["summary"]
    );
    assert!(
        !pinned
            .to_string()
            .contains("Changed after the daemon fetched")
    );

    let read = call(
        &client,
        "jira_get",
        json!({"path":"/rest/api/2/issue/TEST-123","query":{"fields":"summary"}}),
    )
    .await;
    assert_eq!(read["data"]["key"], "TEST-123");
    assert!(!read.to_string().contains(source_secret));

    let created = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("jira_jql_watch").with_arguments(
                json!({"action":"create","jql":"project = TEST"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_ne!(created.is_error, Some(true), "{created:?}");
    let created: Value = serde_json::from_str(&created.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(created["matches"], json!([]));
    let watch_id = created["watch_id"].as_str().unwrap();
    let cancelled = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("jira_jql_watch").with_arguments(
                json!({"action":"cancel","watch_id":watch_id})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_ne!(cancelled.is_error, Some(true), "{cancelled:?}");

    for args in [
        vec!["--openapi-url".into(), source_url.clone()],
        vec![format!("--openapi-url={source_url}")],
        vec![
            "--openapi-snapshot".into(),
            "/tmp/untrusted-openapi.json".into(),
        ],
        vec!["--openapi-snapshot=/tmp/untrusted-openapi.json".into()],
    ] {
        let result = call_literal(&client, args).await;
        assert!(result["error"].as_str().unwrap().contains("pinned"));
        assert!(!result.to_string().contains(source_secret));
    }

    assert_eq!(f.openapi.requests().len(), 1);
    assert!(f.openapi.requests()[0].authorization.is_none());
    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "one issue GET and one initial JQL scan");
        assert!(
            requests
                .iter()
                .all(|request| request.starts_with("JIRA: GET "))
        );
        assert!(
            requests
                .iter()
                .all(|request| request.contains("authorization: Bearer fixture-secret"))
        );
        assert!(
            requests
                .iter()
                .any(|request| request.starts_with("JIRA: GET /rest/api/2/search?"))
        );
    }
    client.close().await.unwrap();

    let mut restarted_command = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
    restarted_command
        .args([
            "--openapi-url",
            &source_url,
            "--jira-site",
            &f.site,
            "--timeout-seconds",
            "5",
            "--jira-ca-cert",
        ])
        .arg(f.root.path().join("ca.pem"))
        .arg("--download-root")
        .arg(f.root.path().join("downloads"))
        .current_dir(f.root.path())
        .env("JIRA_API_TOKEN", "fixture-secret")
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_jira-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut restarted = ().serve(TokioChildProcess::new(restarted_command).unwrap()).await.unwrap();
    let restarted_requests = f.openapi.requests();
    assert_eq!(restarted_requests.len(), 2);
    assert!(restarted_requests.iter().all(|request| {
        request.target.contains(source_secret) && request.authorization.is_none()
    }));
    let refreshed = call(
        &restarted,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}"}),
    )
    .await;
    assert_eq!(refreshed["version"], "changed-after-startup");
    assert_eq!(
        refreshed["endpoint"]["summary"],
        "Changed after the daemon fetched its source"
    );
    assert!(!refreshed.to_string().contains(source_secret));
    assert_eq!(f.openapi.requests().len(), 2);
    restarted.close().await.unwrap();
}

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// GET and catalog consume OpenAPI, while help, downloads and assignment do not.
// Scenario: (JIRA-009-e) | specs/jira/spec.md#scenario-schema-free-native-commands-skip-openapi
// Help, download, self-assignment and source-free config checks do not consume ignored schema inputs; GET requires a valid source.
// Proves: GET rejects missing, unreadable, malformed and unreachable sources before Jira traffic and succeeds with a valid URL; schema-free operations ignore those sources.
// Flow: run native help, GET, download, assignment and configuration checks against local Jira/OpenAPI fixtures with absent, invalid and valid sources, checking results and request logs.
#[tokio::test]
async fn schema_free_native_commands_skip_openapi() {
    let f = Fixture::start().await;
    let missing_snapshot = f.root.path().join("missing-openapi.json");
    let malformed_snapshot = f.root.path().join("malformed-openapi.json");
    std::fs::write(&malformed_snapshot, b"{broken").unwrap();
    f.openapi
        .set_response("200 OK", b"{broken".to_vec(), None, None, Duration::ZERO);
    let malformed_source_url = "http://[::1";
    let unreachable_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let unreachable_port = unreachable_listener.local_addr().unwrap().port();
    drop(unreachable_listener);
    let unreachable_source_url = format!("http://127.0.0.1:{unreachable_port}/openapi.json");

    let source_free_help = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
        .args(["--openapi-snapshot"])
        .arg(&malformed_snapshot)
        .args(["get", "--help"])
        .output()
        .await
        .unwrap();
    assert!(
        source_free_help.status.success(),
        "{}",
        process_text(&source_free_help)
    );
    assert!(String::from_utf8_lossy(&source_free_help.stdout).contains("Usage:"));
    assert!(f.openapi.requests().is_empty());

    let config_only = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
        .arg("check-config")
        .output()
        .await
        .unwrap();
    assert!(
        config_only.status.success(),
        "{}",
        process_text(&config_only)
    );
    let config_value: Value =
        serde_yaml_ng::from_str(&String::from_utf8_lossy(&config_only.stdout)).unwrap();
    assert_eq!(config_value["valid"], true);

    let mut get = f.native_cli_without_source(false, 5);
    let output = get
        .args(["get", "--path", "/rest/api/2/issue/TEST-123"])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success(), "{}", process_text(&output));
    assert!(process_text(&output).contains("--openapi-url is required"));

    let mut get_with_missing_snapshot = f.native_cli_without_source(false, 5);
    let output = get_with_missing_snapshot
        .args(["--openapi-snapshot"])
        .arg(&missing_snapshot)
        .args(["get", "--path", "/rest/api/2/issue/TEST-123"])
        .output()
        .await
        .unwrap();
    assert!(
        !output.status.success(),
        "unreadable snapshot must fail GET: {}",
        process_text(&output)
    );

    let mut download = f.native_cli_without_source(false, 5);
    let output = download
        .args([
            "get",
            "--attachment-id",
            "21",
            "--save-as",
            "native-no-source.bin",
        ])
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{}", process_text(&output));
    assert!(
        f.root
            .path()
            .join("downloads/native-no-source.bin")
            .exists()
    );

    let mut download_with_malformed_snapshot = f.native_cli_without_source(false, 5);
    let output = download_with_malformed_snapshot
        .args(["--openapi-snapshot"])
        .arg(&malformed_snapshot)
        .args([
            "get",
            "--attachment-id",
            "22",
            "--save-as",
            "native-malformed-snapshot.bin",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "malformed ignored snapshot must not affect download: {}",
        process_text(&output)
    );
    assert!(
        f.root
            .path()
            .join("downloads/native-malformed-snapshot.bin")
            .exists()
    );

    let mut assignment = f.native_cli_without_source(true, 5);
    let output = assignment
        .args(["assign-self", "TEST-123"])
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{}", process_text(&output));

    let mut assignment_with_url = f.native_cli_without_source(true, 5);
    let assignment_request_start = f.requests.lock().unwrap().len();
    let output = assignment_with_url
        .args(["--openapi-url", f.openapi.url(), "assign-self", "TEST-123"])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "reachable source with a malformed document must not affect assignment: {}",
        process_text(&output)
    );
    let assignment_value: Value =
        serde_yaml_ng::from_str(&String::from_utf8_lossy(&output.stdout)).unwrap();
    assert_eq!(assignment_value["issue"], "TEST-123");
    assert_eq!(assignment_value["accepted"], true);
    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), assignment_request_start + 2);
        assert!(
            requests[assignment_request_start].starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1")
        );
        assert!(
            requests[assignment_request_start + 1]
                .starts_with("JIRA: PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1")
        );
    }
    assert!(f.openapi.requests().is_empty());

    let clear_proxy_environment = |command: &mut tokio::process::Command| {
        for variable in [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            command.env_remove(variable);
        }
    };
    for (label, source_url, attachment_id) in [
        ("malformed", malformed_source_url, "23"),
        ("unreachable", unreachable_source_url.as_str(), "24"),
    ] {
        let get_request_start = f.requests.lock().unwrap().len();
        let mut get = f.native_cli_without_source(false, 5);
        clear_proxy_environment(&mut get);
        let output = get
            .args([
                "--openapi-url",
                source_url,
                "get",
                "--path",
                "/rest/api/2/issue/TEST-123",
            ])
            .output()
            .await
            .unwrap();
        assert!(
            !output.status.success(),
            "{label}: {}",
            process_text(&output)
        );
        assert_eq!(f.requests.lock().unwrap().len(), get_request_start);
        assert!(f.openapi.requests().is_empty());

        let filename = format!("native-{label}-source.bin");
        let download_request_start = f.requests.lock().unwrap().len();
        let mut download = f.native_cli_without_source(false, 5);
        clear_proxy_environment(&mut download);
        let output = download
            .args([
                "--openapi-url",
                source_url,
                "get",
                "--attachment-id",
                attachment_id,
            ])
            .args(["--save-as"])
            .arg(&filename)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{label} OpenAPI URL must not affect download: {}",
            process_text(&output)
        );
        let value: Value =
            serde_yaml_ng::from_str(&String::from_utf8_lossy(&output.stdout)).unwrap();
        assert_eq!(value["filename"].as_str(), Some(filename.as_str()));
        assert_eq!(value["bytes"], 4);
        assert_eq!(
            std::fs::read(f.root.path().join("downloads").join(&filename)).unwrap(),
            [0, 1, 2, 255]
        );
        {
            let requests = f.requests.lock().unwrap();
            assert_eq!(requests.len(), download_request_start + 2);
            assert!(requests[download_request_start].starts_with(&format!(
                "JIRA: GET /rest/api/2/attachment/{attachment_id} HTTP/1.1"
            )));
            assert!(requests[download_request_start + 1].starts_with(&format!(
                "JIRA: GET /secure/attachment/{attachment_id}/proof.bin HTTP/1.1"
            )));
        }
        assert!(f.openapi.requests().is_empty());

        let assignment_request_start = f.requests.lock().unwrap().len();
        let mut assignment = f.native_cli_without_source(true, 5);
        clear_proxy_environment(&mut assignment);
        let output = assignment
            .args(["--openapi-url", source_url, "assign-self", "TEST-123"])
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{label} OpenAPI URL must not affect self-assignment: {}",
            process_text(&output)
        );
        let value: Value =
            serde_yaml_ng::from_str(&String::from_utf8_lossy(&output.stdout)).unwrap();
        assert_eq!(value["issue"], "TEST-123");
        assert_eq!(value["accepted"], true);
        assert!(
            value["message"]
                .as_str()
                .unwrap()
                .contains("not independently verified")
        );
        {
            let requests = f.requests.lock().unwrap();
            assert_eq!(requests.len(), assignment_request_start + 2);
            assert!(
                requests[assignment_request_start]
                    .starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1")
            );
            assert!(
                requests[assignment_request_start + 1]
                    .starts_with("JIRA: PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1")
            );
            assert!(
                requests[assignment_request_start].contains("authorization: Bearer fixture-secret")
            );
            assert!(
                requests[assignment_request_start + 1]
                    .contains("authorization: Bearer fixture-secret")
            );
            assert_eq!(
                requests[assignment_request_start + 1]
                    .split_once("\r\n\r\n")
                    .unwrap()
                    .1,
                r#"{"name":"fixture-reader"}"#
            );
        }
        assert!(f.openapi.requests().is_empty());
    }

    let before_invalid_get = f.requests.lock().unwrap().len();
    let mut unknown_route = f.native_cli_without_source(false, 5);
    let output = unknown_route
        .args(["get", "--path", "/rest/api/2/unreviewed-route"])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    let mut unknown_query = f.native_cli_without_source(false, 5);
    let output = unknown_query
        .args([
            "get",
            "--path",
            "/rest/api/2/issue/TEST-123",
            "--query",
            "unapproved=value",
        ])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(f.requests.lock().unwrap().len(), before_invalid_get);

    let missing_catalog = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
        .arg("catalog")
        .output()
        .await
        .unwrap();
    assert!(!missing_catalog.status.success());
    assert!(process_text(&missing_catalog).contains("--openapi-url is required"));
    assert!(f.openapi.requests().is_empty());

    let malformed_check = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
        .args(["--openapi-url", f.openapi.url(), "check-config"])
        .output()
        .await
        .unwrap();
    assert!(!malformed_check.status.success());
    assert!(process_text(&malformed_check).contains("OpenAPI document is not valid JSON"));
    let malformed_catalog = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
        .args(["--openapi-url", f.openapi.url(), "catalog"])
        .output()
        .await
        .unwrap();
    assert!(!malformed_catalog.status.success());
    assert!(process_text(&malformed_catalog).contains("OpenAPI document is not valid JSON"));
    assert_eq!(f.openapi.requests().len(), 2);

    let malformed_snapshot_check = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
        .args(["--openapi-snapshot"])
        .arg(&malformed_snapshot)
        .arg("check-config")
        .output()
        .await
        .unwrap();
    assert!(!malformed_snapshot_check.status.success());
    assert!(process_text(&malformed_snapshot_check).contains("OpenAPI document is not valid JSON"));

    f.openapi
        .replace_document(openapi_fixture::synthetic_document());
    let configured_check = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-cli"))
        .args(["--openapi-url", f.openapi.url(), "check-config"])
        .output()
        .await
        .unwrap();
    assert!(
        configured_check.status.success(),
        "{}",
        process_text(&configured_check)
    );
    assert_eq!(f.openapi.requests().len(), 3);
    let output = f
        .native_cli(false, 5)
        .args(["get", "--path", "/rest/api/2/issue/TEST-123"])
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{}", process_text(&output));
    let value: Value = serde_yaml_ng::from_str(&String::from_utf8_lossy(&output.stdout)).unwrap();
    assert_eq!(value["data"]["key"], "TEST-123");
    assert_eq!(f.openapi.requests().len(), 4);
}

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// Daemon schema is optional and its pinned path is forwarded only to schema consumers.
// Scenario: (JIRA-009-f) | specs/jira/spec.md#scenario-optional-daemon-source-and-conditional-snapshot-forwarding
// No-source MCP startup retains download, write-gated assignment and JQL watches; GET requires a source.
// Requirement: (CMD-015) | specs/cmd/spec.md#requirement-cmd-015-cli-first-mcp-adapters
// Startup configuration remains immutable while child invocations preserve literal command arguments.
// Scenario: (CMD-015-c) | specs/cmd/spec.md#scenario-pinned-startup-configuration
// The recording companion confirms GET, catalog and source-validating check-config receive the pinned snapshot; download and assignment remain schema-free.
// Proves: a no-source daemon serves assignment/JQL but rejects GET/catalog; a configured daemon fetches once and forwards snapshots to GET/catalog/config, not schema-free commands.
// Flow: install a recording companion, exercise no-source and configured production daemons, and assert source counts, results and child argv.
#[tokio::test]
async fn optional_daemon_source_and_conditional_snapshot_forwarding() {
    let f = Fixture::start().await;
    let recording = recording_companion(f.root.path());

    let mut no_source_command = f.command_without_openapi(true, 5);
    no_source_command
        .env("PATH", &recording.path)
        .env("JIRA_CLI_ARGV_LOG", &recording.log)
        .env("JIRA_CLI_REAL", env!("CARGO_BIN_EXE_jira-cli"));
    let mut no_source = ().serve(TokioChildProcess::new(no_source_command).unwrap()).await.unwrap();
    assert!(f.openapi.requests().is_empty());

    let config = call_literal(&no_source, vec!["check-config".into()]).await;
    assert_eq!(config["valid"], true);
    let missing_catalog = call_literal(&no_source, vec!["catalog".into()]).await;
    assert!(
        missing_catalog["error"]
            .as_str()
            .unwrap()
            .contains("--openapi-url is required"),
        "{missing_catalog}"
    );

    let help = no_source
        .peer()
        .call_tool(
            CallToolRequestParams::new("jira_command")
                .with_arguments(json!({"args":["--help"]}).as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    assert!(help.content[0].as_text().unwrap().text.contains("Usage:"));
    let invalid = call_literal(&no_source, vec!["not-a-command".into()]).await;
    assert!(invalid["error"].as_str().is_some());

    let read = call_literal(
        &no_source,
        vec![
            "get".into(),
            "--path".into(),
            "/rest/api/2/issue/TEST-123".into(),
            "--query".into(),
            "fields=summary".into(),
        ],
    )
    .await;
    assert!(
        read["error"]
            .as_str()
            .unwrap()
            .contains("--openapi-url is required")
    );
    let download = call_literal(
        &no_source,
        vec![
            "get".into(),
            "--attachment-id".into(),
            "20".into(),
            "--save-as".into(),
            "no-source.bin".into(),
        ],
    )
    .await;
    assert_eq!(download["bytes"], 4, "{download}");
    let command_value = call_literal(
        &no_source,
        vec!["get".into(), "--path".into(), "catalog".into()],
    )
    .await;
    assert!(command_value["error"].as_str().is_some());
    let help_value = call_literal(
        &no_source,
        vec![
            "get".into(),
            "--path".into(),
            "/rest/api/2/issue/TEST-123".into(),
            "--query".into(),
            "fields=--help".into(),
        ],
    )
    .await;
    assert!(help_value["error"].is_string());

    let assignment = call_literal(&no_source, vec!["assign-self".into(), "TEST-123".into()]).await;
    assert_eq!(assignment["accepted"], true);
    let created = no_source
        .peer()
        .call_tool(
            CallToolRequestParams::new("jira_jql_watch").with_arguments(
                json!({"action":"create","jql":"project = TEST"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_ne!(created.is_error, Some(true), "{created:?}");
    let created: Value = serde_json::from_str(&created.content[0].as_text().unwrap().text).unwrap();
    let watch_id = created["watch_id"].as_str().unwrap();
    let cancelled = no_source
        .peer()
        .call_tool(
            CallToolRequestParams::new("jira_jql_watch").with_arguments(
                json!({"action":"cancel","watch_id":watch_id})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_ne!(cancelled.is_error, Some(true), "{cancelled:?}");
    no_source.close().await.unwrap();
    assert!(f.openapi.requests().is_empty());

    let no_source_invocations = recorded_cli_invocations(&recording.log);
    assert!(!no_source_invocations.is_empty());
    assert!(
        no_source_invocations.iter().all(|args| {
            !args.iter().any(|argument| {
                argument == "--openapi-snapshot" || argument == "startup-snapshot-placeholder"
            })
        }),
        "no-source children must not receive the placeholder snapshot: {no_source_invocations:?}"
    );

    std::fs::write(&recording.log, "").unwrap();
    let mut configured_command = f.write_command_with_timeout(true, true, 5);
    configured_command
        .env("PATH", &recording.path)
        .env("JIRA_CLI_ARGV_LOG", &recording.log)
        .env("JIRA_CLI_REAL", env!("CARGO_BIN_EXE_jira-cli"));
    let mut configured =
        ().serve(TokioChildProcess::new(configured_command).unwrap())
            .await
            .unwrap();
    assert_eq!(f.openapi.requests().len(), 1);

    let configured_help = configured
        .peer()
        .call_tool(
            CallToolRequestParams::new("jira_command")
                .with_arguments(json!({"args":["--help"]}).as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    assert!(
        configured_help.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("Usage:")
    );
    let catalog_help = configured
        .peer()
        .call_tool(
            CallToolRequestParams::new("jira_command").with_arguments(
                json!({"args":["catalog","--help"]})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert!(
        catalog_help.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("Usage:")
    );
    let invalid = call_literal(&configured, vec!["not-a-command".into()]).await;
    assert!(invalid["error"].as_str().is_some());
    let path_value = call_literal(
        &configured,
        vec!["get".into(), "--path".into(), "catalog".into()],
    )
    .await;
    assert!(path_value["error"].as_str().is_some());
    let help_value = call_literal(
        &configured,
        vec![
            "get".into(),
            "--path".into(),
            "/rest/api/2/issue/TEST-123".into(),
            "--query".into(),
            "fields=--help".into(),
        ],
    )
    .await;
    assert_eq!(help_value["data"]["key"], "TEST-123");
    let download = call_literal(
        &configured,
        vec![
            "get".into(),
            "--attachment-id".into(),
            "21".into(),
            "--save-as".into(),
            "configured-source.bin".into(),
        ],
    )
    .await;
    assert_eq!(download["filename"], "configured-source.bin");
    assert_eq!(download["bytes"], 4);
    assert!(
        f.root
            .path()
            .join("downloads/configured-source.bin")
            .exists()
    );
    let assignment = call_literal(&configured, vec!["assign-self".into(), "TEST-123".into()]).await;
    assert_eq!(assignment["accepted"], true);
    let catalog = call_literal(&configured, vec!["catalog".into()]).await;
    assert!(catalog["endpoint_count"].as_u64().unwrap() > 0);
    let check = call_literal(&configured, vec!["check-config".into()]).await;
    assert_eq!(check["valid"], true);
    assert_eq!(f.openapi.requests().len(), 1);
    configured.close().await.unwrap();

    let invocations = recorded_cli_invocations(&recording.log);
    assert!(invocations.iter().any(|args| {
        args.last()
            .is_some_and(|argument| argument == "check-config")
            && args.iter().any(|argument| argument == "--openapi-snapshot")
    }));
    assert!(invocations.iter().any(|args| {
        args.last().is_some_and(|argument| argument == "catalog")
            && !args.windows(2).any(|pair| pair == ["get", "--path"])
            && args.iter().any(|argument| argument == "--openapi-snapshot")
    }));
    let snapshot_free =
        |args: &[String]| !args.iter().any(|argument| argument == "--openapi-snapshot");
    let get_paths: Vec<_> = invocations
        .iter()
        .filter(|args| args.windows(2).any(|pair| pair == ["get", "--path"]))
        .collect();
    assert!(get_paths.len() >= 2, "{get_paths:?}");
    assert!(get_paths.iter().all(|args| !snapshot_free(args)));
    let downloads: Vec<_> = invocations
        .iter()
        .filter(|args| {
            args.windows(2)
                .any(|pair| pair == ["get", "--attachment-id"])
        })
        .collect();
    assert_eq!(downloads.len(), 1, "{downloads:?}");
    assert!(downloads.iter().all(|args| snapshot_free(args)));
    let assignments: Vec<_> = invocations
        .iter()
        .filter(|args| {
            args.windows(2)
                .any(|pair| pair == ["assign-self", "TEST-123"])
        })
        .collect();
    assert_eq!(assignments.len(), 1, "{assignments:?}");
    assert!(assignments.iter().all(|args| snapshot_free(args)));
    for args in &invocations {
        let has_snapshot = args.iter().any(|argument| argument == "--openapi-snapshot");
        let is_help = args.last().is_some_and(|argument| argument == "--help");
        let is_download = args
            .windows(2)
            .any(|pair| pair == ["get", "--attachment-id"]);
        let is_assignment = args
            .windows(2)
            .any(|pair| pair == ["assign-self", "TEST-123"]);
        let is_invalid = args
            .last()
            .is_some_and(|argument| argument == "not-a-command");
        let is_catalog_help = args.windows(2).any(|pair| pair == ["catalog", "--help"]);
        if is_help || is_download || is_assignment || is_invalid || is_catalog_help {
            assert!(
                !has_snapshot,
                "schema-free child received snapshot: {args:?}"
            );
        }
        assert!(
            !args.iter().any(|argument| argument == "--openapi-url"),
            "source URL must not reach a child: {args:?}"
        );
    }
}

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// Runtime OpenAPI determines documented GETs and queries but cannot override safety boundaries.
// Scenario: (JIRA-009-d) | specs/jira/spec.md#scenario-hostile-document-cannot-broaden-policy
// Added GETs and query names are callable at the fixed origin, while blocked actions, write-only shadows and side-effect options fail closed.
// Requirement: (JIRA-001) | specs/jira/spec.md#requirement-jira-001-fixed-origin-get
// Documented routes and queries are subject to the safety denylist and fixed origin.
// Scenario: (JIRA-001-e) | specs/jira/spec.md#scenario-strict-read-only-execution-policy
// Documented GETs and query names reach the fixed server; unknown, write-only and blocked routes fail before HTTP.
// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Source documentation cannot enable the separate startup-gated assignment command.
// Scenario: (JIRA-007-a) | specs/jira/spec.md#scenario-startup-write-gate-requires-site-and-cannot-be-overridden
// Assignment remains disabled when the MCP server was not started with --write.
// Proves: source-added GETs and queries use the fixed authenticated origin; write-only shadows, known unsafe and mutation-verb routes, unsafe paths and side-effect options remain blocked.
// Flow: mutate a loopback OpenAPI fixture with GETs, a write-only shadow, mutation routes, alternate server and option defaults; exercise catalog/get/assignment and inspect request logs.
#[tokio::test]
async fn hostile_openapi_metadata_cannot_broaden_policy() {
    let f = Fixture::start().await;
    let mut document = openapi_fixture::synthetic_document();
    document["servers"] = json!([{"url":f.foreign}]);
    document["paths"]["/api/2/attacker-added"] = json!({
        "get":{"tags":["attacker"],"summary":"Unreviewed source route","parameters":[]}
    });
    document["paths"]["/api/2/issue/write-only"] = json!({"post":{}});
    document["paths"]["/api/2/admin/delete-all"] = json!({"get":{}});
    document["paths"]["/api/2/issue/{issueIdOrKey}"]["put"] = json!({
        "summary":"A source method never changes the fixed GET-only adapter"
    });
    let issue_parameters = document["paths"]["/api/2/issue/{issueIdOrKey}"]["get"]["parameters"]
        .as_array_mut()
        .unwrap();
    issue_parameters.push(json!({
        "name":"unapprovedQuery",
        "in":"query",
        "description":"Source-only parameter",
        "schema":{"type":"string"}
    }));
    for parameter in issue_parameters {
        if parameter["name"] == "updateHistory" {
            parameter["schema"] = json!({"type":"string","default":"true","enum":["true"]});
        }
    }
    let flush_parameters = document["paths"]["/api/2/user/duplicated/count"]["get"]["parameters"]
        .as_array_mut()
        .unwrap();
    for parameter in flush_parameters {
        if parameter["name"] == "flush" {
            parameter["schema"] = json!({"type":"string","default":"true","enum":["true"]});
        }
    }
    document["paths"]["/api/2/screens"]["get"]["summary"] =
        json!("Source claims this blocked route is safe");
    f.openapi.replace_document(document);

    let mut client = f.client().await;
    let overview = call(&client, "jira_catalog", json!({})).await;
    assert_eq!(overview["endpoint_count"], 185);
    assert_eq!(overview["callable_endpoint_count"], 182);
    let summaries = call(&client, "jira_catalog", json!({"search":"attacker-added"})).await;
    assert_eq!(summaries["total"], 1);
    assert!(
        call(
            &client,
            "jira_catalog",
            json!({"path":"/rest/api/2/issue/write-only"})
        )
        .await["error"]
            .is_string()
    );
    let issue = call(
        &client,
        "jira_catalog",
        json!({"path":"/rest/api/2/issue/{issueIdOrKey}"}),
    )
    .await;
    let endpoint = &issue["endpoint"];
    assert_eq!(endpoint["jira_get_supported"], true);
    assert!(
        endpoint["example"]["query"]
            .get("unapprovedQuery")
            .is_some()
    );
    assert_eq!(endpoint["example"]["query"]["updateHistory"], "false");
    let screen = call(
        &client,
        "jira_catalog",
        json!({"path":"/rest/api/2/screens"}),
    )
    .await;
    assert_eq!(screen["endpoint"]["jira_get_supported"], false);

    for request in [
        json!({"path":"/rest/api/2/issue/TEST-123","query":{"undocumented":"x"}}),
        json!({"path":"/rest/api/2/issue/TEST-123","query":{"updateHistory":"true"}}),
        json!({"path":"/rest/api/2/user/duplicated/count","query":{"flush":"true"}}),
        json!({"path":"/rest/api/2/issue/write-only"}),
        json!({"path":"/rest/api/2/admin/delete-all"}),
        json!({"path":"/rest/api/2/email-templates"}),
        json!({"path":"/rest/api/2/screens"}),
        json!({"path":"/rest/api/2/issue/../myself"}),
        json!({"path":"/rest/api/2/issue/TEST%2d123"}),
        json!({"path":"https://example.com/rest/api/2/myself"}),
        json!({"path":"/rest/api/2/issue/TEST\n123"}),
    ] {
        assert!(call(&client, "jira_get", request).await["error"].is_string());
    }
    let assignment = call_literal(&client, vec!["assign-self".into(), "TEST-123".into()]).await;
    assert!(assignment["error"].as_str().unwrap().contains("disabled"));

    let allowed = call(
        &client,
        "jira_get",
        json!({"path":"/rest/api/2/issue/TEST-123","query":{"unapprovedQuery":"x"}}),
    )
    .await;
    assert!(allowed["data"].is_object());
    let added = call(
        &client,
        "jira_get",
        json!({"path":"/rest/api/2/attacker-added"}),
    )
    .await;
    assert!(added["data"].is_object(), "{added}");
    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[0]
                .starts_with("JIRA: GET /rest/api/2/issue/TEST-123?unapprovedQuery=x HTTP/1.1")
        );
        assert!(requests[0].contains("authorization: Bearer fixture-secret"));
        assert!(!requests.iter().any(|request| request.starts_with("ROGUE:")));
    }
    assert_eq!(f.openapi.requests().len(), 1);
    client.close().await.unwrap();
}

// Requirement: (JIRA-009) | specs/jira/spec.md#requirement-jira-009-runtime-openapi-source
// OpenAPI source access is unauthenticated, redacted, unredirected and bounded before parsing.
// Scenario: (JIRA-009-c) | specs/jira/spec.md#scenario-openapi-source-validation-and-bounds
// Unsafe URLs and status, deadline, truncation, size, JSON, structure, reference or expansion failures return categorical errors without source data.
// Proves: source URL and body data stay out of public errors, typed IPv6 loopback is accepted while non-loopback HTTP IPv6 is rejected before contact, the separate client sends no Authorization header, redirects/retries/TLS bypasses are absent, and bounded validation rejects malformed or amplified input.
// Flow: run the production Jira CLI against controlled IPv4/available IPv6 loopback HTTP sources and an untrusted HTTPS fixture, reject a documentation-range IPv6 source before contact, mutate status/body/length/schema/reference metadata, and assert safe failures, single source requests, no proxy/redirect target contact, no Jira traffic, and no secret marker in output.
#[tokio::test]
async fn openapi_source_security_and_validation() {
    let f = Fixture::start().await;
    let source_secret = "OPENAPI_URL_QUERY_SECRET";
    let body_secret = "OPENAPI_DOCUMENT_BODY_SECRET";
    let source_url = f.openapi.url_with_query(&format!("source={source_secret}"));

    let credential_url = source_url.replacen(
        "http://",
        "http://source-user:OPENAPI_URL_CREDENTIAL_SECRET@",
        1,
    );
    let fragment_url = format!("{source_url}#OPENAPI_URL_FRAGMENT_SECRET");
    let remote_http_url = format!("http://example.invalid/openapi.json?source={source_secret}");
    for (url, marker) in [
        (credential_url.as_str(), "OPENAPI_URL_CREDENTIAL_SECRET"),
        (fragment_url.as_str(), "OPENAPI_URL_FRAGMENT_SECRET"),
        (remote_http_url.as_str(), source_secret),
    ] {
        let output = run_native_catalog(url, 1).await;
        let text = process_text(&output);
        assert!(!output.status.success());
        assert!(text.contains("openapi-url"), "{text}");
        assert!(!text.contains(marker), "{text}");
    }
    assert!(
        f.openapi.requests().is_empty(),
        "rejected URLs must not contact the source"
    );

    let non_loopback_ipv6 = "http://[2001:db8::1]:1/openapi.json";
    let rejected_ipv6 = run_native_catalog(non_loopback_ipv6, 1).await;
    let text = process_text(&rejected_ipv6);
    assert!(!rejected_ipv6.status.success(), "{text}");
    assert!(
        text.contains("must use HTTPS or HTTP on localhost/loopback"),
        "{text}"
    );
    assert!(!text.contains("OpenAPI download failed"), "{text}");
    assert!(f.openapi.requests().is_empty());

    match openapi_fixture::OpenApiFixture::start_on(IpAddr::V6(Ipv6Addr::LOCALHOST)).await {
        Ok(ipv6) => {
            let output = run_native_catalog(ipv6.url(), 1).await;
            let text = process_text(&output);
            assert!(output.status.success(), "{text}");
            assert!(text.contains("fixture-1.0"), "{text}");
            let requests = ipv6.requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].target, "/openapi.json");
            assert!(requests[0].authorization.is_none());
            assert_eq!(ipv6.redirect_request_count(), 0);
        }
        Err(error) => eprintln!("Skipping IPv6 source acceptance; ::1 is unavailable: {error}"),
    }

    let tls = run_native_catalog(&f.site, 1).await;
    assert!(!tls.status.success());
    assert!(process_text(&tls).contains("OpenAPI download failed"));
    assert!(f.requests.lock().unwrap().is_empty());

    let before_status = f.openapi.requests().len();
    f.openapi.set_response(
        "503 Service Unavailable",
        format!("{body_secret} {source_secret}").into_bytes(),
        None,
        None,
        Duration::ZERO,
    );
    let status = run_native_catalog(&source_url, 1).await;
    let text = process_text(&status);
    assert!(!status.status.success());
    assert!(text.contains("HTTP status 503"), "{text}");
    assert!(
        !text.contains(source_secret) && !text.contains(body_secret),
        "{text}"
    );
    assert_eq!(
        f.openapi.requests().len(),
        before_status + 1,
        "source request must not retry"
    );

    let before_redirect = f.openapi.requests().len();
    f.openapi.set_response(
        "302 Found",
        format!("{body_secret} {source_secret}").into_bytes(),
        None,
        Some(f.openapi.redirect_url()),
        Duration::ZERO,
    );
    let redirect = run_native_catalog(&source_url, 1).await;
    let text = process_text(&redirect);
    assert!(!redirect.status.success());
    assert!(text.contains("HTTP status 302"), "{text}");
    assert!(
        !text.contains(source_secret) && !text.contains(body_secret),
        "{text}"
    );
    assert_eq!(f.openapi.requests().len(), before_redirect + 1);
    assert_eq!(
        f.openapi.redirect_request_count(),
        0,
        "redirect target was contacted"
    );

    let before_timeout = f.openapi.requests().len();
    f.openapi
        .set_response("200 OK", b"{}".to_vec(), None, None, Duration::from_secs(3));
    let started = tokio::time::Instant::now();
    let timeout = run_native_catalog(&source_url, 1).await;
    let text = process_text(&timeout);
    assert!(!timeout.status.success());
    assert!(text.contains("deadline expired"), "{text}");
    assert!(
        !text.contains(source_secret) && !text.contains(body_secret),
        "{text}"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(f.openapi.requests().len(), before_timeout + 1);

    let mut cases: Vec<(Vec<u8>, Option<usize>, &'static str)> = vec![
        (
            format!("{body_secret} partial").into_bytes(),
            Some(100),
            "response stream failed",
        ),
        (
            Vec::new(),
            Some(8 * 1024 * 1024 + 1),
            "exceeds the 8 MiB limit",
        ),
        (
            vec![b'x'; 8 * 1024 * 1024 + 1],
            None,
            "exceeds the 8 MiB limit",
        ),
        (b"{broken".to_vec(), None, "not valid JSON"),
        (b"[]".to_vec(), None, "root must be an object"),
        (
            br#"{"openapi":"3.0.1","paths":{}}"#.to_vec(),
            None,
            "info object",
        ),
        (
            br#"{"openapi":"3.0.1","info":{"version":"x"}}"#.to_vec(),
            None,
            "paths field",
        ),
    ];
    let mut document = openapi_fixture::synthetic_document();
    document["openapi"] = json!("2.0.0");
    cases.push((
        serde_json::to_vec(&document).unwrap(),
        None,
        "supported 3.x",
    ));
    let mut document = openapi_fixture::synthetic_document();
    document["info"].as_object_mut().unwrap().remove("version");
    cases.push((serde_json::to_vec(&document).unwrap(), None, "info.version"));
    let mut document = openapi_fixture::synthetic_document();
    document["paths"] = json!([]);
    cases.push((serde_json::to_vec(&document).unwrap(), None, "paths field"));
    let mut document = openapi_fixture::synthetic_document();
    let myself = document["paths"]["/api/2/myself"].clone();
    document["paths"]["/rest/api/2/myself"] = myself;
    cases.push((
        serde_json::to_vec(&document).unwrap(),
        None,
        "duplicate normalized paths",
    ));
    let mut document = openapi_fixture::synthetic_document();
    document["paths"]["/api/2/myself"]["get"]["parameters"] = json!([{"in":"query"}]);
    cases.push((
        serde_json::to_vec(&document).unwrap(),
        None,
        "missing or oversized name",
    ));
    let mut document = openapi_fixture::synthetic_document();
    document["paths"]["/api/2/myself"]["get"]["parameters"] =
        json!([{"name":"x".repeat(257),"in":"query"}]);
    cases.push((
        serde_json::to_vec(&document).unwrap(),
        None,
        "missing or oversized name",
    ));
    let mut document = openapi_fixture::synthetic_document();
    document["paths"]["/api/2/search"]["get"]["parameters"][0] =
        json!({"$ref":"https://example.invalid/openapi.json#/parameters/remote"});
    cases.push((
        serde_json::to_vec(&document).unwrap(),
        None,
        "local and non-recursive",
    ));
    let mut document = openapi_fixture::synthetic_document();
    document["components"]["parameters"]["nested"] =
        json!({"$ref":"#/components/parameters/syntheticMaxResults"});
    document["paths"]["/api/2/search"]["get"]["parameters"][0] =
        json!({"$ref":"#/components/parameters/nested"});
    cases.push((
        serde_json::to_vec(&document).unwrap(),
        None,
        "resolve directly to an object",
    ));
    let mut document = openapi_fixture::synthetic_document();
    let parameters: Vec<_> = (0..257)
        .map(|index| json!({"name":format!("parameter-{index}"),"in":"query"}))
        .collect();
    document["paths"]["/api/2/myself"]["get"]["parameters"] = json!(parameters);
    cases.push((
        serde_json::to_vec(&document).unwrap(),
        None,
        "too many parameters",
    ));
    let mut document = openapi_fixture::synthetic_document();
    document["components"]["parameters"]["amplifier"] = json!({
        "name":"untrustedMetadata",
        "in":"header",
        "description":"x".repeat(60 * 1024),
        "schema":{"type":"string"}
    });
    for item in document["paths"].as_object_mut().unwrap().values_mut() {
        item["parameters"] = json!([{"$ref":"#/components/parameters/amplifier"}]);
    }
    cases.push((
        serde_json::to_vec(&document).unwrap(),
        None,
        "Expanded OpenAPI metadata exceeds",
    ));
    let mut deep_document = openapi_fixture::synthetic_document();
    let mut nested = json!({});
    for _ in 0..140 {
        nested = json!({"items":nested});
    }
    deep_document["paths"]["/api/2/myself"]["get"]["description"] = nested;
    cases.push((
        serde_json::to_vec(&deep_document).unwrap(),
        None,
        "not valid JSON",
    ));

    for (body, content_length, expected) in cases {
        let before = f.openapi.requests().len();
        f.openapi
            .set_response("200 OK", body, content_length, None, Duration::ZERO);
        let timeout = if expected == "exceeds the 8 MiB limit" && content_length.is_none() {
            30
        } else {
            1
        };
        let output = run_native_catalog(&source_url, timeout).await;
        let text = process_text(&output);
        assert!(!output.status.success(), "unexpected success: {text}");
        assert!(text.contains(expected), "{expected}: {text}");
        assert!(!text.contains(source_secret), "{text}");
        assert!(!text.contains(body_secret), "{text}");
        assert_eq!(
            f.openapi.requests().len(),
            before + 1,
            "source request must not retry"
        );
    }

    assert!(
        f.openapi
            .requests()
            .iter()
            .all(|request| request.authorization.is_none()),
        "OpenAPI requests must never carry Jira authorization"
    );
    assert_eq!(f.openapi.redirect_request_count(), 0);
    assert!(
        f.requests.lock().unwrap().is_empty(),
        "native catalog must not contact Jira"
    );
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Self-assignment is the only Jira mutation and is authorized at server startup.
// Scenario: (JIRA-007-a) | specs/jira/spec.md#scenario-startup-write-gate-requires-site-and-cannot-be-overridden
// The default server cannot assign, --write requires site credentials, and MCP arguments cannot enable or replace it.
// Proves: assignment remains disabled by default, missing startup authorization fails, and both ordinary and equals-form MCP write overrides are rejected before HTTP.
// Flow: launch the production MCP server with a synthetic Jira account but no --write, request assignment and per-call overrides, launch invalid --write configurations, assert zero fixture requests, and close.
#[tokio::test]
async fn self_assignment_write_gate_and_pinned_flag() {
    let f = Fixture::start().await;
    let mut client = f.client().await;
    let disabled = call_literal(&client, vec!["assign-self".into(), "TEST-123".into()]).await;
    assert!(disabled["error"].as_str().unwrap().contains("disabled"));
    for flag in ["--write", "--write=true", "--write=false"] {
        let result = call_literal(
            &client,
            vec!["assign-self".into(), "TEST-123".into(), flag.into()],
        )
        .await;
        assert!(result["error"].as_str().unwrap().contains("pinned"));
    }
    assert!(f.requests.lock().unwrap().is_empty());
    client.close().await.unwrap();

    let missing_site = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"))
        .args(["--openapi-url", f.openapi.url()])
        .arg("--write")
        .env("JIRA_API_TOKEN", "fixture-secret")
        .output()
        .await
        .unwrap();
    assert!(!missing_site.status.success());
    assert!(!String::from_utf8_lossy(&missing_site.stderr).contains("fixture-secret"));

    let missing_token = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"))
        .args([
            "--openapi-url",
            f.openapi.url(),
            "--write",
            "--jira-site",
            &f.site,
        ])
        .env_remove("JIRA_API_TOKEN")
        .output()
        .await
        .unwrap();
    assert!(!missing_token.status.success());
    assert!(String::from_utf8_lossy(&missing_token.stderr).contains("JIRA_API_TOKEN"));
    assert!(f.requests.lock().unwrap().is_empty());
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Issue identifiers are restricted to one validated Jira key or positive numeric ID.
// Scenario: (JIRA-007-b) | specs/jira/spec.md#scenario-issue-identifiers-are-validated-before-network
// URLs, path/query escapes, controls, dot segments, zero IDs and oversized values are rejected before Jira traffic.
// Proves: the positional ISSUE is validated as a bounded path segment before either fixed request can run.
// Flow: launch the write-enabled production MCP server, submit invalid positional keys and IDs through jira_command, assert each structured error and zero TLS requests, then close.
#[tokio::test]
async fn self_assignment_rejects_unsafe_issue_inputs() {
    let f = Fixture::start().await;
    let mut client = f.write_client().await;
    let mut invalid = vec![
        "".to_owned(),
        "0".into(),
        "-1".into(),
        "https://jira.example.com/browse/TEST-123".into(),
        "/rest/api/2/issue/TEST-123".into(),
        "TEST-123/assignee".into(),
        "TEST-123\\assignee".into(),
        "TEST-123%2Fassignee".into(),
        "TEST-123?x=y".into(),
        "TEST-123#fragment".into(),
        "TEST-0".into(),
        "TEST-123\n".into(),
        ".".into(),
        "..".into(),
        "-123".into(),
        "TEST--123".into(),
        "TEST-18446744073709551616".into(),
        "x".repeat(257),
    ];
    invalid.push("ＴＥＳＴ-123".into());
    for issue in invalid {
        let result = call_literal(&client, vec!["assign-self".into(), issue]).await;
        assert!(result["error"].is_string(), "{result}");
    }
    assert!(f.requests.lock().unwrap().is_empty());
    client.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Identity is resolved only from a bounded active Data Center profile name.
// Scenario: (JIRA-007-c) | specs/jira/spec.md#scenario-current-user-profile-must-provide-an-active-username
// Missing, inactive, deleted, malformed, oversized and sentinel profiles never fall back to key/accountId or issue a PUT.
// Proves: only an object with active true, deleted absent/false and a bounded nonempty control-free non-sentinel name can reach the assignment request.
// Flow: configure synthetic invalid /myself profiles on the loopback TLS fixture, invoke positional assignments through the production MCP boundary, and assert one scoped authenticated GET with no profile disclosure or PUT for each.
#[tokio::test]
async fn self_assignment_requires_active_exact_identity() {
    let f = Fixture::start().await;
    let mut client = f.write_client().await;
    let profiles = vec![
        MockResponse::json("200 OK", json!({"name":"fixture-reader","active":false})),
        MockResponse::json("200 OK", json!({"name":"fixture-reader"})),
        MockResponse::json(
            "200 OK",
            json!({"name":"fixture-reader","active":true,"deleted":true}),
        ),
        MockResponse::json(
            "200 OK",
            json!({"name":"fixture-reader","active":true,"deleted":"false"}),
        ),
        MockResponse::json(
            "200 OK",
            json!({"name":"fixture-reader","active":true,"deleted":null}),
        ),
        MockResponse::json(
            "200 OK",
            json!({"key":"fixture-reader","accountId":"fallback-account","active":true}),
        ),
        MockResponse::json("200 OK", json!({"name":"","active":true})),
        MockResponse::json("200 OK", json!({"name":"   ","active":true})),
        MockResponse::json("200 OK", json!({"name":"-1","active":true})),
        MockResponse::json("200 OK", json!({"name":"anonymous","active":true})),
        MockResponse::json("200 OK", json!({"name":"Anonymous","active":true})),
        MockResponse::json("200 OK", json!({"name":"fixture\nreader","active":true})),
        MockResponse::json("200 OK", json!({"name":"x".repeat(256),"active":true})),
        MockResponse::json("200 OK", json!([{"name":"fixture-reader","active":true}])),
        MockResponse::raw(
            "200 OK",
            "application/json",
            "",
            b"{broken fixture-reader".to_vec(),
        ),
        MockResponse::json(
            "200 OK",
            json!({"name":"fixture-reader","active":true,"large":"x".repeat(64 * 1024)}),
        ),
    ];
    let expected_requests = profiles.len();
    for profile in profiles {
        f.set_identity_response(profile);
        let before = f.requests.lock().unwrap().len();
        let result = call_literal(&client, vec!["assign-self".into(), "TEST-123".into()]).await;
        let error = result["error"].as_str().unwrap();
        assert!(
            error.contains("assignment PUT was not attempted"),
            "{error}"
        );
        assert!(!result.to_string().contains("fixture-reader"), "{result}");
        assert!(!result.to_string().contains("fallback-account"), "{result}");
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), before + 1);
        let request = &requests[before];
        assert!(request.starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1"));
        assert!(request.contains("authorization: Bearer fixture-secret"));
        assert!(
            request
                .to_ascii_lowercase()
                .contains("x-experimentalapi: true")
        );
        assert!(!request.starts_with("JIRA: PUT "));
    }
    assert_eq!(f.requests.lock().unwrap().len(), expected_requests);
    client.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// The active profile's exact Jira name is sent only to the fixed assignee endpoint.
// Scenario: (JIRA-007-d) | specs/jira/spec.md#scenario-assignment-uses-the-exact-self-identity
// A 204 accepts one fixed PUT with the exact username; no follow-up issue read or profile output is claimed.
// Proves: native CLI and MCP both perform only GET /myself then PUT /issue/{ISSUE}/assignee with the fixed JSON name body and scoped experimental header.
// Flow: execute a native jira-cli assignment and a literal jira_command assignment against the HTTPS fixture, inspect each request pair, exact bodies, results, redaction and request count, then close.
#[tokio::test]
async fn self_assignment_uses_fixed_wire_contract() {
    let f = Fixture::start().await;
    f.set_identity_response(MockResponse::json(
        "200 OK",
        json!({"name":"MiXeD_Fixture-λ","active":true,"deleted":false}),
    ));
    let output = f
        .native_cli(true, 10)
        .args(["assign-self", "TEST-123"])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let native_text = String::from_utf8(output.stdout).unwrap();
    let native_result: Value = serde_yaml_ng::from_str(&native_text).unwrap();
    assert_eq!(native_result["issue"], "TEST-123");
    assert_eq!(native_result["accepted"], true);
    assert!(
        native_result["message"]
            .as_str()
            .unwrap()
            .contains("not independently verified")
    );
    assert!(!native_text.contains("MiXeD_Fixture-λ"));
    assert!(!native_text.contains("fixture-secret"));
    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1"));
        assert!(requests[0].contains("authorization: Bearer fixture-secret"));
        assert!(
            requests[0]
                .to_ascii_lowercase()
                .contains("x-experimentalapi: true")
        );
        assert!(requests[1].starts_with("JIRA: PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1"));
        assert!(requests[1].contains("authorization: Bearer fixture-secret"));
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains("content-type: application/json")
        );
        assert!(
            !requests[1]
                .to_ascii_lowercase()
                .contains("x-experimentalapi:")
        );
        assert_eq!(
            requests[1].split_once("\r\n\r\n").unwrap().1,
            r#"{"name":"MiXeD_Fixture-λ"}"#
        );
    }

    let mut client = f.write_client().await;
    let mcp_result = call_literal(&client, vec!["assign-self".into(), "987654".into()]).await;
    assert_eq!(mcp_result["issue"], "987654");
    assert_eq!(mcp_result["accepted"], true);
    assert!(!mcp_result.to_string().contains("MiXeD_Fixture-λ"));
    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            4,
            "self-assignment performs no final issue GET"
        );
        assert!(requests[2].starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1"));
        assert!(
            requests[2]
                .to_ascii_lowercase()
                .contains("x-experimentalapi: true")
        );
        assert!(requests[3].starts_with("JIRA: PUT /rest/api/2/issue/987654/assignee HTTP/1.1"));
        assert_eq!(
            requests[3].split_once("\r\n\r\n").unwrap().1,
            r#"{"name":"MiXeD_Fixture-λ"}"#
        );
        assert!(
            requests
                .iter()
                .all(|request| !request.starts_with("ROGUE:"))
        );
    }
    client.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Jira assignment diagnostics are selected, bounded and redacted without following redirects.
// Scenario: (JIRA-007-e) | specs/jira/spec.md#scenario-assignment-errors-are-bounded-and-redacted
// HTTP 400/401/404/redirect errors hide private values; server/non-204 success outcomes are never claimed as accepted.
// Proves: Tested HTTP 400/401/404/302/500 assignment errors omit selected private values and never follow redirects; HTTP 200 is rejected by the only-204 acceptance rule, and a prewrite identity failure reports that no PUT occurred.
// Flow: start the controlled write-enabled fixture and call assignment through production MCP for 400/401/404/302/500 responses, asserting selected-secret removal and request/redirect counts; separately reject unexpected 200 under the HTTP-204 rule, verify prewrite 401 makes no PUT, then close.
#[tokio::test]
async fn self_assignment_sanitizes_remote_failures() {
    let f = Fixture::start().await;
    let mut client = f.write_client().await;
    for (status, expected) in [
        ("400 Bad Request", "HTTP 400"),
        ("401 Unauthorized", "HTTP 401"),
        ("404 Not Found", "HTTP 404"),
        ("302 Found", "HTTP 302"),
        ("500 Internal Server Error", "HTTP 500"),
    ] {
        f.set_assignment_response(MockResponse::raw(
            status,
            "application/json",
            if status == "302 Found" {
                format!("Location: {}/capture\r\n", f.foreign)
            } else {
                String::new()
            },
            serde_json::to_vec(&json!({
                "errorMessages":["Rejected TEST-123 for fixture-reader; fixture-secret"],
                "errors":{"assignee":"fixture-reader on TEST-123: fixture-secret"},
                "unrelated":"unrelated-private-data",
                "stackTrace":"withheld"
            }))
            .unwrap(),
        ));
        let before = f.requests.lock().unwrap().len();
        let result = call_literal(&client, vec!["assign-self".into(), "TEST-123".into()]).await;
        let error = result["error"].as_str().unwrap();
        assert!(error.contains(expected), "{error}");
        assert!(error.contains("Rejected"), "{error}");
        if status == "500 Internal Server Error" {
            assert!(error.contains("outcome is uncertain"), "{error}");
            assert!(error.contains("may have succeeded"), "{error}");
        }
        for secret in [
            "TEST-123",
            "fixture-reader",
            "fixture-secret",
            "unrelated-private-data",
            "stackTrace",
            &f.foreign,
        ] {
            assert!(!error.contains(secret), "{secret}: {error}");
        }
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), before + 2, "no retries or redirect follow");
        assert!(requests[before].starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1"));
        assert!(
            requests[before + 1]
                .starts_with("JIRA: PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1")
        );
        assert!(!requests.iter().any(|request| request.starts_with("ROGUE:")));
    }

    f.set_assignment_response(MockResponse::json(
        "200 OK",
        json!({"name":"fixture-reader"}),
    ));
    let before = f.requests.lock().unwrap().len();
    let unexpected_success =
        call_literal(&client, vec!["assign-self".into(), "TEST-123".into()]).await;
    assert!(
        unexpected_success["error"]
            .as_str()
            .unwrap()
            .contains("only HTTP 204 confirms acceptance")
    );
    assert_eq!(f.requests.lock().unwrap().len(), before + 2);

    f.set_identity_response(MockResponse::json(
        "401 Unauthorized",
        json!({"errorMessages":["Cannot resolve TEST-123; fixture-secret"]}),
    ));
    let before = f.requests.lock().unwrap().len();
    let prewrite_failure =
        call_literal(&client, vec!["assign-self".into(), "TEST-123".into()]).await;
    let error = prewrite_failure["error"].as_str().unwrap();
    assert!(error.contains("assignment PUT was not attempted"));
    assert!(error.contains("HTTP 401"));
    assert!(!error.contains("TEST-123"));
    assert!(!error.contains("fixture-secret"));
    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), before + 1);
        assert!(requests[before].starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1"));
    }
    client.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// One deadline covers identity lookup and assignment without retries.
// Scenario: (JIRA-007-f) | specs/jira/spec.md#scenario-write-deadlines-distinguish-prewrite-and-uncertain-outcomes
// A current-user timeout confirms no PUT, while a stalled started PUT reports an uncertain possibly-succeeded outcome once.
// Proves: the combined operation distinguishes prewrite failure from a potentially applied write and never retries either stage.
// Flow: stall /myself and then the assignee PUT on the controlled TLS fixture, invoke each operation through a one-second write-enabled MCP process, inspect timeout results and every captured request, release fixture handlers, and close.
#[tokio::test]
async fn self_assignment_deadlines_are_stage_aware() {
    let f = Fixture::start().await;
    f.stall_identity.store(true, Ordering::Release);
    let mut prewrite =
        ().serve(TokioChildProcess::new(f.write_command_with_timeout(true, true, 1)).unwrap())
            .await
            .unwrap();
    let identity_wait = f.identity_requested.notified();
    tokio::pin!(identity_wait);
    identity_wait.as_mut().enable();
    let peer = prewrite.peer().clone();
    let prewrite_call = tokio::spawn(async move {
        let result = peer
            .call_tool(
                CallToolRequestParams::new("jira_command").with_arguments(
                    json!({"args":["assign-self","TEST-123"]})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .map_err(|error| error.to_string())?;
        structured_response::decode(&result).map_err(|error| error.to_string())
    });
    if tokio::time::timeout(Duration::from_secs(5), identity_wait.as_mut())
        .await
        .is_err()
    {
        let outcome = if prewrite_call.is_finished() {
            format!("{:?}", prewrite_call.await)
        } else {
            "still pending".to_owned()
        };
        panic!("timed out waiting for the identity request; assignment MCP/CLI outcome: {outcome}");
    }
    let prewrite_result = tokio::time::timeout(Duration::from_secs(10), prewrite_call)
        .await
        .unwrap()
        .unwrap()
        .unwrap_or_else(|error| panic!("assignment MCP/CLI call failed: {error}"));
    let prewrite_error = prewrite_result["error"].as_str().unwrap();
    assert!(
        prewrite_error.contains("assignment PUT was not attempted"),
        "{prewrite_error}"
    );
    assert!(!prewrite_error.contains("outcome is uncertain"));
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    assert!(f.requests.lock().unwrap()[0].starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1"));
    f.release_identity.notify_one();
    prewrite.close().await.unwrap();

    f.stall_identity.store(false, Ordering::Release);
    f.stall_assignment.store(true, Ordering::Release);
    *f.identity_delay.lock().unwrap() = Duration::from_millis(700);
    let mut postwrite =
        ().serve(TokioChildProcess::new(f.write_command_with_timeout(true, true, 1)).unwrap())
            .await
            .unwrap();
    let before = f.requests.lock().unwrap().len();
    let assignment_wait = f.assignment_requested.notified();
    tokio::pin!(assignment_wait);
    assignment_wait.as_mut().enable();
    let peer = postwrite.peer().clone();
    let started = tokio::time::Instant::now();
    let postwrite_call = tokio::spawn(async move {
        let result = peer
            .call_tool(
                CallToolRequestParams::new("jira_command").with_arguments(
                    json!({"args":["assign-self","TEST-123"]})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .unwrap();
        structured_response::decode(&result).unwrap()
    });
    tokio::time::timeout(Duration::from_secs(5), assignment_wait.as_mut())
        .await
        .unwrap();
    let postwrite_result = tokio::time::timeout(Duration::from_secs(10), postwrite_call)
        .await
        .unwrap()
        .unwrap();
    assert!(started.elapsed() < Duration::from_millis(1500));
    let postwrite_error = postwrite_result["error"].as_str().unwrap();
    assert!(
        postwrite_error.contains("outcome is uncertain"),
        "{postwrite_error}"
    );
    assert!(
        postwrite_error.contains("may have succeeded"),
        "{postwrite_error}"
    );
    assert!(
        postwrite_error.contains("Do not retry blindly"),
        "{postwrite_error}"
    );
    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            before + 2,
            "identity GET plus one PUT, no retry"
        );
        assert!(requests[before].starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1"));
        assert!(
            requests[before + 1]
                .starts_with("JIRA: PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1")
        );
    }
    f.release_assignment.notify_one();
    postwrite.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// Cancelling after Jira observes the assignment PUT closes the active request.
// Scenario: (JIRA-007-g) | specs/jira/spec.md#scenario-cancellation-and-transport-interruption-preserve-assignment-uncertainty
// An actual MCP cancellation closes the PUT stream and never submits a second assignment request.
// Proves: cancellation of an in-flight production assignment is bounded, closes the TLS stream, and does not replay the PUT.
// Flow: start the production write-enabled MCP process and stalled TLS fixture, cancel an MCP request only after the fixture has read the complete PUT, observe stream closure, count exact requests and close the client.
#[tokio::test]
async fn self_assignment_mcp_cancellation_closes_submitted_put() {
    use rmcp::model::{CallToolRequest, ClientRequest};

    let f = Fixture::start().await;
    f.stall_assignment.store(true, Ordering::Release);
    let mut client =
        ().serve(TokioChildProcess::new(f.write_command_with_timeout(true, true, 60)).unwrap())
            .await
            .unwrap();
    let params = CallToolRequestParams::new("jira_command").with_arguments(
        json!({"args":["assign-self","TEST-123"]})
            .as_object()
            .unwrap()
            .clone(),
    );
    let handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(params)),
            Default::default(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), f.assignment_requested.notified())
        .await
        .unwrap();

    let cancelled_at = tokio::time::Instant::now();
    tokio::time::timeout(
        Duration::from_secs(5),
        handle.cancel(Some("stop assignment request".into())),
    )
    .await
    .unwrap()
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), f.closed_assignment.notified())
        .await
        .unwrap();
    assert!(cancelled_at.elapsed() < Duration::from_secs(5));
    tokio::time::sleep(Duration::from_millis(100)).await;

    {
        let requests = f.requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "one identity GET and one submitted PUT");
        assert!(requests[0].starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1"));
        assert!(requests[1].starts_with("JIRA: PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1"));
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.starts_with("JIRA: PUT "))
                .count(),
            1,
            "the submitted PUT is never replayed"
        );
    }
    client.close().await.unwrap();
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// The production CLI preserves assignment stage information when cancellation is captured.
// Scenario: (JIRA-007-g) | specs/jira/spec.md#scenario-cancellation-and-transport-interruption-preserve-assignment-uncertainty
// Prewrite cancellation says no PUT; cancellation after a received PUT warns that it may have succeeded and must be inspected before retry.
// Proves: production CLI output distinguishes cancellation before and after the assignment write and exits within bounded cleanup.
// Flow: launch jira-cli with the shared cooperative cancel-file marker, set it while the TLS fixture stalls /myself and after it reads the PUT, capture output and request counts, and close fixture streams.
#[tokio::test]
async fn self_assignment_cli_cancellation_reports_stage() {
    let f = Fixture::start().await;

    f.stall_identity.store(true, Ordering::Release);
    let prewrite_marker = tempfile::NamedTempFile::new().unwrap();
    let mut command = f.native_cli(true, 60);
    command
        .args(["assign-self", "TEST-123"])
        .env("RUST_MCP_CANCEL_FILE", prewrite_marker.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = command.spawn().unwrap();
    let prewrite = tokio::spawn(child.wait_with_output());
    tokio::time::timeout(Duration::from_secs(5), f.identity_requested.notified())
        .await
        .unwrap();
    prewrite_marker.as_file().set_len(1).unwrap();
    tokio::time::timeout(Duration::from_secs(5), f.closed_identity.notified())
        .await
        .unwrap();
    let prewrite_output = tokio::time::timeout(Duration::from_secs(5), prewrite)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!prewrite_output.status.success());
    let prewrite_text = String::from_utf8_lossy(&prewrite_output.stdout);
    assert!(
        prewrite_text.contains("no assignment PUT was attempted"),
        "{prewrite_text}"
    );
    assert!(
        !prewrite_text.contains("outcome is uncertain"),
        "{prewrite_text}"
    );
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    assert!(f.requests.lock().unwrap()[0].starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1"));

    f.stall_identity.store(false, Ordering::Release);
    f.stall_assignment.store(true, Ordering::Release);
    let before = f.requests.lock().unwrap().len();
    let postwrite_marker = tempfile::NamedTempFile::new().unwrap();
    let mut command = f.native_cli(true, 60);
    command
        .args(["assign-self", "TEST-123"])
        .env("RUST_MCP_CANCEL_FILE", postwrite_marker.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = command.spawn().unwrap();
    let postwrite = tokio::spawn(child.wait_with_output());
    tokio::time::timeout(Duration::from_secs(5), f.assignment_requested.notified())
        .await
        .unwrap();
    postwrite_marker.as_file().set_len(1).unwrap();
    tokio::time::timeout(Duration::from_secs(5), f.closed_assignment.notified())
        .await
        .unwrap();
    let postwrite_output = tokio::time::timeout(Duration::from_secs(5), postwrite)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!postwrite_output.status.success());
    let postwrite_text = String::from_utf8_lossy(&postwrite_output.stdout);
    for warning in [
        "outcome is uncertain",
        "may have succeeded",
        "Do not retry blindly",
        "inspect the issue before retrying",
    ] {
        assert!(
            postwrite_text.contains(warning),
            "{warning}: {postwrite_text}"
        );
    }
    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), before + 2, "identity GET plus one PUT");
    assert!(requests[before].starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1"));
    assert!(
        requests[before + 1].starts_with("JIRA: PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1")
    );
}

// Requirement: (JIRA-007) | specs/jira/spec.md#requirement-jira-007-startup-gated-self-assignment
// A transport interruption after Jira receives a PUT is uncertain and is not replayed.
// Scenario: (JIRA-007-g) | specs/jira/spec.md#scenario-cancellation-and-transport-interruption-preserve-assignment-uncertainty
// Closing the HTTP/1 TLS fixture after the complete PUT produces an uncertain result and exactly one PUT.
// Proves: a real connection loss after request submission does not cause the fixed Jira client to replay the write.
// Flow: run the production jira-cli through CliWrapper, let the HTTP/1 fixture read the full assignment PUT and close without a response, capture the uncertain transport error, assert one PUT and stop the fixture.
#[tokio::test]
async fn self_assignment_transport_interruption_is_not_replayed() {
    let f = Fixture::start().await;
    f.stall_assignment.store(true, Ordering::Release);
    let wrapper = f.assignment_wrapper();
    let args = vec!["assign-self".into(), "TEST-123".into()];
    let task = tokio::spawn(async move { wrapper.run(&args, None).await });
    tokio::time::timeout(Duration::from_secs(5), f.assignment_requested.notified())
        .await
        .unwrap();
    f.release_assignment.notify_one();

    let output = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert!(output.contains("outcome is uncertain"), "{output}");
    assert!(output.contains("may have succeeded"), "{output}");
    assert!(output.contains("Do not retry blindly"), "{output}");
    assert!(
        output.contains("transport failed after starting"),
        "{output}"
    );
    let requests = f.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "one identity GET and one PUT");
    assert!(requests[0].starts_with("JIRA: GET /rest/api/2/myself HTTP/1.1"));
    assert!(requests[1].starts_with("JIRA: PUT /rest/api/2/issue/TEST-123/assignee HTTP/1.1"));
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.starts_with("JIRA: PUT "))
            .count(),
        1,
        "the interrupted PUT is never replayed"
    );
}

// Requirement: (JIRA-004) | specs/jira/spec.md#requirement-jira-004-startup-and-transport
// Invalid security configuration is rejected before serving.
// Scenario: (JIRA-004-a) | specs/jira/spec.md#scenario-invalid-startup-fails-closed
// Public binds, unsafe origins, invalid tokens/roots and --write without required site credentials fail before serving.
// Requirement: (TRANS-003) | specs/transport/spec.md#requirement-trans-003-per-server-http-loopback-policies
// Jira is loopback-only in every mode.
// Scenario: (TRANS-003-a) | specs/transport/spec.md#scenario-always-loopback-servers-refuse-non-loopback-binds
// Public IPv4 and IPv6 binds fail.
// Proves: Rejected startup configurations exit before serving without echoing the tested token values to stderr.
// Flow: launch the production server with public binds, unsafe sites, --write without a site, missing/invalid tokens and invalid roots; assert nonzero exits and that tested token values are absent from stderr.
#[tokio::test]
async fn startup_rejections() {
    let f = Fixture::start().await;
    for args in [
        vec!["--bind", "0.0.0.0:8080"],
        vec!["--bind", "[::]:8080"],
        vec!["--write"],
        vec!["--jira-site", "http://jira.example.org"],
        vec!["--jira-site", "https://user:pass@jira.example.org"],
        vec!["--jira-site", "https://jira.example.org/path"],
        vec!["--jira-site", "https://jira.example.org?x=y"],
        vec!["--jira-site", "https://jira.example.org#x"],
        vec!["--download-root", "."],
    ] {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"))
            .args(["--openapi-url", f.openapi.url()])
            .args(args)
            .env("JIRA_API_TOKEN", "fixture-secret")
            .output()
            .await
            .unwrap();
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("fixture-secret"));
    }
    for token in [None, Some(""), Some("bad\nsecret")] {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
        cmd.args([
            "--openapi-url",
            f.openapi.url(),
            "--jira-site",
            "https://jira.example.org",
        ]);
        if let Some(token) = token {
            cmd.env("JIRA_API_TOKEN", token);
        } else {
            cmd.env_remove("JIRA_API_TOKEN");
        }
        let out = cmd.output().await.unwrap();
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("bad\nsecret"));
    }
    let roots = TempDir::new().unwrap();
    let file = roots.path().join("not-directory");
    std::fs::write(&file, "keep").unwrap();
    for root in [file, roots.path().join("missing")] {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"))
            .args([
                "--openapi-url",
                f.openapi.url(),
                "--jira-site",
                "https://jira.example.org",
                "--download-root",
            ])
            .arg(root)
            .env("JIRA_API_TOKEN", "fixture-secret")
            .output()
            .await
            .unwrap();
        assert!(!out.status.success());
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains("download root"));
        assert!(!error.contains("fixture-secret"));
    }
}

// Requirement: (JIRA-004) | specs/jira/spec.md#requirement-jira-004-startup-and-transport
// Streamable HTTP exposes only the product tools.
// Scenario: (JIRA-004-b) | specs/jira/spec.md#scenario-http-clients-use-the-two-tool-surface
// Two clients receive complete results through independent HTTP sessions.
// Requirement: (CMD-011) | specs/cmd/spec.md#requirement-cmd-011-streamable-http-serving
// Shared HTTP serving creates client sessions.
// Scenario: (CMD-011-a) | specs/cmd/spec.md#scenario-client-connects-and-gets-a-private-session
// Both clients independently drive the real /mcp endpoint.
// Requirement: (TRANS-002) | specs/transport/spec.md#requirement-trans-002-streamable-http-sessions-at-mcp
// The production Jira server serves /mcp.
// Scenario: (TRANS-002-a) | specs/transport/spec.md#scenario-clients-connect-to-mcp-and-get-private-sessions
// Two clients drive distinct shared-transport sessions.
// Requirement: (CMD-017) | specs/cmd/spec.md#requirement-cmd-017-dual-mode-mcp-tool-exposure
// Every workspace MCP server supports startup direct and codemode tool exposure without duplicating execution or weakening authorization.
// Scenario: (CMD-017-c) | specs/cmd/spec.md#scenario-repository-owned-domain-servers-expose-typed-json-operations-and-enforce-identical-authorization-in-codemode
// Repository-owned domain servers expose typed operations and preserve authorization in codemode.
// Proves: HTTP returns complete results and removed tools cannot be invoked.
// Flow: connect two clients, request data and catalog, reject removed tools, assert one remote request, close and stop server.
#[tokio::test]
async fn http_complete_results() {
    use rmcp::transport::StreamableHttpClientTransport;
    let f = Fixture::start().await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut cmd = f.command(true);
    cmd.args(["--bind", &addr.to_string()]);
    let mut child = cmd
        .stdout(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if tokio::net::TcpStream::connect(addr).await.is_ok() {
                break;
            }
            assert!(child.try_wait().unwrap().is_none());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let url = format!("http://{addr}/mcp");
    let mut first = ().serve(StreamableHttpClientTransport::from_uri(url.clone())).await.unwrap();
    let mut second = ().serve(StreamableHttpClientTransport::from_uri(url.clone())).await.unwrap();
    let tools = first.peer().list_tools(Default::default()).await.unwrap();
    assert_eq!(tools.tools.len(), 2);
    let names: Vec<_> = tools.tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(names, ["jira_command", "jira_jql_watch"]);
    let a = call(
        &first,
        "jira_get",
        json!({"path":"/rest/api/2/mypermissions","query":{}}),
    )
    .await;
    let b = call(&second, "jira_catalog", json!({})).await;
    assert!(a["data"].is_object());
    assert!(b["categories"].is_array());
    for tool in ["read_output", "search_output"] {
        rejected_schema(&second, tool, json!({})).await;
    }
    assert_eq!(f.requests.lock().unwrap().len(), 1);
    first.close().await.unwrap();
    second.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();

    let mut child = f
        .command(true)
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
    for tool in [
        "jira_mypermissions",
        "jira_download_attachment",
        "jira_jql_watch",
    ] {
        assert!(names.iter().any(|name| name == tool), "{names:?}");
    }
    for tool in [
        "jira_command",
        "jira_catalog",
        "jira_get",
        "jira_assign_self",
    ] {
        assert!(!names.iter().any(|name| name == tool));
        let rejected = client
            .peer()
            .call_tool(CallToolRequestParams::new(tool).with_arguments(serde_json::Map::new()))
            .await;
        let error = rejected.expect_err("removed tools must be unknown");
        assert!(error.to_string().contains("Unknown tool"), "{error}");
    }
    assert!(semantic_call(&client, "jira_mypermissions", json!({})).await["data"].is_object());
    client.close().await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

// Requirement: (JIRA-006) | specs/jira/spec.md#requirement-jira-006-cli-frontends
// Writer subprocesses retain cancellation cleanup and replacement protection.
// Scenario: (JIRA-006-b) | specs/jira/spec.md#scenario-cancel-writer-cli-safely
// Cancelling active downloads removes owned partials, preserves replacements and permits later downloads.
// Requirement: (CMD-015) | specs/cmd/spec.md#requirement-cmd-015-cli-first-mcp-adapters
// MCP cancellation cooperatively stops a writer before forced termination.
// Scenario: (CMD-015-e) | specs/cmd/spec.md#scenario-cooperative-writer-cancellation
// Actual cancellation notifications stop active native writes and retain subsequent usability.
// Proves: cancellation of a real CLI-backed download closes the response promptly, cleans the owned partial destination, does not delete a replacement, and leaves later commands usable.
// Flow: start synthetic HTTPS/MCP, begin stalled downloads, observe partial files, optionally replace one basename, cancel request handles, observe closed TLS streams and safe filesystem state, complete another download, close and clean fixtures.
#[tokio::test]
async fn cancel_active_cli_download_safely() {
    use rmcp::model::{CallToolRequest, ClientRequest};
    let f = Fixture::start().await;
    let mut client =
        ().serve(TokioChildProcess::new(f.command_with_timeout(true, true, 60)).unwrap())
            .await
            .unwrap();
    let root = f.root.path().join("downloads");
    for replacement in [false, true] {
        let filename = if replacement {
            "cancel-replaced.bin"
        } else {
            "cancel-owned.bin"
        };
        let path = root.join(filename);
        let params = CallToolRequestParams::new("jira_command").with_arguments(
            json!({"args":["get","--attachment-id","12","--save-as",filename]})
                .as_object()
                .unwrap()
                .clone(),
        );
        let handle = client
            .peer()
            .send_cancellable_request(
                ClientRequest::CallToolRequest(CallToolRequest::new(params)),
                Default::default(),
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() >= 7) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        if replacement {
            std::fs::rename(&path, root.join("moved-partial.bin")).unwrap();
            std::fs::write(&path, "keep replacement").unwrap();
        }
        handle
            .cancel(Some("stop approved download".into()))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), f.closed_download.notified())
            .await
            .unwrap();
        if replacement {
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep replacement");
        } else {
            tokio::time::timeout(Duration::from_secs(5), async {
                while path.exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        }
    }
    let result = call(
        &client,
        "jira_get",
        json!({"attachment_id":"1","save_as":"after-cancel.bin"}),
    )
    .await;
    assert_eq!(result["bytes"], 4);
    assert_eq!(
        std::fs::read(root.join("after-cancel.bin")).unwrap(),
        [0, 1, 2, 255]
    );
    client.close().await.unwrap();
}

// Requirement: (CMD-015) | specs/cmd/spec.md#requirement-cmd-015-cli-first-mcp-adapters
// All parent execution cancellation triggers retain native writer cleanup.
// Scenario: (CMD-015-f) | specs/cmd/spec.md#scenario-dropped-callers-and-parent-deadlines
// Dropping the actual wrapper future and its independent deadline stop an active production CLI safely.
// Proves: caller-future drop and parent-only process deadlines cooperatively clean owned download files before forced termination and leave the same wrapper usable.
// Flow: configure the product wrapper around the production Jira CLI and synthetic HTTPS, observe stalled partial files, abort one caller and independently expire another parent deadline while HTTP remains live, assert closed streams/cleanup/status, download again and clean fixtures.
#[tokio::test]
async fn dropped_caller_and_parent_deadline_cleanup() {
    let f = Fixture::start().await;
    let root = f.root.path().join("downloads");
    let openapi = serde_json::to_vec(&openapi_fixture::synthetic_document()).unwrap();
    for deadline in [false, true] {
        let args = vec![
            "--openapi-snapshot".into(),
            "snapshot-placeholder".into(),
            "--jira-site".into(),
            f.site.clone(),
            "--jira-ca-cert".into(),
            f.root.path().join("ca.pem").to_str().unwrap().into(),
            "--download-root".into(),
            root.to_str().unwrap().into(),
            "--timeout-seconds".into(),
            "60".into(),
        ];
        let wrapper = Arc::new(
            cmd_mcp::CliWrapper::from_executable(
                std::path::Path::new(env!("CARGO_BIN_EXE_jira-cli")),
                args,
                vec![
                    "--openapi-snapshot",
                    "--jira-site",
                    "--jira-ca-cert",
                    "--download-root",
                    "--timeout-seconds",
                ],
                Duration::from_secs(if deadline { 1 } else { 60 }),
                "jira-lifecycle-e2e",
            )
            .unwrap()
            .with_environment("JIRA_API_TOKEN", "fixture-secret")
            .with_startup_file("--openapi-snapshot", &openapi)
            .unwrap(),
        );
        wrapper.check_configuration().await.unwrap();
        let filename = if deadline {
            "parent-deadline.bin"
        } else {
            "dropped-caller.bin"
        };
        let path = root.join(filename);
        let running = wrapper.clone();
        let args = vec![
            "get".into(),
            "--attachment-id".into(),
            "12".into(),
            "--save-as".into(),
            filename.into(),
        ];
        let task = tokio::spawn(async move { running.run(&args, None).await });
        tokio::time::timeout(Duration::from_secs(10), async {
            while !std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() >= 7) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        if deadline {
            let result = tokio::time::timeout(Duration::from_secs(7), task)
                .await
                .unwrap()
                .unwrap();
            assert!(
                result.contains("status: timed_out") && result.contains("exit_code: 1"),
                "{result}"
            );
            assert!(!result.contains("forced termination"), "{result}");
        } else {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        }
        tokio::time::timeout(Duration::from_secs(5), f.closed_download.notified())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while path.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let recovered = if deadline {
            "recovered-deadline.bin"
        } else {
            "recovered-drop.bin"
        };
        let result = wrapper
            .run(
                &[
                    "get".into(),
                    "--attachment-id".into(),
                    "1".into(),
                    "--save-as".into(),
                    recovered.into(),
                ],
                None,
            )
            .await;
        assert!(result.starts_with("exit_code: 0"), "{result}");
        assert_eq!(std::fs::read(root.join(recovered)).unwrap(), [0, 1, 2, 255]);
    }
}
