use clap::Parser;
use cmd_mcp::{
    COMMAND_TIMEOUT, CallTimer, CmdResult, canonicalize_cwd, parse_timeout_seconds,
    progress_reporter, run_cmd, serialize_execution_for_mode, serve_http,
};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::service::RequestContext;
use rmcp::transport::stdio;
use rmcp::{RoleServer, ServiceExt, tool};
use std::time::Duration;
use tokio::process::Command;

const PREFIX: &str = "blender-mcp";

#[derive(Parser)]
#[command(name = "blender-mcp", about = "MCP server for installed Blender")]
struct Cli {
    /// Serve over loopback HTTP instead of stdio.
    #[arg(long = "bind", value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    bind: Option<String>,

    /// Maximum command duration in seconds (1..=1800; default 300).
    #[arg(long = "timeout-seconds", value_name = "SECONDS", default_value_t = COMMAND_TIMEOUT.as_secs(), value_parser = parse_timeout_seconds)]
    timeout_seconds: u64,

    /// Result presentation: direct human-readable text or codemode JSON.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
}

#[derive(Clone)]
struct BlenderServer {
    timeout: Duration,
    tool_mode: cmd_mcp::ToolMode,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct BlenderCommandRequest {
    /// Literal arguments passed to Blender, including Python options.
    args: Vec<String>,
    /// Optional working directory; defaults to the server's working directory.
    cwd: Option<String>,
}

#[rmcp::tool_router(server_handler)]
impl BlenderServer {
    /// Run installed Blender with literal arguments. Blender and its Python scripts have host privileges.
    #[tool(
        description = "Run installed Blender with literal arguments, including unrestricted Python execution. No shell or additional flags are used. Blender and its scripts have host privileges."
    )]
    async fn blender_command(
        &self,
        Parameters(BlenderCommandRequest { args, cwd }): Parameters<BlenderCommandRequest>,
        ctx: RequestContext<RoleServer>,
    ) -> String {
        let _timer = CallTimer::new(PREFIX, "blender_command");
        let validated_cwd = match canonicalize_cwd(cwd.as_deref()) {
            Ok(Some(path)) if !path.is_dir() => {
                return serialize_execution_for_mode(
                    CmdResult::err(format!("Invalid cwd {}: not a directory", path.display())),
                    self.tool_mode,
                );
            }
            Ok(cwd) => cwd,
            Err(error) => {
                return serialize_execution_for_mode(CmdResult::err(error), self.tool_mode);
            }
        };
        let mut cmd = Command::new("blender");
        cmd.args(&args);
        if let Some(working_dir) = validated_cwd {
            cmd.current_dir(working_dir);
        }
        let progress = progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token());
        serialize_execution_for_mode(
            run_cmd(&mut cmd, PREFIX, "blender", self.timeout, progress).await,
            self.tool_mode,
        )
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let timeout = Duration::from_secs(cli.timeout_seconds);
    let tool_mode = cli.tool_mode;
    eprintln!("blender_mcp: starting MCP server");
    if let Some(bind) = cli.bind {
        let address: std::net::SocketAddr = bind
            .parse()
            .map_err(|_| anyhow::anyhow!("HTTP bind address must be numeric: {bind}"))?;
        anyhow::ensure!(
            address.ip().is_loopback(),
            "refusing to expose blender-mcp over non-loopback HTTP bind address {bind}"
        );
        serve_http(&bind, "blender_mcp", move || {
            Ok(BlenderServer { timeout, tool_mode })
        })
        .await?;
    } else {
        BlenderServer { timeout, tool_mode }
            .serve(stdio())
            .await?
            .waiting()
            .await?;
    }
    Ok(())
}
