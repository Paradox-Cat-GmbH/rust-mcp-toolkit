use crate::openapi_fixture::OpenApiFixture;
use reqwest::Url;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
};
use tempfile::TempDir;
use test_support::{
    process::path_with_companion,
    tls_mock::{MockAction, MockHttpResponse, MockRequest, TlsMockServer, generate_tls_bundle},
};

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
    openapi: OpenApiFixture,
    ca_path: PathBuf,
    state: Arc<Mutex<FixtureState>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    _server: TlsMockServer,
}

impl JqlFixture {
    pub(crate) async fn start() -> Self {
        let openapi = OpenApiFixture::start().await;
        let root = TempDir::new_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        std::fs::create_dir(root.path().join("downloads")).unwrap();
        let ca_path = root.path().join("ca.pem");
        let tls = generate_tls_bundle(ca_path.clone(), false);
        let state = Arc::new(Mutex::new(FixtureState::default()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (st, reqs) = (Arc::clone(&state), Arc::clone(&requests));
        let server =
            TlsMockServer::start_sync(tls.acceptor, move |req| serve_request(req, &st, &reqs))
                .await;
        let site = server.site.clone();
        Self {
            root,
            site,
            openapi,
            ca_path,
            state,
            requests,
            _server: server,
        }
    }

    pub(crate) fn command(
        &self,
        poll_seconds: u64,
        timeout_seconds: u64,
    ) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_jira-rest-mcp"));
        cmd.args([
            "--openapi-url",
            self.openapi.url(),
            "--jira-site",
            &self.site,
            "--timeout-seconds",
        ])
        .arg(timeout_seconds.to_string())
        .args([
            "--jql-poll-seconds",
            &poll_seconds.to_string(),
            "--jira-ca-cert",
        ])
        .arg(&self.ca_path)
        .arg("--download-root")
        .arg(self.root.path().join("downloads"))
        .env("JIRA_API_TOKEN", API_TOKEN)
        .env(
            "PATH",
            path_with_companion(env!("CARGO_BIN_EXE_jira-cli"), std::env::var_os("PATH")),
        )
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
        cmd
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
            .filter(|r| r.query.get("jql").is_some_and(|v| v == jql))
            .count()
    }
}

fn serve_request(
    req: MockRequest,
    state: &Mutex<FixtureState>,
    requests: &Mutex<Vec<RecordedRequest>>,
) -> MockAction {
    let authorization = req.raw.lines().skip(1).find_map(|l| {
        let (n, v) = l.split_once(':')?;
        n.eq_ignore_ascii_case("authorization")
            .then(|| v.trim().to_owned())
    });
    let query: HashMap<String, String> =
        Url::parse(&format!("https://fixture.invalid{}", req.target))
            .ok()
            .map(|u| u.query_pairs().into_owned().collect())
            .unwrap_or_default();
    requests.lock().unwrap().push(RecordedRequest {
        method: req.method.clone(),
        target: req.target.clone(),
        authorization,
        query: query.clone(),
    });
    if req.method != "GET" || req.target.split('?').next() != Some("/rest/api/2/search") {
        return MockAction::Respond(MockHttpResponse::bytes(
            "404 Not Found",
            "application/json",
            Vec::new(),
        ));
    }
    let jql = query.get("jql").cloned().unwrap_or_default();
    let start_at = query
        .get("startAt")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if let Some((status, body)) = state
        .lock()
        .unwrap()
        .faults
        .remove(&(jql.clone(), start_at))
    {
        return MockAction::Respond(MockHttpResponse::bytes(status, "application/json", body));
    }
    let page_size = query
        .get("maxResults")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let matches = state
        .lock()
        .unwrap()
        .matches
        .get(&jql)
        .cloned()
        .unwrap_or_default();
    let issues: Vec<_> = matches
        .iter()
        .skip(start_at)
        .take(page_size)
        .map(|i| json!({"id":i.id,"key":i.key,"fields":{"summary":i.summary}}))
        .collect();
    MockAction::Respond(MockHttpResponse::json(
        "200 OK",
        &json!({"startAt":start_at,"maxResults":page_size,"total":matches.len(),"issues":issues}),
    ))
}
