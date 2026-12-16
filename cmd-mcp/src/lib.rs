use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use rmcp::{
    RoleServer, ServerHandler,
    model::{ProgressNotificationParam, ProgressToken},
    service::Peer,
};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

mod cli_args;
mod cli_cancel;
mod cli_wrapper;
mod command_output;
mod http;
pub use cli_cancel::{cancellable_cli, cli_cancelled};
pub use http::apply_request_policy;
mod output;
mod rest_tools;
pub use cli_args::{CatalogArgs, add_cli_examples, query_values};
pub use cli_wrapper::{CliCommandRequest, CliWrapper, emit_cli_output, inherited_directory};
pub use command_output::{run_cmd, run_cmd_with_stdin};
pub use output::{
    MCP_TEXT_LIMIT, OUTPUT_LIMIT, ResponseTail, bound_mcp_execution_for_mode, serialize_cli_error,
    serialize_cli_structured, serialize_execution, serialize_execution_for_mode,
    serialize_json_execution, serialize_json_value, serialize_structured,
    serialize_structured_error,
};
pub use rest_tools::{
    ResolvedRestGet, RestEndpointParam, RestEndpointToolSpec, RestToolEntry, RestToolRegistry,
    extract_path_params,
};

/// Select `--tool-mode <direct|codemode>` to control tool presentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum ToolMode {
    /// Direct LLM tool invocation with minimal tool definitions and progressive CLI discovery.
    #[default]
    Direct,
    /// OpenCode native Code Mode with structured JSON outputs and semantic operations where applicable.
    Codemode,
}

/// Hard upper bound for each internal protocol capture stream.
const MAX_CAPTURE_BYTES: usize = 1024 * 1024;

/// Default maximum time allowed for a child command, including output capture.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(300);

/// Maximum timeout accepted by the command-server CLIs.
pub const MAX_TIMEOUT_SECONDS: u64 = 1800;

/// Parse a CLI timeout in seconds shared by every command-executing server.
///
/// A timeout must be at least one second and no more than
/// [`MAX_TIMEOUT_SECONDS`]. Keeping this parser in the shared crate prevents
/// the five CLIs from drifting apart.
pub fn parse_timeout_seconds(value: &str) -> Result<u64, String> {
    let seconds = value
        .parse::<u64>()
        .map_err(|_| format!("invalid timeout seconds: {value}"))?;
    if seconds == 0 || seconds > MAX_TIMEOUT_SECONDS {
        return Err(format!(
            "timeout seconds must be between 1 and {MAX_TIMEOUT_SECONDS}"
        ));
    }
    Ok(seconds)
}

/// Canonicalizes an optional request `cwd` to an absolute path
/// (README.md "cmd-mcp" section). A missing `cwd` maps to `None`; a present
/// one must resolve through the filesystem, and an invalid path is rejected
/// with the exact shared error wording so every command-executing server
/// behaves identically.
pub fn canonicalize_cwd(cwd: Option<&str>) -> Result<Option<PathBuf>, String> {
    let Some(cwd) = cwd else {
        return Ok(None);
    };

    Path::new(cwd)
        .canonicalize()
        .map(Some)
        .map_err(|e| format!("Invalid cwd {}: {}", cwd, e))
}

/// Resolves the effective working directory for one request: the request
/// `cwd` when present (canonicalized via [`canonicalize_cwd`], so an
/// unresolvable path is rejected with the shared `Invalid cwd` error), or the
/// canonicalized process current working directory when the request omits
/// `cwd` (README.md "cmd-mcp" section).
pub fn resolve_effective_directory(request_cwd: Option<&str>) -> Result<PathBuf, String> {
    if let Some(canonical) = canonicalize_cwd(request_cwd)? {
        return Ok(canonical);
    }
    let cwd = std::env::current_dir()
        .map_err(|error| format!("failed to read the current working directory: {error}"))?;
    cwd.canonicalize().map_err(|error| {
        format!(
            "failed to canonicalize the current working directory {}: {error}",
            cwd.display()
        )
    })
}

/// Number of in-flight progress messages buffered between stream readers and
/// transport delivery.
///
/// The queue is intentionally bounded and readers never await capacity. When it
/// fills up, newer progress updates are dropped so command output capture keeps
/// moving even if the MCP peer is slow or stalled.
const PROGRESS_CHANNEL_CAPACITY: usize = 8;

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct CmdResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stderr: Vec<String>,
}

impl CmdResult {
    pub fn is_success(&self) -> bool {
        self.error.is_none() && self.status.is_none() && self.exit_code.is_none_or(|code| code == 0)
    }

    pub fn err(error: impl Into<String>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::default()
        }
    }
}

/// Retained compatibility entry point for [`serialize_execution`].
pub fn serialize_result(result: CmdResult) -> String {
    serialize_execution(result)
}

/// Serialize errors and sanitized protocol/attachment results with the same cap.
pub fn serialize_bounded(result: CmdResult) -> String {
    serialize_execution(result)
}

/// Receives serialized progress notifications from a running command.
///
/// `progress` is the numeric update value to report to the client, and `message`
/// is the owned human-readable payload for that update.
///
/// Implementations return a boxed future so callers can `.await` transport I/O
/// without tying the trait to a specific async runtime or lifetime shape.
pub trait ProgressReporter: Send + Sync {
    /// Send one progress notification.
    fn notify_progress<'a>(
        &'a self,
        progress: f64,
        message: String,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

struct McpProgressReporter {
    peer: Peer<RoleServer>,
    token: ProgressToken,
}

impl ProgressReporter for McpProgressReporter {
    fn notify_progress<'a>(
        &'a self,
        progress: f64,
        message: String,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let param =
                ProgressNotificationParam::new(self.token.clone(), progress).with_message(message);
            let _ = self.peer.notify_progress(param).await;
        })
    }
}

fn progress_reporter_with_peer<F>(
    peer: F,
    token: Option<ProgressToken>,
) -> Option<Arc<dyn ProgressReporter>>
where
    F: FnOnce() -> Peer<RoleServer>,
{
    token.map(|token| {
        Arc::new(McpProgressReporter {
            peer: peer(),
            token,
        }) as Arc<dyn ProgressReporter>
    })
}

/// Builds a progress reporter for an MCP peer when a progress token exists.
///
/// Returns `None` when the caller has no client progress token, which disables
/// progress notifications for that request.
pub fn progress_reporter(
    peer: Peer<RoleServer>,
    token: Option<ProgressToken>,
) -> Option<Arc<dyn ProgressReporter>> {
    progress_reporter_with_peer(|| peer, token)
}

/// RAII timer for measuring sub-step durations in MCP tools.
///
/// Logs start/duration to stderr with a per-binary prefix.
/// The prefix identifies which MCP binary produced the log (cargo-mcp, git-mcp, gradlew-mcp).
/// Supports both Drop-based (whole-scope) and explicit `.finish()` (sub-step) patterns.
pub struct CallTimer {
    prefix: &'static str,
    tool: String,
    start: Instant,
    finished: bool,
}

impl CallTimer {
    /// Create a new timer that starts counting immediately.
    /// Prints a `starting` line to stderr.
    pub fn new(prefix: &'static str, tool: &str) -> Self {
        eprintln!("{}: tool={} starting", prefix, tool);
        Self {
            prefix,
            tool: tool.to_string(),
            start: Instant::now(),
            finished: false,
        }
    }

    /// Compatibility constructor for call sites that supply command arguments.
    ///
    /// Caller-provided arguments may contain credentials or private paths, so
    /// they are deliberately neither formatted nor logged.
    pub fn new_with_args(prefix: &'static str, tool: &str, _args: std::fmt::Arguments<'_>) -> Self {
        Self::new(prefix, tool)
    }

    /// Explicitly finish the timer, printing the duration and marking it finished.
    /// Safe to call multiple times — subsequent calls are no-ops.
    /// Drop will also print if `finish` was never called.
    pub fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        eprintln!(
            "{}: tool={} finished in {:.3}s",
            self.prefix,
            self.tool,
            self.start.elapsed().as_secs_f64()
        );
    }
}

impl Drop for CallTimer {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        eprintln!(
            "{}: tool={} finished in {:.3}s",
            self.prefix,
            self.tool,
            self.start.elapsed().as_secs_f64()
        );
    }
}

fn checked_command_deadline(timeout: Duration) -> Result<tokio::time::Instant, String> {
    std::time::Instant::now()
        .checked_add(timeout)
        .map(tokio::time::Instant::from_std)
        .ok_or_else(|| "timeout cannot be represented as a monotonic deadline".to_string())
}

/// A bounded, non-tail capture for commands whose stdout is a protocol rather
/// than human-facing diagnostic output. Unlike [`run_cmd`], this preserves the
/// beginning of stdout and reports overflow explicitly, so callers cannot
/// mistake a valid-looking tail for a valid complete response.
/// The timeout covers child execution and output draining. Tokio's `kill_on_drop`
/// handles cancellation and the explicit timeout path kills and waits for the
/// direct child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedCommandOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
    pub stdout_overflow: bool,
    pub stderr_overflow: bool,
}

async fn read_bounded_bytes<R>(mut reader: R, max_bytes: usize) -> (Vec<u8>, bool)
where
    R: AsyncRead + Unpin,
{
    let mut bytes = Vec::new();
    let mut overflow = false;
    let mut buffer = [0u8; 8192];
    loop {
        let count = match reader.read(&mut buffer).await {
            Ok(count) => count,
            Err(_) => {
                // Treat a reader failure as overflow/incomplete protocol data;
                // callers using the exact-capture API must not accept a
                // possibly valid-looking prefix.
                overflow = true;
                break;
            }
        };
        if count == 0 {
            break;
        }
        let remaining = max_bytes.saturating_sub(bytes.len());
        if count <= remaining {
            bytes.extend_from_slice(&buffer[..count]);
        } else {
            bytes.extend_from_slice(&buffer[..remaining]);
            overflow = true;
        }
    }
    (bytes, overflow)
}

async fn stop_reader_tasks(
    stdout_task: &mut tokio::task::JoinHandle<(Vec<u8>, bool)>,
    stderr_task: &mut tokio::task::JoinHandle<(Vec<u8>, bool)>,
) {
    stdout_task.abort();
    stderr_task.abort();
    let _ = stdout_task.await;
    let _ = stderr_task.await;
}

/// Shared bounded-capture implementation for [`run_cmd_bounded`] and
/// [`run_cmd_bounded_with_stdin`]. When `stdin_bytes` is `Some`, the payload
/// is fed to the child on a piped stdin; the wall-clock deadline covers the
/// stdin write as well as execution and draining, so a child that never
/// drains stdin is killed and reaped exactly like a child that never exits.
/// The `stdin_bytes` slice itself must already be bounded by the caller (the
/// shared ceiling applies to captured output, not to the caller-supplied
/// input).
async fn run_bounded_capture(
    cmd: &mut Command,
    tool_name: &str,
    timeout: std::time::Duration,
    max_bytes: usize,
    stdin_bytes: Option<&[u8]>,
) -> Result<BoundedCommandOutput, String> {
    // Keep protocol capture bounded even when a caller supplies an excessive
    // limit. Callers can choose a smaller bound, but cannot disable the hard
    // shared ceiling.
    let max_bytes = max_bytes.min(MAX_CAPTURE_BYTES);
    let deadline = checked_command_deadline(timeout)?;
    cmd.kill_on_drop(true);
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        // Closed stdin: commands that do not require input see immediate EOF
        // and can never consume the MCP transport's stdin in stdio mode.
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to execute {}: {}", tool_name, e))?;
    let mut child_stdin = stdin_bytes.map(|_| child.stdin.take().expect("piped stdin"));
    let stdout = child.stdout.take().map(BufReader::new);
    let stderr = child.stderr.take().map(BufReader::new);
    let mut stdout_task = tokio::spawn(async move {
        match stdout {
            Some(reader) => read_bounded_bytes(reader, max_bytes).await,
            None => (Vec::new(), false),
        }
    });
    let mut stderr_task = tokio::spawn(async move {
        match stderr {
            Some(reader) => read_bounded_bytes(reader, max_bytes).await,
            None => (Vec::new(), false),
        }
    });
    if let (Some(stdin), Some(bytes)) = (child_stdin.as_mut(), stdin_bytes) {
        let fed = tokio::time::timeout_at(deadline, async {
            // A child that exits before reading its input surfaces its own
            // exit status; a broken pipe here must not mask that status.
            let _ = stdin.write_all(bytes).await;
        })
        .await;
        if fed.is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stop_reader_tasks(&mut stdout_task, &mut stderr_task).await;
            return Err(format!(
                "{} timed out while feeding input after {} seconds",
                tool_name,
                timeout.as_secs()
            ));
        }
    }
    // Dropping the child's stdin closes the pipe, delivering EOF to a child
    // that reads until end of input.
    drop(child_stdin);
    let status = match tokio::time::timeout_at(deadline, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => {
            stop_reader_tasks(&mut stdout_task, &mut stderr_task).await;
            return Err(format!("Failed to wait for {}: {}", tool_name, error));
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stop_reader_tasks(&mut stdout_task, &mut stderr_task).await;
            return Err(format!(
                "{} timed out after {} seconds",
                tool_name,
                timeout.as_secs()
            ));
        }
    };

    let joined = tokio::time::timeout_at(deadline, async {
        tokio::join!(&mut stdout_task, &mut stderr_task)
    })
    .await;
    let (stdout, stderr) = match joined {
        Ok((Ok(stdout), Ok(stderr))) => (stdout, stderr),
        Ok(_) => {
            stop_reader_tasks(&mut stdout_task, &mut stderr_task).await;
            return Err(format!("{} output reader failed", tool_name));
        }
        Err(_) => {
            stop_reader_tasks(&mut stdout_task, &mut stderr_task).await;
            return Err(format!("{} timed out while draining output", tool_name));
        }
    };

    Ok(BoundedCommandOutput {
        success: status.success(),
        stdout: String::from_utf8_lossy(&stdout.0).into_owned(),
        stderr: String::from_utf8_lossy(&stderr.0).into_owned(),
        stdout_overflow: stdout.1,
        stderr_overflow: stderr.1,
    })
}

pub async fn run_cmd_bounded(
    cmd: &mut Command,
    tool_name: &str,
    timeout: std::time::Duration,
    max_bytes: usize,
) -> Result<BoundedCommandOutput, String> {
    run_bounded_capture(cmd, tool_name, timeout, max_bytes, None).await
}

/// Bounded-capture variant that feeds a caller-supplied byte payload to the
/// child's stdin before draining output. Used for protocol parsers that must
/// read configuration from a pinned handle (e.g. `git config --file -`)
/// without ever re-opening a mutable path. The payload must be bounded by the
/// caller; the timeout covers feeding, execution, and draining, and the child
/// is killed and reaped on timeout exactly like [`run_cmd_bounded`].
pub async fn run_cmd_bounded_with_stdin(
    cmd: &mut Command,
    tool_name: &str,
    timeout: std::time::Duration,
    max_bytes: usize,
    stdin_bytes: &[u8],
) -> Result<BoundedCommandOutput, String> {
    run_bounded_capture(cmd, tool_name, timeout, max_bytes, Some(stdin_bytes)).await
}

/// Serves an MCP server over Streamable HTTP on the given `host:port`.
///
/// This uses rmcp's [`StreamableHttpService`] mounted on an [axum] router at `/mcp`,
/// following the same pattern as the official rmcp
/// [Streamable HTTP transport documentation](https://docs.rs/rmcp/3.12.0/rmcp/transport/streamable_http_server/index.html).
///
/// - `bind_addr` — The `host:port` to bind the TCP listener to (e.g., `"0.0.0.0:9090"`).
/// - `server_name` — Used for log messages (e.g., `"git_mcp"`).
/// - `factory` — Called once per connecting session to create a fresh server instance.
///   See rmcp's [`LocalSessionManager`] for how sessions are tracked in memory.
///
/// The server shuts down gracefully on Ctrl+C using a [`CancellationToken`](tokio_util::sync::CancellationToken).
/// HTTP requests pass through the shared Host/Origin policy: Host must be
/// `localhost`, the exact case-insensitive `host.docker.internal` alias, or a
/// numeric IP literal, and any Origin header is rejected.
pub async fn serve_http<S, F>(bind_addr: &str, server_name: &str, factory: F) -> anyhow::Result<()>
where
    S: ServerHandler + Send + 'static,
    F: Fn() -> Result<S, std::io::Error> + Send + Sync + 'static,
{
    serve_http_with_shutdown(bind_addr, server_name, factory, async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
}

/// Serves an MCP server over Streamable HTTP with a caller-provided shutdown signal.
///
/// The signal runs before the transport cancellation token is cancelled, allowing
/// callers to stop domain-owned work before HTTP begins draining active requests.
/// The shared router policy accepts only `localhost`, the exact case-insensitive
/// `host.docker.internal` alias, or a numeric-IP Host value, and rejects every
/// request carrying an Origin header. These checks are defense-in-depth, not
/// authentication.
pub async fn serve_http_with_shutdown<S, F, Shutdown>(
    bind_addr: &str,
    server_name: &str,
    factory: F,
    shutdown_signal: Shutdown,
) -> anyhow::Result<()>
where
    S: ServerHandler + Send + 'static,
    F: Fn() -> Result<S, std::io::Error> + Send + Sync + 'static,
    Shutdown: Future<Output = ()> + Send + 'static,
{
    let ct = tokio_util::sync::CancellationToken::new();

    // RMCP's built-in allowed-host set is loopback-only. Keep it disabled so
    // explicit numeric non-loopback and wildcard binds continue to work; the
    // shared Axum middleware below replaces it with the Host/Origin policy
    // before any request reaches the MCP service.
    let config = StreamableHttpServerConfig::default()
        .with_cancellation_token(ct.child_token())
        .disable_allowed_hosts();

    let service =
        StreamableHttpService::new(factory, Arc::new(LocalSessionManager::default()), config);

    let router = apply_request_policy(axum::Router::new().nest_service("/mcp", service));

    let tcp_listener = tokio::net::TcpListener::bind(bind_addr).await?;
    eprintln!("{}: listening on http://{}/mcp", server_name, bind_addr);

    axum::serve(tcp_listener, router)
        .with_graceful_shutdown(async move {
            shutdown_signal.await;
            ct.cancel();
        })
        .await?;

    Ok(())
}
