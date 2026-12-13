use clap::Parser;
use cmd_mcp::{
    COMMAND_TIMEOUT, CallTimer, CmdResult, parse_timeout_seconds, progress_reporter, run_cmd,
    serialize_execution_for_mode, serve_http,
};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::service::RequestContext;
use rmcp::transport::stdio;
use rmcp::{RoleServer, ServiceExt, tool};
use std::path::PathBuf;
use std::time::Duration;
use tokio::process::Command;

const PREFIX: &str = "gradlew-mcp";

#[derive(Parser)]
#[command(name = "gradlew-mcp", about = "MCP server for gradlew operations")]
struct Cli {
    /// Tool presentation: direct human-readable text or codemode JSON.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
    /// Add --no-daemon flag to gradlew
    #[arg(long = "daemon")]
    daemon: bool,

    /// Add --offline flag to gradlew
    #[arg(long = "online")]
    online: bool,

    /// Add --no-build-cache flag to gradlew
    #[arg(long = "build-cache")]
    build_cache: bool,

    /// Serve over HTTP instead of stdio. Bind to the given host:port.
    #[arg(long = "bind", value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    bind: Option<String>,

    /// Maximum wall-clock time in seconds for each external command, including execution and output draining. The direct child is killed when the deadline is reached. Defaults to 300; allowed range is 1..=1800.
    #[arg(long = "timeout-seconds", value_name = "SECONDS", default_value_t = COMMAND_TIMEOUT.as_secs(), value_parser = parse_timeout_seconds)]
    timeout_seconds: u64,
}

#[derive(Clone)]
struct GradlewServer {
    tool_mode: cmd_mcp::ToolMode,
    daemon: bool,
    online: bool,
    build_cache: bool,
    timeout: Duration,
}

fn check_gradlew_safety(command: &str, _args: &[String]) -> Result<(), String> {
    match command {
        "clean" => {
            return Err("Blocked dangerous gradlew clean (deletes build outputs)".to_string());
        }
        "publish" => {
            return Err(
                "Blocked dangerous gradlew publish (deploys artifacts to repositories)".to_string(),
            );
        }
        "publishToMavenLocal" => {
            return Err("Blocked dangerous gradlew publishToMavenLocal".to_string());
        }
        "shell" => {
            return Err(
                "Blocked dangerous gradlew shell (interactive code execution REPL)".to_string(),
            );
        }
        _ => {}
    }
    Ok(())
}

/// Request for running gradlew commands.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GradlewCommandRequest {
    /// The gradlew task to run (e.g. "build", "test", "assemble", etc.)
    #[schemars(
        description = "The gradlew task to run, e.g. 'build', 'test', 'assemble', 'check', 'run'. Note: dangerous tasks like clean, publish, shell are blocked."
    )]
    pub command: String,

    /// Additional arguments to pass to the gradlew task
    #[schemars(
        description = "Additional arguments to pass to the gradlew task. Safety flags are configurable via CLI args when starting the server."
    )]
    pub args: Option<Vec<String>>,

    /// Project directory to run gradlew in.
    #[schemars(
        description = "Optional project directory containing the gradlew wrapper. If provided, runs cwd/gradlew with that current directory. If omitted, runs ./gradlew in the MCP server process working directory. Use an absolute path when the MCP client launches stdio from outside the project."
    )]
    pub cwd: Option<String>,
}

#[rmcp::tool_router(server_handler)]
impl GradlewServer {
    /// Runs any gradlew task with optional arguments.
    #[tool(
        description = "Runs any gradlew task using the project's Gradle wrapper (cwd/gradlew when cwd is provided, otherwise ./gradlew). Dangerous tasks (clean, publish, shell) are blocked. Safety flags configurable via CLI args when starting the server. To list available tasks, run: gradlew_command(command='tasks', cwd='/path/to/project')"
    )]
    async fn gradlew_command(
        &self,
        Parameters(GradlewCommandRequest { command, args, cwd }): Parameters<GradlewCommandRequest>,
        ctx: RequestContext<RoleServer>,
    ) -> String {
        let _timer = CallTimer::new_with_args(
            PREFIX,
            "gradlew_command",
            format_args!("command={}, args={:?}, cwd={:?}", command, args, cwd),
        );
        let args_vec = args.as_deref().unwrap_or(&[]);
        if let Err(e) = check_gradlew_safety(&command, args_vec) {
            return serialize_execution_for_mode(CmdResult::err(e), self.tool_mode);
        }

        let cwd = match cmd_mcp::canonicalize_cwd(cwd.as_deref()) {
            Ok(cwd) => cwd,
            Err(e) => return serialize_execution_for_mode(CmdResult::err(e), self.tool_mode),
        };
        let gradlew_path = cwd
            .as_ref()
            .map(|dir| dir.join("gradlew"))
            .unwrap_or_else(|| PathBuf::from("./gradlew"));

        let mut cmd = Command::new(gradlew_path);
        if let Some(ref working_dir) = cwd {
            cmd.current_dir(working_dir);
        }

        if !self.daemon {
            cmd.arg("--no-daemon");
        }
        if !self.online {
            cmd.arg("--offline");
        }
        if !self.build_cache {
            cmd.arg("--no-build-cache");
        }

        cmd.arg(&command);

        if let Some(ref additional_args) = args {
            for arg in additional_args {
                cmd.arg(arg);
            }
        }
        let progress = progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token());
        serialize_execution_for_mode(
            run_cmd(
                &mut cmd,
                PREFIX,
                &format!("./gradlew {}", command),
                self.timeout,
                progress,
            )
            .await,
            self.tool_mode,
        )
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let daemon = cli.daemon;
    let online = cli.online;
    let build_cache = cli.build_cache;
    let timeout = Duration::from_secs(cli.timeout_seconds);
    let tool_mode = cli.tool_mode;

    eprintln!(
        "gradlew_mcp: starting MCP server (daemon={}, online={}, build_cache={}, timeout_seconds={})",
        daemon, online, build_cache, cli.timeout_seconds
    );

    if let Some(bind_addr) = cli.bind {
        serve_http(&bind_addr, "gradlew_mcp", move || {
            Ok(GradlewServer {
                tool_mode,
                daemon,
                online,
                build_cache,
                timeout,
            })
        })
        .await?;
    } else {
        let gradlew_server = GradlewServer {
            tool_mode,
            daemon,
            online,
            build_cache,
            timeout,
        };
        gradlew_server.serve(stdio()).await?.waiting().await?;
    }
    Ok(())
}
