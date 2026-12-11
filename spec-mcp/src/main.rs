use clap::Parser;
use rmcp::{ServiceExt, handler::server::wrapper::Parameters, tool, transport::stdio};

#[derive(Parser)]
#[command(
    name = "spec-mcp",
    about = "MCP wrapper for spec-cli; begin with spec_command args=['--help']"
)]
struct Cli {
    /// Numeric loopback HTTP bind; defaults to stdio.
    #[arg(long, value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    bind: Option<String>,
    /// Immutable repository authorization identities.
    #[arg(long)]
    allow_repo: Vec<String>,
    #[arg(long, default_value_t = cmd_mcp::COMMAND_TIMEOUT.as_secs(), value_parser = cmd_mcp::parse_timeout_seconds)]
    timeout_seconds: u64,
}
#[derive(Clone)]
struct Server {
    cli: cmd_mcp::CliWrapper,
}
#[rmcp::tool_router(server_handler)]
impl Server {
    #[tool(
        description = "Run the Spec CLI with literal args. Start with args=['--help']; run spec-auth or task-auth for complete guides, and reconcile only when explicitly requested by the user. Startup authorization is pinned. Validate repairs generated surfaces; setup writes only activation."
    )]
    async fn spec_command(
        &self,
        Parameters(request): Parameters<cmd_mcp::CliCommandRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.cli
            .run_cancellable(
                &request.args,
                cmd_mcp::progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token()),
                ctx.ct.clone(),
            )
            .await
    }
}
#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if let Some(bind) = &cli.bind {
        let address: std::net::SocketAddr = bind
            .parse()
            .map_err(|_| anyhow::anyhow!("HTTP bind address must be numeric: {bind}"))?;
        anyhow::ensure!(
            address.ip().is_loopback(),
            "refusing to expose spec-mcp over non-loopback HTTP bind address {bind}"
        );
    }
    let allowed =
        git_support::normalize_allowed_repos(cli.allow_repo).map_err(anyhow::Error::msg)?;
    let args = allowed
        .into_iter()
        .flat_map(|identity| ["--allow-repo".to_owned(), identity.to_string()])
        .collect();
    let wrapper = cmd_mcp::CliWrapper::new(
        "spec-cli",
        args,
        vec!["--bind", "--allow-repo", "--timeout-seconds"],
        std::time::Duration::from_secs(cli.timeout_seconds),
        "spec-mcp",
    )?;
    wrapper.check_configuration().await?;
    let server = Server { cli: wrapper };
    if let Some(bind) = cli.bind {
        cmd_mcp::serve_http(&bind, "spec_mcp", move || Ok(server.clone())).await?;
    } else {
        server.serve(stdio()).await?.waiting().await?;
    }
    Ok(())
}
