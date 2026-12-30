use super::GitHubServer;
use super::handler::{github_tool, merge_watch_tool};
use super::repository::normalize_fixed_repo;
use crate::{Cli, merge_watch::MergeWatchRegistry, transport};
use git_support::normalize_allowed_repos;
use rmcp::{
    ServiceExt,
    transport::{IntoTransport, stdio},
};
#[cfg(unix)]
use std::fs::File;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

fn validate_bind_loopback(bind_addr: &str) -> anyhow::Result<()> {
    // Preserve the existing parse and refusal diagnostics at the CLI boundary.
    bind_addr.parse::<SocketAddr>()?;
    cmd_mcp::validate_bind(
        Some(bind_addr),
        cmd_mcp::LoopbackPolicy::Always,
        "github-mcp",
    )
    .map_err(|_| {
        anyhow::anyhow!(
            "refusing to expose unauthenticated github-mcp HTTP over non-loopback bind address {}",
            bind_addr
        )
    })
}

pub(crate) async fn run(cli: Cli) -> anyhow::Result<()> {
    let allowed_repos = normalize_allowed_repos(cli.allow_repo).map_err(anyhow::Error::msg)?;
    let fixed_repo = normalize_fixed_repo(cli.fixed_repo).map_err(anyhow::Error::msg)?;
    let upload_root = Path::new(&cli.upload_root)
        .canonicalize()
        .map_err(|error| anyhow::anyhow!("invalid --upload-root: {error}"))?;
    anyhow::ensure!(upload_root.is_dir(), "--upload-root is not a directory");
    let has_fixed_repo = fixed_repo.is_some();
    let server = GitHubServer {
        tool_mode: cli.transport.tool_mode,
        write: cli.write,
        allowed_repos,
        fixed_repo,
        #[cfg(unix)]
        upload_root_handle: File::open(&upload_root)?,
        upload_root,
        timeout: Duration::from_secs(cli.timeout_seconds),
        tools: [github_tool(), merge_watch_tool(has_fixed_repo)],
        merge_watches: MergeWatchRegistry::new(
            Duration::from_secs(cli.timeout_seconds),
            cli.merge_poll_seconds,
        ),
    };
    eprintln!(
        "github_mcp: requires gh in PATH and authenticated (gh auth login; Enterprise: gh auth login --hostname HOST or GH_ENTERPRISE_TOKEN/GITHUB_ENTERPRISE_TOKEN; GH_TOKEN/GITHUB_TOKEN for github.com)"
    );
    let watches_for_shutdown = server.merge_watches.clone();
    let serve_result = if let Some(bind_addr) = cli.transport.bind {
        validate_bind_loopback(&bind_addr)?;
        transport::serve_http(
            &bind_addr,
            "github_mcp",
            server,
            watches_for_shutdown.clone(),
        )
        .await
    } else {
        async {
            server
                .serve(transport::shutdown_on_exit(
                    stdio().into_transport(),
                    watches_for_shutdown.clone(),
                ))
                .await?
                .waiting()
                .await?;
            Ok::<(), anyhow::Error>(())
        }
        .await
    };
    watches_for_shutdown.shutdown().await;
    serve_result?;
    Ok(())
}
