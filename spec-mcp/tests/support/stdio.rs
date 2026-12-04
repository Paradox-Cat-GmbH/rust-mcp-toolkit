use crate::structured_response;
use rmcp::{
    model::CallToolRequestParams,
    service::{RoleClient, RunningService, ServiceExt},
    transport::TokioChildProcess,
};
use serde_json::Value;
use std::{error::Error, path::Path};

#[path = "../../../cmd-mcp/tests/support/companion_path.rs"]
pub(crate) mod companion_path;

pub(crate) type TestResult = Result<(), Box<dyn Error>>;
pub(crate) type Client = RunningService<RoleClient, ()>;

pub(crate) async fn spawn(root: &Path, allowed: &[&str]) -> Result<Client, Box<dyn Error>> {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_spec-mcp"));
    command.current_dir(root).env(
        "PATH",
        companion_path::path_with_companion(
            env!("CARGO_BIN_EXE_spec-cli"),
            std::env::var_os("PATH"),
        ),
    );
    for repo in allowed {
        command.arg("--allow-repo").arg(repo);
    }
    Ok(().serve(TokioChildProcess::new(command)?).await?)
}

pub(crate) async fn call(
    client: &Client,
    name: &str,
    args: Value,
) -> Result<Value, Box<dyn Error>> {
    let arguments = structured_response::arguments(name, args)
        .as_object()
        .unwrap()
        .clone();
    let result = client
        .peer()
        .call_tool(CallToolRequestParams::new("spec_command").with_arguments(arguments))
        .await?;
    structured_response::decode(&result)
}
