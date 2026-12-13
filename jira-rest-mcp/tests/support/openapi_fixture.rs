#![allow(
    dead_code,
    reason = "shared loopback source fixture supports distinct Jira CLI and MCP E2E cases"
)]

use serde_json::{Map, Value, json};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};

#[derive(Clone, Debug)]
pub(crate) struct OpenApiRequest {
    pub(crate) target: String,
    pub(crate) authorization: Option<String>,
}

#[derive(Clone)]
struct Response {
    status: String,
    body: Vec<u8>,
    content_length: Option<usize>,
    location: Option<String>,
    delay: Duration,
}

struct State {
    response: Response,
    requests: Vec<OpenApiRequest>,
}

pub(crate) struct OpenApiFixture {
    base_url: String,
    redirect_url: String,
    state: Arc<Mutex<State>>,
    redirect_requests: Arc<AtomicUsize>,
    server: JoinHandle<()>,
    redirect_server: JoinHandle<()>,
}

impl OpenApiFixture {
    pub(crate) async fn start() -> Self {
        Self::start_on(IpAddr::V4(Ipv4Addr::LOCALHOST))
            .await
            .unwrap()
    }

    pub(crate) async fn start_on(address: IpAddr) -> std::io::Result<Self> {
        let listen_address = SocketAddr::new(address, 0);
        let listener = TcpListener::bind(listen_address).await?;
        let base_url = format!("http://{}/openapi.json", listener.local_addr()?);
        let redirect_listener = TcpListener::bind(SocketAddr::new(address, 0)).await?;
        let redirect_address = redirect_listener.local_addr()?;
        let redirect_url = format!("http://{redirect_address}/redirect-target");
        let state = Arc::new(Mutex::new(State {
            response: Response::document(synthetic_document()),
            requests: Vec::new(),
        }));
        let server_state = Arc::clone(&state);
        let server = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((socket, _)) = accepted else { continue };
                        let state = Arc::clone(&server_state);
                        connections.spawn(async move { serve(socket, state).await; });
                    }
                    Some(_) = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        });
        let redirect_requests = Arc::new(AtomicUsize::new(0));
        let target_hits = Arc::clone(&redirect_requests);
        let redirect_server = tokio::spawn(async move {
            loop {
                if redirect_listener.accept().await.is_err() {
                    break;
                }
                target_hits.fetch_add(1, Ordering::AcqRel);
            }
        });
        Ok(Self {
            base_url,
            redirect_url,
            state,
            redirect_requests,
            server,
            redirect_server,
        })
    }

    pub(crate) fn url(&self) -> &str {
        &self.base_url
    }

    pub(crate) fn url_with_query(&self, query: &str) -> String {
        format!("{}?{query}", self.base_url)
    }

    pub(crate) fn redirect_url(&self) -> &str {
        &self.redirect_url
    }

    pub(crate) fn replace_document(&self, document: Value) {
        self.set_response_value(Response::document(document));
    }

    pub(crate) fn set_response(
        &self,
        status: &str,
        body: impl Into<Vec<u8>>,
        content_length: Option<usize>,
        location: Option<&str>,
        delay: Duration,
    ) {
        self.set_response_value(Response {
            status: status.to_owned(),
            body: body.into(),
            content_length,
            location: location.map(str::to_owned),
            delay,
        });
    }

    pub(crate) fn requests(&self) -> Vec<OpenApiRequest> {
        self.state.lock().unwrap().requests.clone()
    }

    pub(crate) fn redirect_request_count(&self) -> usize {
        self.redirect_requests.load(Ordering::Acquire)
    }

    fn set_response_value(&self, response: Response) {
        self.state.lock().unwrap().response = response;
    }
}

impl Drop for OpenApiFixture {
    fn drop(&mut self) {
        self.server.abort();
        self.redirect_server.abort();
    }
}

impl Response {
    fn document(document: Value) -> Self {
        Self {
            status: "200 OK".into(),
            body: serde_json::to_vec(&document).unwrap(),
            content_length: None,
            location: None,
            delay: Duration::ZERO,
        }
    }
}

pub(crate) fn synthetic_document() -> Value {
    let policy: Value = serde_json::from_str(include_str!("legacy_routes.json")).unwrap();
    let routes = policy["routes"].as_object().unwrap();
    let mut paths = Map::new();
    let mut components = Map::new();
    let mut reference_parameter = false;
    for (path, queries) in routes {
        let Some(queries) = queries.as_array() else {
            let raw_path = path.strip_prefix("/rest").unwrap();
            paths.insert(raw_path.to_owned(), json!({"post": {}}));
            continue;
        };
        let raw_path = path.strip_prefix("/rest").unwrap();
        let mut path_parameters = Vec::new();
        let mut remaining = path.as_str();
        while let Some(open) = remaining.find('{') {
            let rest = &remaining[open + 1..];
            let Some(close) = rest.find('}') else {
                break;
            };
            let name = &rest[..close];
            path_parameters.push(json!({
                "name": name,
                "in": "path",
                "required": true,
                "description": format!("Synthetic path parameter {name}"),
                "schema": {"type":"string"}
            }));
            remaining = &rest[close + 1..];
        }
        let mut operation_parameters = Vec::new();
        for name in queries.iter().filter_map(Value::as_str) {
            let parameter = if path == "/rest/api/2/search" && name == "maxResults" {
                reference_parameter = true;
                json!({"$ref":"#/components/parameters/syntheticMaxResults"})
            } else {
                json!({
                    "name": name,
                    "in": "query",
                    "description": format!("Synthetic query parameter {name}"),
                    "schema": {"type":"string"}
                })
            };
            operation_parameters.push(parameter);
        }
        if path == "/rest/api/2/issue/{issueIdOrKey}" {
            path_parameters.push(json!({
                "name":"fields",
                "in":"query",
                "description":"Synthetic inherited parameter; operation definition overrides it.",
                "schema":{"type":"string"}
            }));
            operation_parameters.push(json!({
                "name":"fields",
                "in":"query",
                "description":"Synthetic operation-level override.",
                "schema":{"type":"string","enum":["summary","status"]}
            }));
        }
        let mut item = json!({
            "get": {
                "tags":["synthetic"],
                "summary":format!("Synthetic GET for {path}"),
                "description":format!("Synthetic source description for {path}"),
                "parameters":operation_parameters
            }
        });
        if !path_parameters.is_empty() {
            item["parameters"] = json!(path_parameters);
        }
        paths.insert(raw_path.to_owned(), item);
    }
    if reference_parameter {
        components.insert(
            "parameters".into(),
            json!({
                "syntheticMaxResults": {
                    "name":"maxResults",
                    "in":"query",
                    "description":"Synthetic referenced page-size parameter.",
                    "schema":{"type":"integer","minimum":1}
                }
            }),
        );
    }
    json!({
        "openapi":"3.0.1",
        "info":{"title":"Synthetic Jira REST fixture","version":"fixture-1.0"},
        "components":components,
        "paths":paths
    })
}

async fn serve(mut socket: TcpStream, state: Arc<Mutex<State>>) {
    let mut input = Vec::new();
    let mut chunk = [0; 4096];
    let header_end = loop {
        if let Some(position) = input.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        let Ok(count) = socket.read(&mut chunk).await else {
            return;
        };
        if count == 0 || input.len() > 64 * 1024 {
            return;
        }
        input.extend_from_slice(&chunk[..count]);
    };
    let headers = String::from_utf8_lossy(&input[..header_end]);
    let Some(request_line) = headers.lines().next() else {
        return;
    };
    let mut request_parts = request_line.split_whitespace();
    let _method = request_parts.next();
    let target = request_parts.next().unwrap_or_default().to_owned();
    let authorization = headers.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("authorization")
            .then(|| value.trim().to_owned())
    });
    let response = {
        let mut state = state.lock().unwrap();
        state.requests.push(OpenApiRequest {
            target,
            authorization,
        });
        state.response.clone()
    };
    if !response.delay.is_zero() {
        tokio::time::sleep(response.delay).await;
    }
    let length = response
        .content_length
        .map(|length| format!("Content-Length: {length}\r\n"))
        .unwrap_or_default();
    let location = response
        .location
        .map(|location| format!("Location: {location}\r\n"))
        .unwrap_or_default();
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: application/json\r\n{length}{location}Connection: close\r\n\r\n",
        response.status
    );
    if socket.write_all(header.as_bytes()).await.is_ok() {
        let _ = socket.write_all(&response.body).await;
    }
    let _ = socket.shutdown().await;
}
