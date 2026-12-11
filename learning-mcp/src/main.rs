#![forbid(unsafe_code)]

use clap::Parser;
use learning_mcp::{LearningServer, Repository};
use rmcp::ServiceExt;
use std::net::SocketAddr;

#[derive(Debug, Parser)]
#[command(
    name = "learning-mcp",
    about = "MCP wrapper for learning-cli; begin with learning_command args=['--help'], then ['guide'] for focused guides"
)]
struct Cli {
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
        vec!["--bind", "--timeout-seconds", "--root", "--cwd"],
        std::time::Duration::from_secs(cli.timeout_seconds),
        "learning-mcp",
    )?
    .with_directory(file, &path)?;
    wrapper.check_configuration().await?;
    let server = LearningServer::new(wrapper);
    if let Some(bind) = cli.bind {
        cmd_mcp::serve_http(&bind, "learning-mcp", move || Ok(server.clone())).await
    } else {
        let service = server.serve(rmcp::transport::stdio()).await?;
        service.waiting().await?;
        Ok(())
    }
}
