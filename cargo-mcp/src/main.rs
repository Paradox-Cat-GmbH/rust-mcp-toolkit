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

const PREFIX: &str = "cargo-mcp";

#[derive(Parser)]
#[command(name = "cargo-mcp", about = "MCP server for cargo operations")]
struct Cli {
    /// Tool presentation: direct human-readable text or codemode JSON.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
    /// Serve over HTTP instead of stdio. Bind to the given host:port.
    #[arg(long = "bind", value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    bind: Option<String>,

    /// Maximum wall-clock time in seconds for each external command, including execution and output draining. The direct child is killed when the deadline is reached. Defaults to 300; allowed range is 1..=1800.
    #[arg(long = "timeout-seconds", value_name = "SECONDS", default_value_t = COMMAND_TIMEOUT.as_secs(), value_parser = parse_timeout_seconds)]
    timeout_seconds: u64,
}

#[derive(Clone)]
struct CargoServer {
    timeout: Duration,
    tool_mode: cmd_mcp::ToolMode,
}

const APPROVED_COMMANDS: &[&str] = &[
    "build", "test", "check", "clippy", "fmt", "doc", "run", "bench", "help", "metadata", "tree",
    "version", "audit", "deny",
];

const BLOCKED_COMMANDS: &[&str] = &[
    "publish",
    "clean",
    "install",
    "add",
    "remove",
    "rm",
    "update",
    "login",
    "logout",
    "owner",
    "yank",
    "new",
    "init",
    "package",
    "fetch",
    "config",
    "generate-lockfile",
    "fix",
    "vendor",
    "uninstall",
];

fn is_approved_command(command: &str) -> bool {
    APPROVED_COMMANDS.contains(&command)
}

fn has_config_override(args: &[String]) -> bool {
    args.iter()
        .take_while(|arg| arg.as_str() != "--")
        .any(|arg| arg == "--config" || arg.starts_with("--config="))
}

fn unapproved_help_target(args: &[String]) -> Option<&str> {
    let mut expects_option_value = false;
    let mut after_separator = false;
    let mut target_seen = false;

    for arg in args {
        if after_separator {
            if !is_approved_command(arg) || target_seen {
                return Some(arg);
            }
            target_seen = true;
            continue;
        }

        if expects_option_value {
            expects_option_value = false;
            continue;
        }

        if arg == "--" {
            after_separator = true;
            continue;
        }

        if matches!(
            arg.as_str(),
            "--color" | "--manifest-path" | "--target-dir" | "--target" | "--explain" | "-C" | "-Z"
        ) {
            expects_option_value = true;
            continue;
        }

        if arg.starts_with('-') {
            continue;
        }

        if !is_approved_command(arg) || target_seen {
            return Some(arg);
        }
        target_seen = true;
    }

    None
}

fn check_cargo_safety(command: &str, args: &[String]) -> Result<(), String> {
    // Preserve the established errors for explicit blocked commands before
    // applying the narrower allowlist or validating the request cwd.
    if BLOCKED_COMMANDS.contains(&command) {
        return Err(format!("Blocked dangerous cargo command: {command}"));
    }

    if !is_approved_command(command) {
        let command = if command.is_empty() {
            "<empty>"
        } else {
            command
        };
        return Err(format!("Unapproved cargo command: {command}"));
    }

    if has_config_override(args) {
        return Err("Cargo --config overrides are blocked".to_string());
    }

    if command == "help"
        && let Some(target) = unapproved_help_target(args)
    {
        return Err(format!("Unapproved cargo help target: {target}"));
    }

    Ok(())
}

/// Request for running cargo commands.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CargoCommandRequest {
    /// The exact cargo command name to run.
    #[schemars(
        description = "Exact approved Cargo command name: build, test, check, clippy, fmt, doc, run, bench, help, metadata, tree, version, audit, or deny. Leading options, aliases, and other custom command names are rejected before execution. Existing explicitly blocked commands retain the error 'Blocked dangerous cargo command: <name>'."
    )]
    pub command: String,

    /// Additional arguments to pass to the cargo subcommand
    #[schemars(
        description = "Additional argv elements for an approved Cargo command, e.g. ['--release', '--package', 'my-crate'], ['--bench', '<bench-name>'], or ['--no-run']. Caller-supplied Cargo --config and --config= overrides before '--' are rejected; arguments after '--' are forwarded literally. For help, root discovery flags '--help' and '-h' are allowed, but a positional target must be an approved command name. Other Cargo flags are passed as provided. This is not an OS sandbox: ambient/project/toolchain configuration and code they run remain privileged."
    )]
    pub args: Option<Vec<String>>,

    /// Optional directory to run cargo in. If omitted, runs in the current working directory.
    #[schemars(
        description = "Optional directory to run cargo in. If omitted, runs in the current working directory."
    )]
    pub cwd: Option<String>,
}

#[rmcp::tool_router(server_handler)]
impl CargoServer {
    /// Runs approved cargo commands.
    #[tool(
        description = "Runs only these Cargo command names: build, test, check, clippy, fmt, doc, run, bench, help, metadata, tree, version, plus the operator-installed audit and deny plugins. Other aliases, plugins, and leading-option command values are rejected before execution; explicitly blocked commands keep the error 'Blocked dangerous cargo command: <name>'. Caller-supplied Cargo --config or --config= overrides before '--' are rejected, while arguments after '--' are forwarded literally. Use cargo_command(command='bench') to run all benchmarks, args=['--bench', '<bench-name>'] to run one benchmark, or args=['--package', '<crate>', '--bench', '<bench-name>'] to scope a benchmark. Use '--no-run' to compile without executing. cargo_command(command='help') and help with '--help' or '-h' show root discovery; a positional help target must be an approved command name. This is not an OS sandbox: ambient Cargo configuration, trusted project/toolchain code, and their build/runtime effects remain privileged."
    )]
    async fn cargo_command(
        &self,
        Parameters(CargoCommandRequest { command, args, cwd }): Parameters<CargoCommandRequest>,
        ctx: RequestContext<RoleServer>,
    ) -> String {
        let _timer = CallTimer::new_with_args(
            PREFIX,
            "cargo_command",
            format_args!("command={}, args={:?}, cwd={:?}", command, args, cwd),
        );
        let args_vec = args.as_deref().unwrap_or(&[]);
        if let Err(e) = check_cargo_safety(&command, args_vec) {
            return serialize_execution_for_mode(CmdResult::err(e), self.tool_mode);
        }
        let validated_cwd = match canonicalize_cwd(cwd.as_deref()) {
            Ok(cwd) => cwd,
            Err(e) => return serialize_execution_for_mode(CmdResult::err(e), self.tool_mode),
        };

        let mut cmd = Command::new("cargo");
        if let Some(ref working_dir) = validated_cwd {
            cmd.current_dir(working_dir);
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
                &format!("cargo {}", command),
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
    let timeout = Duration::from_secs(cli.timeout_seconds);
    let tool_mode = cli.tool_mode;

    eprintln!("cargo_mcp: starting MCP server");

    if let Some(bind_addr) = cli.bind {
        serve_http(&bind_addr, "cargo_mcp", move || {
            Ok(CargoServer { timeout, tool_mode })
        })
        .await?;
    } else {
        CargoServer { timeout, tool_mode }
            .serve(stdio())
            .await?
            .waiting()
            .await?;
    }
    Ok(())
}
