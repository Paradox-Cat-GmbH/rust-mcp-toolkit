mod env;
mod path_check;
mod preflight;
mod python_tokens;

use clap::Parser;
use cmd_mcp::{
    COMMAND_TIMEOUT, CallTimer, CmdResult, canonicalize_cwd, parse_timeout_seconds,
    progress_reporter, run_cmd, serialize_execution_for_mode, serve_mcp,
};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::service::RequestContext;
use rmcp::{RoleServer, tool};
use std::path::PathBuf;
use std::time::Duration;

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
    startup_root: PathBuf,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct BlenderCommandRequest {
    /// Literal arguments passed to Blender. Python options (--python-expr, -P/--python) must only be used for Blender modeling, animation, rendering, asset processing, validation, and related development; --python-console is rejected and -P/--python scripts must stay within the effective working directory.
    args: Vec<String>,
    /// Optional working directory; defaults to the server's canonical startup directory and may only narrow to a subdirectory beneath it.
    cwd: Option<String>,
}

#[rmcp::tool_router(server_handler)]
impl BlenderServer {
    /// Run installed Blender with literal arguments for Blender asset and development workflows.
    #[tool(
        description = "Run installed Blender with literal arguments (no shell or injected flags). Blender MUST ONLY be used for modeling, animation, rendering, asset processing, validation, and related Blender development. NEVER use Blender Python (--python-expr, -P/--python) as a substitute for a shell, general-purpose scripting environment, networking tool, or unrelated system administration. The server's canonical launch directory is the project boundary: an optional request cwd may narrow to a subdirectory beneath it but cannot move outside it. Before spawning Blender, the server scrubs credential/secret environment variables, isolates TMPDIR/TEMP/TMP per invocation with automatic cleanup, and runs a lightweight preflight check rejecting --python-console, -P/--python scripts or post-'--' paths outside the effective working directory, external shell/command execution (subprocess, os.system/popen/exec*/spawn*), network modules, explicit native library loaders (ctypes.CDLL/cffi), dangerous Blender ops (url_open, addon_install), and obvious outside-project path literals—while preserving legitimate Blender workflows (local dynamic imports/reloads, NumPy array metadata, local parallel workers, temporary files, file locking, atomic publication, and codegen/validation). Preflight inspection and environment scrubbing are defense-in-depth, not an OS sandbox: Blender and permitted scripts still run with host privileges."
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
            Ok(Some(path)) if !path.starts_with(&self.startup_root) => {
                return serialize_execution_for_mode(
                    CmdResult::err(format!(
                        "Invalid cwd {}: must be within the server startup directory {}",
                        path.display(),
                        self.startup_root.display()
                    )),
                    self.tool_mode,
                );
            }
            Ok(cwd) => cwd,
            Err(error) => {
                return serialize_execution_for_mode(CmdResult::err(error), self.tool_mode);
            }
        };
        let effective_cwd = validated_cwd.unwrap_or_else(|| self.startup_root.clone());
        if let Err(error) = preflight::validate_blender_args(&args, &effective_cwd) {
            return serialize_execution_for_mode(CmdResult::err(error), self.tool_mode);
        }
        let (mut cmd, _job_tmp) = match env::prepare_blender_command(&args, &effective_cwd) {
            Ok(prepared) => prepared,
            Err(error) => {
                return serialize_execution_for_mode(CmdResult::err(error), self.tool_mode);
            }
        };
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
    let startup_root = std::env::current_dir()
        .and_then(|dir| dir.canonicalize())
        .map_err(|error| anyhow::anyhow!("failed to resolve server startup directory: {error}"))?;
    eprintln!("blender_mcp: starting MCP server");
    if let Some(bind) = &cli.bind {
        let address: std::net::SocketAddr = bind
            .parse()
            .map_err(|_| anyhow::anyhow!("HTTP bind address must be numeric: {bind}"))?;
        anyhow::ensure!(
            address.ip().is_loopback(),
            "refusing to expose blender-mcp over non-loopback HTTP bind address {bind}"
        );
    }
    serve_mcp(
        cli.bind,
        "blender_mcp",
        BlenderServer {
            timeout,
            tool_mode,
            startup_root,
        },
    )
    .await
}
