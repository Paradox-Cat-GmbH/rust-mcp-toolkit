mod git_command;

use clap::Parser;
use cmd_mcp::{
    COMMAND_TIMEOUT, LoopbackPolicy, ServerTransportArgs, parse_timeout_seconds, serve_mcp,
    validate_bind,
};
use git_command::GitServer;
use git_support::normalize_allowed_repos;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "git-mcp",
    about = "MCP server for git operations; read-only by default, with constrained writes gated by --write and --allow-repo"
)]
struct Cli {
    #[command(flatten)]
    transport: ServerTransportArgs,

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

fn validate_bind_for_write(bind: Option<&str>, write: bool) -> anyhow::Result<()> {
    validate_bind(bind, LoopbackPolicy::When(write), "git-mcp --write").map_err(|error| {
        // Preserve the existing diagnostic, including numeric-address parse errors.
        if let Some(bind) = bind {
            match bind.parse::<std::net::SocketAddr>() {
                Err(parse_error) => parse_error.into(),
                Ok(_) => anyhow::anyhow!(
                    "refusing to expose git-mcp --write over non-loopback HTTP bind address {bind}"
                ),
            }
        } else {
            error
        }
    })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let allowed_repos = normalize_allowed_repos(cli.allow_repo).map_err(anyhow::Error::msg)?;
    let timeout = Duration::from_secs(cli.timeout_seconds);
    let server = GitServer::new(cli.write, allowed_repos, timeout, cli.transport.tool_mode);

    eprintln!("git_mcp: starting MCP server");
    validate_bind_for_write(cli.transport.bind.as_deref(), cli.write)?;
    serve_mcp(cli.transport.bind, "git_mcp", server).await
}
