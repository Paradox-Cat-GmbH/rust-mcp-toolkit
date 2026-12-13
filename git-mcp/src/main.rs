mod git_command;

use clap::Parser;
use cmd_mcp::{COMMAND_TIMEOUT, parse_timeout_seconds, serve_http};
use git_command::GitServer;
use git_support::normalize_allowed_repos;
use rmcp::ServiceExt;
use rmcp::transport::stdio;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "git-mcp",
    about = "MCP server for git operations; read-only by default, with constrained writes gated by --write and --allow-repo"
)]
struct Cli {
    /// Tool presentation: direct human-readable text or codemode JSON.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
    /// Serve over HTTP instead of stdio. Bind to the given host:port.
    #[arg(long = "bind", value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    bind: Option<String>,

    /// Enable constrained writes: exact main/master switch and clean pull, allowlisted rebase or mixed reset onto a configured remote main/master, explicit full-SHA same-branch force-with-lease push, branch creation, add, commit, fetch/push, and constrained stash operations. Rebase controls, local staging, and commits require a configured remote whose fetch identity is authorized by --allow-repo. Continue accepts only supported merge-backend pick/p-only state; apply-backend continuation is blocked. Only canonical Git command names are accepted; configured aliases are rejected.
    #[arg(long)]
    write: bool,

    /// Allow write commands in these configured repositories. Can be repeated. Required for write commands. Unqualified OWNER/REPO names github.com/OWNER/REPO; enterprise or non-GitHub remotes must use HOST/OWNER/REPO, and configured remote URLs must carry explicit host identity.
    #[arg(long = "allow-repo", value_name = "OWNER/REPO|HOST/OWNER/REPO")]
    allow_repo: Vec<String>,

    /// Maximum wall-clock time in seconds for each external command. Defaults to 300; allowed range is 1..=1800.
    #[arg(long = "timeout-seconds", value_name = "SECONDS", default_value_t = COMMAND_TIMEOUT.as_secs(), value_parser = parse_timeout_seconds)]
    timeout_seconds: u64,
}

fn validate_bind_for_write(bind_addr: &str, write: bool) -> anyhow::Result<()> {
    if !write {
        return Ok(());
    }

    let addr: SocketAddr = bind_addr.parse()?;
    let is_loopback = match addr.ip() {
        IpAddr::V4(ip) => ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_loopback(),
    };
    anyhow::ensure!(
        is_loopback,
        "refusing to expose git-mcp --write over non-loopback HTTP bind address {}",
        bind_addr
    );
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let allowed_repos = normalize_allowed_repos(cli.allow_repo).map_err(anyhow::Error::msg)?;
    let timeout = Duration::from_secs(cli.timeout_seconds);
    let server = GitServer::new(cli.write, allowed_repos, timeout, cli.tool_mode);

    eprintln!("git_mcp: starting MCP server");

    if let Some(bind_addr) = cli.bind {
        validate_bind_for_write(&bind_addr, cli.write)?;
        serve_http(&bind_addr, "git_mcp", move || Ok(server.clone())).await?;
    } else {
        server.serve(stdio()).await?.waiting().await?;
    }
    Ok(())
}
