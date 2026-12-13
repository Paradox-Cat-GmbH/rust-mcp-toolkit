use crate::mcp;
use clap::Parser;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "opencode-mcp",
    about = "Expose read-only native OpenCode session commands over MCP",
    disable_version_flag = true
)]
struct Options {
    /// Native command timeout in seconds (default: 300, range: 1..=1800).
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = cmd_mcp::COMMAND_TIMEOUT.as_secs(),
        value_parser = cmd_mcp::parse_timeout_seconds
    )]
    timeout_seconds: u64,
    /// Result presentation: direct human-readable text or codemode JSON.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
}

pub async fn run_mcp() -> anyhow::Result<()> {
    let options = Options::parse();
    mcp::serve(
        Duration::from_secs(options.timeout_seconds),
        options.tool_mode,
    )
    .await
}
