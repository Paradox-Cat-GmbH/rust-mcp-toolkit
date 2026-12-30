//! Shared MCP transport bootstrap and generic CLI/REST server handlers.

use crate::{
    CliCommandRequest, CliWrapper, RestToolRegistry, ToolMode, apply_request_policy,
    progress_reporter,
};
use rmcp::{
    ErrorData, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::{RequestContext, RoleServer},
    transport::{
        stdio,
        streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        },
    },
};
use serde_json::Value;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

/// Standardized `--bind` and `--tool-mode` startup flags shared across HTTP-capable servers.
#[derive(Clone, Debug, clap::Args)]
pub struct ServerTransportArgs {
    /// Serve Streamable HTTP at /mcp instead of stdio.
    #[arg(long, value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    pub bind: Option<String>,
    /// Tool interface: direct uses compact CLI/text output; codemode emits structured JSON.
    #[arg(long = "tool-mode", value_enum, default_value_t = ToolMode::Direct)]
    pub tool_mode: ToolMode,
}

/// Loopback bind restriction enforced before starting Streamable HTTP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopbackPolicy {
    Always,
    When(bool),
    Any,
}

/// Validate an optional `--bind` address against the server's loopback policy.
pub fn validate_bind(
    bind: Option<&str>,
    policy: LoopbackPolicy,
    server_name: &str,
) -> anyhow::Result<()> {
    let Some(bind) = bind else {
        return Ok(());
    };
    let require_loopback = match policy {
        LoopbackPolicy::Always => true,
        LoopbackPolicy::When(flag) => flag,
        LoopbackPolicy::Any => false,
    };
    if !require_loopback {
        return Ok(());
    }
    let address: SocketAddr = bind.parse().map_err(|error| {
        anyhow::anyhow!(
            "HTTP bind address must be numeric (numeric loopback address required): {error}"
        )
    })?;
    anyhow::ensure!(
        address.ip().is_loopback(),
        "refusing to expose {server_name} over non-loopback HTTP bind address {bind} ({server_name} HTTP is loopback-only)"
    );
    Ok(())
}

/// Serve a cloneable MCP `ServerHandler` over Streamable HTTP (`--bind`) or stdio.
pub async fn serve_mcp<S>(
    bind: Option<String>,
    server_name: &'static str,
    server: S,
) -> anyhow::Result<()>
where
    S: ServerHandler + Clone + Send + 'static,
{
    if let Some(bind) = bind {
        serve_http(&bind, server_name, move || Ok(server.clone())).await?;
    } else {
        server.serve(stdio()).await?.waiting().await?;
    }
    Ok(())
}

/// Serves an MCP server over Streamable HTTP on the given `host:port`.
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

fn server_config(name: &'static str, version: &'static str) -> ServerConfig {
    let mut info = Implementation::from_build_env();
    info.name = name.into();
    info.version = version.into();
    ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(info)
}

/// Generic single-tool MCP server wrapping a pinned [`CliWrapper`].
#[derive(Clone)]
pub struct DirectCliServer {
    name: &'static str,
    version: &'static str,
    instructions: Option<&'static str>,
    tool: Tool,
    cli: CliWrapper,
    mode: Option<ToolMode>,
}

impl DirectCliServer {
    pub fn new(
        server_name: &'static str,
        server_version: &'static str,
        tool_name: &'static str,
        description: &'static str,
        cli: CliWrapper,
    ) -> Self {
        let tool = Tool::new(
            tool_name,
            description,
            rmcp::handler::server::tool::schema_for_type::<CliCommandRequest>(),
        );
        Self {
            name: server_name,
            version: server_version,
            instructions: None,
            tool,
            cli,
            mode: None,
        }
    }

    /// Attach server-level MCP initialization instructions.
    pub fn with_instructions(mut self, instructions: &'static str) -> Self {
        self.instructions = Some(instructions);
        self
    }

    /// Format command results using `mode` (for native-tool wrappers that expose
    /// the same command tool in both direct and codemode).
    pub fn with_mode(mut self, mode: ToolMode) -> Self {
        self.mode = Some(mode);
        self
    }
}

impl ServerHandler for DirectCliServer {
    fn get_info(&self) -> ServerConfig {
        let config = server_config(self.name, self.version);
        match self.instructions {
            Some(instructions) => config.with_instructions(instructions),
            None => config,
        }
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        (name == self.tool.name.as_ref()).then(|| self.tool.clone())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(vec![self.tool.clone()]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if request.name.as_ref() != self.tool.name.as_ref() {
            return Err(ErrorData::invalid_params("Unknown tool", None));
        }
        let parsed: CliCommandRequest =
            serde_json::from_value(Value::Object(request.arguments.unwrap_or_default()))
                .map_err(|error| ErrorData::invalid_params(error.to_string(), None))?;
        let progress = progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token());
        let text = match self.mode {
            Some(mode) => {
                self.cli
                    .run_cancellable_for_mode(mode, &parsed.args, progress, ctx.ct.clone())
                    .await
            }
            None => {
                self.cli
                    .run_cancellable(&parsed.args, progress, ctx.ct.clone())
                    .await
            }
        };
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into())
    }
}

/// Generic Code Mode MCP server for dynamic read-only REST endpoint registries.
#[derive(Clone)]
pub struct RestCodemodeServer {
    name: &'static str,
    version: &'static str,
    cli: CliWrapper,
    tools: RestToolRegistry,
    pass_path_params: bool,
    generic_arg_error: bool,
}

impl RestCodemodeServer {
    pub fn new(
        server_name: &'static str,
        server_version: &'static str,
        cli: CliWrapper,
        tools: RestToolRegistry,
        pass_path_params: bool,
    ) -> Self {
        Self {
            name: server_name,
            version: server_version,
            cli,
            tools,
            pass_path_params,
            generic_arg_error: false,
        }
    }

    /// Return `"Invalid tool arguments"` instead of detailed parameter error text.
    pub fn with_generic_arg_error(mut self) -> Self {
        self.generic_arg_error = true;
        self
    }
}

impl ServerHandler for RestCodemodeServer {
    fn get_info(&self) -> ServerConfig {
        server_config(self.name, self.version)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.get_tool(name)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.list_tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.as_ref();
        if !self.tools.contains(name) {
            return Err(ErrorData::invalid_params("Unknown tool", None));
        }
        let (entry, resolved) = self
            .tools
            .resolve_call(name, request.arguments.as_ref())
            .map_err(|message| {
                ErrorData::invalid_params(
                    if self.generic_arg_error {
                        "Invalid tool arguments".into()
                    } else {
                        message
                    },
                    None,
                )
            })?;
        let mut args = if self.pass_path_params {
            let mut args = vec!["get".into(), format!("--path={}", entry.path_template)];
            args.extend(
                resolved
                    .path_params
                    .into_iter()
                    .map(|(k, v)| format!("--path-parameter={k}={v}")),
            );
            args
        } else {
            vec!["get".into(), format!("--path={}", resolved.path)]
        };
        args.extend(
            resolved
                .query
                .into_iter()
                .map(|(k, v)| format!("--query={k}={v}")),
        );
        let text = self
            .cli
            .run_domain_json_cancellable(
                &args,
                progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token()),
                ctx.ct.clone(),
            )
            .await;
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into())
    }
}

/// Specification for a standard loopback-only REST CLI-backed MCP daemon.
pub struct RestDaemonSpec<'a> {
    pub transport: ServerTransportArgs,
    pub server_name: &'static str,
    pub server_version: &'static str,
    pub cli_binary: &'static str,
    pub tool_name: &'static str,
    pub tool_description: &'static str,
    pub site_flag: &'static str,
    pub site: Option<&'a str>,
    pub ca_flag: &'static str,
    pub ca_cert: Option<&'a str>,
    pub timeout_seconds: u64,
    pub pass_path_params: bool,
    pub generic_arg_error: bool,
}

/// Validate bind policy, pin startup flags onto `CliWrapper`, run `check-config`,
/// and serve either direct or REST Code Mode over stdio or loopback HTTP.
pub async fn serve_rest_daemon(
    spec: RestDaemonSpec<'_>,
    codemode_tools: impl FnOnce() -> anyhow::Result<RestToolRegistry>,
) -> anyhow::Result<()> {
    validate_bind(
        spec.transport.bind.as_deref(),
        LoopbackPolicy::Always,
        spec.server_name,
    )?;
    let mut args = vec!["--timeout-seconds".into(), spec.timeout_seconds.to_string()];
    for (flag, value) in [(spec.site_flag, spec.site), (spec.ca_flag, spec.ca_cert)] {
        if let Some(value) = value {
            args.extend([flag.into(), value.to_owned()]);
        }
    }
    let mut cli = CliWrapper::new(
        spec.cli_binary,
        args,
        vec![
            "--bind",
            spec.site_flag,
            spec.ca_flag,
            "--timeout-seconds",
            "--tool-mode",
        ],
        std::time::Duration::from_secs(spec.timeout_seconds) + crate::COMMAND_TIMEOUT,
        spec.server_name,
    )?
    .with_ca(spec.ca_flag, spec.ca_cert)?;
    if spec.transport.tool_mode == ToolMode::Codemode {
        cli = cli.with_json_output();
    }
    cli.check_configuration().await?;
    serve_cli_or_rest_codemode(
        spec.transport,
        spec.server_name,
        spec.server_version,
        spec.tool_name,
        spec.tool_description,
        cli,
        codemode_tools,
        spec.pass_path_params,
        spec.generic_arg_error,
    )
    .await
}

/// Serve either a direct single-tool CLI adapter or a dynamic REST Code Mode server.
#[allow(
    clippy::too_many_arguments,
    reason = "shared bootstrap bundles server identity, transport, CLI wrapper, and registry factory"
)]
pub async fn serve_cli_or_rest_codemode(
    transport: ServerTransportArgs,
    server_name: &'static str,
    server_version: &'static str,
    tool_name: &'static str,
    tool_description: &'static str,
    cli: CliWrapper,
    codemode_tools: impl FnOnce() -> anyhow::Result<RestToolRegistry>,
    pass_path_params: bool,
    generic_arg_error: bool,
) -> anyhow::Result<()> {
    match transport.tool_mode {
        ToolMode::Direct => {
            let server = DirectCliServer::new(
                server_name,
                server_version,
                tool_name,
                tool_description,
                cli,
            );
            serve_mcp(transport.bind, server_name, server).await
        }
        ToolMode::Codemode => {
            let mut server = RestCodemodeServer::new(
                server_name,
                server_version,
                cli,
                codemode_tools()?,
                pass_path_params,
            );
            if generic_arg_error {
                server = server.with_generic_arg_error();
            }
            serve_mcp(transport.bind, server_name, server).await
        }
    }
}
