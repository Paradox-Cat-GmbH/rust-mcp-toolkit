#![forbid(unsafe_code)]

use clap::Parser;
use herdr_mcp::{HerdrServer, serve_http, validate_bind, validate_session};
use rmcp::{ServiceExt, transport::stdio};
use std::time::Duration;

#[derive(Debug, Parser)]
#[command(
    name = "herdr-mcp",
    about = "MCP wrapper for allowlisted Herdr worktree and pane commands"
)]
struct Cli {
    /// Permit only the documented worktree and pane mutations.
    #[arg(long)]
    write: bool,
    /// Pin native Herdr's session for this server process.
    #[arg(long, value_name = "NAME", value_parser = validate_session)]
    session: Option<String>,
    /// Maximum wall-clock time for each native command.
    #[arg(
        long,
        default_value_t = cmd_mcp::COMMAND_TIMEOUT.as_secs(),
        value_parser = cmd_mcp::parse_timeout_seconds
    )]
    timeout_seconds: u64,
    /// Serve Streamable HTTP at /mcp instead of stdio. Accepts numeric socket addresses; HTTP has no authentication.
    #[arg(
        long,
        value_name = "HOST:PORT",
        default_missing_value = "127.0.0.1:8080",
        num_args = 0..=1
    )]
    bind: Option<String>,
    /// Result presentation: direct human-readable text or codemode JSON.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
}

#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let server = HerdrServer::new_with_mode(
        cli.write,
        cli.session,
        Duration::from_secs(cli.timeout_seconds),
        cli.tool_mode,
    );

    if let Some(bind) = cli.bind {
        let address = validate_bind(&bind)?;
        serve_http(address, server).await
    } else {
        server.serve(stdio()).await?.waiting().await?;
        Ok(())
    }
}
