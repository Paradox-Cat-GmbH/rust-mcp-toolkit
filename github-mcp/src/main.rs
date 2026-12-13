use clap::Parser;
use cmd_mcp::{COMMAND_TIMEOUT, parse_timeout_seconds};
use github::GitHubServer;

mod attachments;
mod github;
mod merge_events;
mod merge_watch;
mod transport;

#[derive(Parser)]
#[command(
    name = "github-mcp",
    about = "MCP wrapper for the GitHub CLI",
    after_help = "Requires gh in PATH and inherited gh authentication. For Enterprise, use gh auth login --hostname HOST or GH_ENTERPRISE_TOKEN/GITHUB_ENTERPRISE_TOKEN; github.com tokens may use GH_TOKEN/GITHUB_TOKEN."
)]
struct Cli {
    /// Tool presentation: direct human-readable text or codemode JSON.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
    #[arg(long = "bind", value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    bind: Option<String>,
    /// Enable allowlisted GitHub write commands.
    #[arg(long)]
    write: bool,
    /// Write allow-list and additional-host read/watch authorization. OWNER/REPO defaults to github.com; github.com reads/watches need no entry. A matching HOST entry authorizes reads/watches on that host, while writes still require an exact repository match and --write.
    #[arg(long = "allow-repo", value_name = "OWNER/REPO|HOST/OWNER/REPO")]
    allow_repo: Vec<String>,
    /// Pin gh commands and merge watches to this repository; disables per-call targets and does not grant write authorization.
    #[arg(long = "fixed-repo", value_name = "OWNER/REPO|HOST/OWNER/REPO")]
    fixed_repo: Option<String>,
    /// Attachment sandbox root, canonicalized and opened at startup.
    #[arg(long, default_value = ".")]
    upload_root: String,
    /// Hard per-command deadline, including output draining (1..=1800 seconds).
    #[arg(long, default_value_t = COMMAND_TIMEOUT.as_secs(), value_parser = parse_timeout_seconds)]
    timeout_seconds: u64,
    /// Poll interval for background merge watches (1..=3600 seconds).
    #[arg(long, default_value_t = 60, value_parser = parse_merge_poll_seconds)]
    merge_poll_seconds: u64,
}

fn parse_merge_poll_seconds(value: &str) -> Result<u64, String> {
    let seconds = value
        .parse::<u64>()
        .map_err(|_| format!("invalid merge poll seconds: {value}"))?;
    if (1..=3600).contains(&seconds) {
        Ok(seconds)
    } else {
        Err("merge poll seconds must be between 1 and 3600".into())
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    github::run(Cli::parse()).await
}
