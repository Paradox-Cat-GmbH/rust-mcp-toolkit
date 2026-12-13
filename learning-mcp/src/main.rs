#![forbid(unsafe_code)]

use clap::Parser;
use learning_mcp::{LearningCodemodeServer, LearningServer, Repository};
use rmcp::ServiceExt;
use std::net::SocketAddr;

#[derive(Debug, Parser)]
#[command(
    name = "learning-mcp",
    about = "MCP wrapper for learning-cli; begin with learning_command args=['--help'], then ['guide'] for focused guides"
)]
struct Cli {
    /// Tool interface: direct exposes learning_command; codemode exposes typed semantic tools.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
    /// Serve Streamable HTTP at /mcp instead of stdio. Numeric loopback host:port only.
    #[arg(long, value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    bind: Option<String>,
    /// Maximum wall-clock time for each CLI invocation.
    #[arg(long, default_value_t = cmd_mcp::COMMAND_TIMEOUT.as_secs(), value_parser = cmd_mcp::parse_timeout_seconds)]
    timeout_seconds: u64,
}

#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if let Some(bind) = &cli.bind {
        let address: SocketAddr = bind.parse().map_err(|error| {
            anyhow::anyhow!("HTTP bind address must be a numeric loopback address: {error}")
        })?;
        anyhow::ensure!(
            address.ip().is_loopback(),
            "refusing to expose learning-mcp over non-loopback HTTP bind address {bind}"
        );
    }
    let repository = Repository::open(&std::env::current_dir()?).map_err(std::io::Error::other)?;
    let (file, path) = repository.inheritance()?;
    let wrapper = cmd_mcp::CliWrapper::new(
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
    let wrapper = if cli.tool_mode == cmd_mcp::ToolMode::Codemode {
        wrapper.with_json_output()
    } else {
        wrapper
    };
    wrapper.check_configuration().await?;
    match (cli.tool_mode, cli.bind) {
        (cmd_mcp::ToolMode::Direct, Some(bind)) => {
            cmd_mcp::serve_http(&bind, "learning-mcp", move || {
                Ok(LearningServer::new(wrapper.clone()))
            })
            .await?
        }
        (cmd_mcp::ToolMode::Codemode, Some(bind)) => {
            cmd_mcp::serve_http(&bind, "learning-mcp", move || {
                Ok(LearningCodemodeServer::new(wrapper.clone()))
            })
            .await?
        }
        (cmd_mcp::ToolMode::Direct, None) => {
            LearningServer::new(wrapper)
                .serve(rmcp::transport::stdio())
                .await?
                .waiting()
                .await?;
        }
        (cmd_mcp::ToolMode::Codemode, None) => {
            LearningCodemodeServer::new(wrapper)
                .serve(rmcp::transport::stdio())
                .await?
                .waiting()
                .await?;
        }
    }
    Ok(())
}
