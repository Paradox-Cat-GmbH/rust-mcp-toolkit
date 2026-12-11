use rmcp::{
    model::{ClientRequest, CustomRequest},
    service::{RoleClient, RunningService, ServiceError, ServiceExt},
    transport::TokioChildProcess,
};
use serde_json::{Value, from_str, from_value, json, to_value};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    process::Command,
    runtime::{Builder, Runtime},
    time::timeout,
};
#[path = "../../../cmd-mcp/tests/support/cli_response.rs"]
mod cli_response;
#[path = "../../../cmd-mcp/tests/support/companion_path.rs"]
mod companion_path;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct Client {
    // Keep the runtime alive while the child transport is closed and dropped.
    service: RunningService<RoleClient, ()>,
    runtime: Runtime,
}
impl Client {
    pub(crate) fn new(root: &Path) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_learning-mcp"));
        command
            .current_dir(root)
            .env(
                "PATH",
                companion_path::path_with_companion(
                    env!("CARGO_BIN_EXE_learning-cli"),
                    std::env::var_os("PATH"),
                ),
            )
            .kill_on_drop(true);
        Self::new_with_command(command)
    }
    pub(crate) fn new_with_command(command: Command) -> Self {
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let service = runtime.block_on(async {
            timeout(REQUEST_TIMEOUT, async {
                ().serve(TokioChildProcess::new(command).unwrap())
                    .await
                    .unwrap()
            })
            .await
            .expect("MCP server initialization timeout")
        });
        let info = service.peer_info().unwrap();
        let instructions = info.instructions.as_ref().unwrap();
        assert!(instructions.contains("learning_command"));
        assert!(instructions.contains("['--help']") && instructions.contains("['guide']"));
        Self { service, runtime }
    }
    pub(crate) fn request(&mut self, method: &str, params: Value) -> Value {
        match self.send_request(method, params) {
            Ok(result) => json!({"result":to_value(result).unwrap()}),
            Err(ServiceError::McpError(error)) => json!({"error":to_value(error).unwrap()}),
            Err(error) => panic!("MCP transport failed: {error}"),
        }
    }
    pub(crate) fn send_request(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<rmcp::model::ServerResult, ServiceError> {
        let request =
            ClientRequest::CustomRequest(CustomRequest::new(method.to_owned(), Some(params)));
        self.runtime.block_on(async {
            timeout(REQUEST_TIMEOUT, self.service.peer().send_request(request))
                .await
                .expect("MCP response timeout")
        })
    }
    pub(crate) fn call(&mut self, name: &str, arguments: Value) -> Value {
        let response = self.request(
            "tools/call",
            json!({"name":"learning_command","arguments":cli_response::arguments(name, arguments)}),
        );
        assert!(response.get("error").is_none(), "{response}");
        let result = response["result"].clone();
        assert_ne!(result["isError"], true, "{response}");
        assert_eq!(result.get("structuredContent"), None);
        assert_eq!(result["content"].as_array().unwrap().len(), 1);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.len() <= cmd_mcp::OUTPUT_LIMIT);
        assert!(from_str::<Value>(text).is_err());
        cli_response::decode(&from_value(result).unwrap()).unwrap()
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let shutdown = self
            .runtime
            .block_on(async { timeout(REQUEST_TIMEOUT, self.service.close()).await });
        if !std::thread::panicking() {
            shutdown
                .expect("MCP server shutdown timeout")
                .expect("MCP server shutdown failed");
        }
    }
}
pub(crate) fn checkout() -> TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join(".git")).unwrap();
    fs::write(root.path().join(".git/config"), "protected Git metadata\n").unwrap();
    root
}
pub(crate) fn write(root: &Path, path: &str, value: &Value) {
    let links = if value["kind"] == "subject" {
        "[← All subjects](../README.md) · [Progress](progress.md)".to_string()
    } else {
        let up = "../".repeat(path.split('/').count() - 3);
        format!(
            "[← Subject curriculum]({up}overview.md) · [Progress]({up}progress.md) · [All subjects]({up}../README.md)"
        )
    };
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("---\n{}---\n\n<!-- LEARNING-MCP:NAVIGATION:START -->\n{links}\n<!-- LEARNING-MCP:NAVIGATION:END -->\n\nAuthored body: preserve exactly.\n", serde_yaml_ng::to_string(value).unwrap())).unwrap();
}
pub(crate) fn subject() -> Value {
    json!({"schema_version":1,"kind":"subject","id":"cs","title":"Computer science","active_plan":"cs-v1","plans":[{"id":"cs-v1","status":"accepted","accepted_on":"2026-01-01","goal":"Backend foundations","scope":"Foundational topics","topics":[
        {"id":"cs.complexity","title":"Complexity","category":["Algorithms","Foundations"],"objective":"Compare growth rates","prerequisites":[],"importance":"core"},
        {"id":"cs.search","title":"Binary search","category":["Algorithms","Searching"],"objective":"Trace binary search and justify its precondition","prerequisites":["cs.complexity"],"importance":"core"}]}]})
}
pub(crate) fn assessment() -> Value {
    json!({"schema_version":1,"kind":"assessment","id":"cs-assessment-one","subject":"cs","date":"2026-01-02","process":"assess","status":"finished","plan_revision":"cs-v1","approved_scope":"Independent assessment with scoped save policy","attempts":[{
        "id":"cs-attempt-one","topic":"cs.search","dimension":"independent","task":"Explain why ordering matters","response":"It permits eliminating the half that cannot contain the target","response_kind":"verbatim","assistance":"none","criteria":"Explain the elimination argument","outcome":"pass","grading":"clear","rationale":"Correctly identifies the precondition and reason","confidence":80} ]})
}
pub(crate) fn topic() -> Value {
    json!({"schema_version":1,"kind":"topic","id":"cs.search","subject":"cs","completion":"completed","independent":{"status":"demonstrated","criterion":"Explain the elimination argument without assistance","evidence":["cs-attempt-one"]},"retention":{"status":"unassessed","evidence":[]},"transfer":{"status":"unassessed","evidence":[]},"next_review":"2026-01-05","review_policy":"Adjustable review gap aimed at monthly retention"})
}
pub(crate) fn seed(root: &Path) {
    write(root, "subjects/cs/overview.md", &subject());
    write(root, "subjects/cs/topics/search.md", &topic());
    write(root, "subjects/cs/assessments/one.md", &assessment());
}
pub(crate) fn source_paths(root: &Path) -> Vec<PathBuf> {
    [
        "subjects/cs/overview.md",
        "subjects/cs/topics/search.md",
        "subjects/cs/assessments/one.md",
    ]
    .map(|p| root.join(p))
    .into()
}
