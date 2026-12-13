use super::{
    Invocation, build_ffmpeg_command, capture_sandbox_root, validate_created_output,
    validate_run_ffmpeg,
};
use clap::Parser;
use cmd_mcp::{
    COMMAND_TIMEOUT, CallTimer, CmdResult, parse_timeout_seconds, progress_reporter, run_cmd,
    serialize_execution_for_mode, serve_http,
};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::service::RequestContext;
use rmcp::transport::stdio;
use rmcp::{RoleServer, ServiceExt, tool};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

const PREFIX: &str = "ffmpeg-mcp";

#[derive(Parser, Debug)]
#[command(
    name = "ffmpeg-mcp",
    about = "MCP server for sandboxed ffmpeg conversion"
)]
struct Cli {
    /// Serve over HTTP instead of stdio. Bind to the given loopback host:port.
    #[arg(
        long = "bind",
        value_name = "HOST:PORT",
        default_missing_value = "127.0.0.1:8080",
        num_args = 0..=1
    )]
    bind: Option<String>,

    /// Maximum wall-clock time in seconds for each ffmpeg command, including execution and output
    /// draining. Defaults to 300; allowed range is 1..=1800.
    #[arg(
        long = "timeout-seconds",
        value_name = "SECONDS",
        default_value_t = COMMAND_TIMEOUT.as_secs(),
        value_parser = parse_timeout_seconds
    )]
    timeout_seconds: u64,

    /// Result presentation: direct human-readable text or codemode JSON.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
}

#[derive(Clone)]
struct FfmpegServer {
    sandbox_root: PathBuf,
    timeout: Duration,
    tool_mode: cmd_mcp::ToolMode,
}

/// Request for running ffmpeg with a caller-supplied argument list.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunFfmpegRequest {
    /// Full ffmpeg argument list; each option and its value as separate elements.
    #[schemars(
        description = "Full ffmpeg argument list. Exactly one `-i <input>` and one final output path are required; the input must end in `.h264` or `.264` and the output in `.mp4` (the server forces the raw H.264 demuxer `-f h264` and the MP4 muxer `-f mp4`). Both are validated sandbox-relative paths (the input must be an existing regular file and the output must not exist). Rejected: overwrite, network/protocol, device, pipe, concat, tee, script, filter, progress, passlog (`-pass*`), x264/x265-params (`-x264-params*`, `-x265-params*`), attachment, hardware/device-selector, and shell-control options, caller `-f` overrides, sequence/glob/multi-file output patterns, and ambiguous forms (stray positionals, `-`/`--`/`=`-containing tokens, values starting with `-` except `-map`/`-sseof`). The server prepends `-nostdin -n` and spawns only the literal `ffmpeg` binary with no shell. Checks are snapshot-based and assume the sandbox is not concurrently renamed or modified during a call."
    )]
    args: Vec<String>,
}

fn validate_bind_addr(bind_addr: &str) -> anyhow::Result<()> {
    let addr: SocketAddr = bind_addr.parse().map_err(|error| {
        anyhow::anyhow!("HTTP bind address must be a numeric loopback address: {error}")
    })?;
    let is_loopback = match addr.ip() {
        IpAddr::V4(ip) => ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_loopback(),
    };
    anyhow::ensure!(
        is_loopback,
        "refusing to expose ffmpeg-mcp over non-loopback HTTP bind address {}",
        bind_addr
    );
    Ok(())
}

#[rmcp::tool_router(server_handler)]
impl FfmpegServer {
    /// Runs ffmpeg with caller-supplied arguments against files below the startup directory.
    #[tool(
        description = "Run ffmpeg against files below the server startup directory. The server executes only the literal `ffmpeg` binary with no shell and prepends `-nostdin -n`, forces the raw H.264 demuxer (`-f h264`) on the `-i` input and the MP4 muxer (`-f mp4`) on the final output. `args` must contain exactly one `-i <input>` and one final output path; the input must end in `.h264` or `.264` and the output in `.mp4` (case-insensitive), and both must be relative paths below the startup directory (no absolute paths, no `.`/`..` components, no NUL bytes, no `-`-prefixed or `-` names); the input must be an existing regular file and the output must not already exist inside an existing parent directory. Overwrite (`-y`), network/protocol, device, pipe, concat, tee, script, filter (`-vf`, `-af`, `-filter*`), two-pass (`-pass*`), x264/x265 params (`-x264-params*`, `-x265-params*`), hardware-selector (`-hwaccel*`, `-init_hw_device`, `-filter_hw_device`, `-vaapi_device`, `-qsv_device`), progress (`-progress`), passlog (`-passlogfile`), attachment (`-attach`, `-dump_attachment*`), and shell-control options are rejected, as are caller `-f` overrides, output paths containing sequence (`%`), glob, or multi-file pattern characters, and ambiguous forms (extra positional arguments, `-` or `--` or `=`-containing option tokens, values starting with `-` except for `-map`/`-sseof`). Other normal conversion options are allowed. Validation is snapshot-based and not race-proof: paths are canonicalized before ffmpeg runs and reopened by pathname, assuming the sandbox is not concurrently renamed or modified during a call."
    )]
    async fn run_ffmpeg(
        &self,
        Parameters(RunFfmpegRequest { args }): Parameters<RunFfmpegRequest>,
        ctx: RequestContext<RoleServer>,
    ) -> String {
        let _timer = CallTimer::new_with_args(PREFIX, "run_ffmpeg", format_args!("args={args:?}"));
        // A between-call rename must not make the captured pathname identify a
        // replacement root. Path validation still has its existing per-call
        // concurrent-modification limits.
        if std::env::current_dir()
            .and_then(|cwd| cwd.canonicalize())
            .ok()
            .as_ref()
            != Some(&self.sandbox_root)
        {
            return serialize_execution_for_mode(
                CmdResult::err(
                    "Server root pathname changed; its startup directory was moved or is unavailable. Reconnect or restart only this MCP server from the intended checkout.",
                ),
                self.tool_mode,
            );
        }
        let invocation: Invocation = match validate_run_ffmpeg(&self.sandbox_root, &args) {
            Ok(invocation) => invocation,
            Err(error) => {
                return serialize_execution_for_mode(CmdResult::err(error), self.tool_mode);
            }
        };

        let mut command = build_ffmpeg_command(&invocation, &self.sandbox_root);
        let progress = progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token());
        let mut result = run_cmd(&mut command, PREFIX, "run_ffmpeg", self.timeout, progress).await;

        if result.is_success()
            && let Err(error) = validate_created_output(&invocation.output, &self.sandbox_root)
        {
            result.error = Some(error);
        }
        serialize_execution_for_mode(result, self.tool_mode)
    }
}

pub(crate) async fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let sandbox_root = capture_sandbox_root().map_err(anyhow::Error::msg)?;
    let server = FfmpegServer {
        sandbox_root,
        timeout: Duration::from_secs(cli.timeout_seconds),
        tool_mode: cli.tool_mode,
    };

    eprintln!("ffmpeg_mcp: starting MCP server");

    if let Some(bind_addr) = cli.bind {
        validate_bind_addr(&bind_addr)?;
        serve_http(&bind_addr, "ffmpeg_mcp", move || Ok(server.clone())).await?;
    } else {
        server.serve(stdio()).await?.waiting().await?;
    }
    Ok(())
}
