use rmcp::{
    model::CallToolRequestParams,
    service::{RoleClient, RunningService, ServiceExt},
    transport::TokioChildProcess,
};
use serde_json::Value;
use std::{error::Error, fs, path::Path, time::Duration};

pub(crate) use test_support::process as companion_path;
pub(crate) use test_support::process::snapshot_tree as snapshot;

pub(crate) mod structured_response {
    pub(crate) use test_support::responses::{cli_arguments as arguments, decode_cli as decode};
}

pub(crate) type TestResult = Result<(), Box<dyn Error>>;
pub(crate) type Client = RunningService<RoleClient, ()>;

pub(crate) const MARKER: &str = "This repository uses the `spec-mcp` specification workflow. For repository-changing work, use `spec-mcp` to discover and follow the applicable specification workflow.";

pub(crate) fn write_fixture(
    root: &Path,
    spec: &str,
    evidence: Option<&str>,
) -> std::io::Result<()> {
    fs::create_dir_all(root.join("specs/demo"))?;
    fs::write(root.join("AGENTS.md"), format!("{MARKER}\n"))?;
    fs::write(root.join("specs/demo/spec.md"), spec)?;
    if let Some(evidence) = evidence {
        fs::create_dir_all(root.join("demo/tests"))?;
        fs::write(root.join("demo/tests/evidence.rs"), evidence)?;
    }
    fs::write(
        root.join("specs/README.md"),
        "# stale overview\n\n## Custom notes\n\nPreserve this.\n",
    )
}

pub(crate) fn issues_only(value: &Value) {
    assert!(
        value["issues"]
            .as_array()
            .is_some_and(|issues| !issues.is_empty()),
        "{value}"
    );
    assert_eq!(value.as_object().unwrap().len(), 1, "{value}");
}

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

pub(crate) async fn start_http(
    root: &Path,
    extra_args: &[&str],
) -> (String, Client, tokio::process::Child) {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_spec-mcp"));
    command
        .current_dir(root)
        .env(
            "PATH",
            companion_path::path_with_companion(
                env!("CARGO_BIN_EXE_spec-cli"),
                std::env::var_os("PATH"),
            ),
        )
        .args(extra_args);
    test_support::mcp::spawn_http(command, Duration::from_secs(15)).await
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
