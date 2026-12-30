#![forbid(unsafe_code)]

use clap::Parser;
use cmd_mcp::{
    DirectCliServer, LoopbackPolicy, ServerTransportArgs, ToolMode, serve_mcp, validate_bind,
};
use learning_mcp::{LearningCodemodeServer, Repository};

#[derive(Debug, Parser)]
#[command(
    name = "learning-mcp",
    about = "MCP wrapper for learning-cli; begin with learning_command args=['--help'], then ['guide'] for focused guides"
)]
struct Cli {
    #[command(flatten)]
    transport: ServerTransportArgs,
    /// Maximum wall-clock time for each CLI invocation.
    #[arg(long, default_value_t = cmd_mcp::COMMAND_TIMEOUT.as_secs(), value_parser = cmd_mcp::parse_timeout_seconds)]
    timeout_seconds: u64,
}

#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    validate_bind(
        cli.transport.bind.as_deref(),
        LoopbackPolicy::Always,
        "learning-mcp",
    )?;
    let repository = Repository::open(&std::env::current_dir()?).map_err(std::io::Error::other)?;
    let (file, path) = repository.inheritance()?;
    let mut wrapper = cmd_mcp::CliWrapper::new(
        "learning-cli",
        vec![],
        vec![
            "--bind",
            "--timeout-seconds",
            "--root",
            "--cwd",
            "--tool-mode",
        ],
        std::time::Duration::from_secs(cli.timeout_seconds),
        "learning-mcp",
    )?
    .with_directory(file, &path)?;
    if cli.transport.tool_mode == ToolMode::Codemode {
        wrapper = wrapper.with_json_output();
    }
    wrapper.check_configuration().await?;
    match cli.transport.tool_mode {
        ToolMode::Direct => {
            let server = DirectCliServer::new(
                "learning-mcp",
                env!("CARGO_PKG_VERSION"),
                "learning_command",
                "Run the Learning CLI with literal args. Start with args=['--help']; use <command> --help and guide for focused guides. Compare the reported repository with the workspace automatically; matching paths need no confirmation. Save approval remains required.",
                wrapper,
            )
            .with_instructions("Begin with learning_command args=['--help'], then ['guide'] and the relevant focused guide. Compare the reported repository with the canonical workspace automatically; matching paths need no learner/operator confirmation. Real mismatches block local record access/saving. The startup repository is pinned; learning/save approval and Git policy remain client responsibilities.");
            serve_mcp(cli.transport.bind, "learning-mcp", server).await
        }
        ToolMode::Codemode => {
            serve_mcp(
                cli.transport.bind,
                "learning-mcp",
                LearningCodemodeServer::new(wrapper),
            )
            .await
        }
    }
}
