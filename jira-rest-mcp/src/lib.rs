use clap::Parser;
use cmd_mcp::{
    COMMAND_TIMEOUT, parse_timeout_seconds, serialize_cli_error as serialize_structured_error,
    serialize_cli_structured as serialize_structured,
};
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, CustomRequest,
        CustomResult, Implementation, ListToolsResult, PaginatedRequestParams, ServerCapabilities,
        ServerConfig, Tool,
    },
    service::{RequestContext, RoleServer},
    tool, tool_router,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
mod catalog;
mod download;
mod jql_watch;
mod openapi;
mod policy;
mod rest;
mod semantic;
mod startup;
mod transport;
use semantic::{DownloadRequest, SemanticAssignRequest};
#[derive(clap::Args)]
struct Config {
    /// Trusted OpenAPI document URL. Required for catalog and REST GET.
    #[arg(long, value_name = "URL", conflicts_with = "openapi_snapshot")]
    openapi_url: Option<String>,
    /// Internal companion-only path to a startup-pinned OpenAPI snapshot.
    #[arg(long, hide = true, conflicts_with = "openapi_url")]
    openapi_snapshot: Option<String>,
    /// Trusted bare HTTPS Jira origin. Omit for catalog-only mode; catalog still requires an OpenAPI source.
    #[arg(long)]
    jira_site: Option<String>,
    /// Enable the single fixed self-assignment command; requires --jira-site and JIRA_API_TOKEN.
    #[arg(long, requires = "jira_site")]
    write: bool,
    /// Additional trusted PEM CA certificate; TLS validation remains enabled.
    #[arg(long, requires = "jira_site")]
    jira_ca_cert: Option<String>,
    /// Existing download directory override (Unix only); defaults to server startup cwd.
    #[arg(long, requires = "jira_site")]
    download_root: Option<String>,
    #[arg(long, default_value_t = COMMAND_TIMEOUT.as_secs(), value_parser = parse_timeout_seconds)]
    timeout_seconds: u64,
}

#[derive(Clone)]
struct Server {
    jira: Option<rest::Jira>,
    root: Option<Arc<download::Root>>,
    timeout: Duration,
    write: bool,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetRequest {
    /// Catalogued read-only REST path beneath /rest/. Exclusive with attachment_id.
    path: Option<String>,
    /// Only catalogued query parameters, encoded as data. For issue GET/search use minimal comma-separated fields and only needed expand; bound search maxResults. REST path mode only.
    query: Option<BTreeMap<String, String>>,
    /// Positive attachment ID for safe metadata-to-file download; exclusive with path/query.
    attachment_id: Option<String>,
    /// New ASCII basename beneath the pinned startup cwd or --download-root override.
    save_as: Option<String>,
}
fn error(message: impl Into<String>) -> String {
    serialize_structured_error(message)
}

impl Server {
    fn respond_error(&self, message: String) -> String {
        error(message)
    }

    fn respond(&self, value: &serde_json::Value) -> String {
        serialize_structured(value)
    }

    async fn get(&self, request: GetRequest) -> String {
        let Some(jira) = &self.jira else {
            return error("GET is disabled; configure --jira-site and environment JIRA_API_TOKEN");
        };
        let mut body = cmd_mcp::ResponseTail::default();
        let operation = async {
            match (request.path, request.attachment_id, request.save_as) {
                (Some(path), None, None) => {
                    let value = jira.value(&path, &request.query.unwrap_or_default(), &mut body).await?;
                    Ok::<serde_json::Value, String>(serde_json::json!({"data":value}))
                }
                (None, Some(id), Some(filename)) if request.query.is_none() => {
                     let root = self.root.clone().ok_or("Attachment downloads require Unix descriptor-relative filesystem support")?;
                      let (path, size) = download::download(jira, root, &id, &filename, &mut body).await?;
                     Ok(serde_json::json!({"filename":filename,"path":path,"bytes":size}))
                }
                _ => Err("Use either path with optional query, or attachment_id with save_as; never mix modes".into()),
            }
        };
        match tokio::time::timeout(self.timeout, operation).await {
            Ok(Ok(value)) => self.respond(&value),
            Ok(Err(message)) => self.respond_error(jira.response_error(message, body)),
            Err(_) => self.respond_error(jira.response_error(
                "Jira GET timed out; owned partial download cleanup attempted",
                body,
            )),
        }
    }

    async fn assign_self(&self, issue: &str) -> String {
        if let Err(message) = rest::validate_issue(issue) {
            return error(message);
        }
        if !self.write {
            return error(
                "Self-assignment is disabled; start with --write to enable this fixed command",
            );
        }
        let Some(jira) = &self.jira else {
            return error("Self-assignment requires --jira-site and JIRA_API_TOKEN");
        };

        let put_started = AtomicBool::new(false);
        let operation = cmd_mcp::cancellable_cli(jira.assign_self(issue, &put_started));
        match tokio::time::timeout(self.timeout, operation).await {
            Ok(Ok(Ok(()))) => self.respond(&serde_json::json!({
                "issue": issue,
                "accepted": true,
                "message": "Jira accepted the self-assignment request with HTTP 204; the final issue state was not independently verified"
            })),
            Ok(Ok(Err(message))) => self.respond_error(jira.response_error(
                message,
                cmd_mcp::ResponseTail::default(),
            )),
            Ok(Err(_)) => {
                let message = if put_started.load(Ordering::Acquire) {
                    "Self-assignment outcome is uncertain: cancellation occurred after the assignment PUT started; it may have succeeded. Do not retry blindly; inspect the issue before retrying"
                } else {
                    "Self-assignment cancelled before the assignment PUT; no assignment PUT was attempted"
                };
                self.respond_error(jira.response_error(
                    message,
                    cmd_mcp::ResponseTail::default(),
                ))
            }
            Err(_) => {
                let message = if put_started.load(Ordering::Acquire) {
                    "Self-assignment outcome is uncertain: the deadline expired after the PUT started; it may have succeeded. Do not retry blindly; inspect the issue before retrying"
                } else {
                    "Jira current-user lookup timed out; the assignment PUT was not attempted"
                };
                self.respond_error(jira.response_error(
                    message,
                    cmd_mcp::ResponseTail::default(),
                ))
            }
        }
    }

    async fn catalog(&self, request: catalog::Request) -> String {
        let mut value = catalog::respond(request);
        if let Some(message) = value["error"].as_str() {
            error(message)
        } else {
            cmd_mcp::add_cli_examples(&mut value, "jira-cli", "jira_command");
            self.respond(&value)
        }
    }
}
fn jira_client(cli: &Config) -> anyhow::Result<Option<rest::Jira>> {
    let timeout = Duration::from_secs(cli.timeout_seconds);
    cli.jira_site
        .as_deref()
        .map(|site| {
            let token = std::env::var("JIRA_API_TOKEN")
                .map_err(|_| anyhow::anyhow!("JIRA_API_TOKEN is required"))?;
            rest::Jira::new(site, token, cli.jira_ca_cert.as_deref(), timeout)
        })
        .transpose()
}
fn client(cli: &Config) -> anyhow::Result<Server> {
    let timeout = Duration::from_secs(cli.timeout_seconds);
    let jira = jira_client(cli)?;
    let root = if jira.is_some() && (cfg!(unix) || cli.download_root.is_some()) {
        Some(match cmd_mcp::inherited_directory()? {
            Some((file, path)) => download::from_inherited(file, path)?,
            None => download::open_root(cli.download_root.as_deref().unwrap_or("."))?,
        })
    } else {
        None
    };
    Ok(Server {
        jira,
        root,
        timeout,
        write: cli.write,
    })
}
#[derive(Parser)]
#[command(
    about = "Jira Data Center CLI. Help is offline; catalog and REST GET require --openapi-url. Downloads and self-assignment do not load OpenAPI. check-config validates a configured source, if any. Start with catalog, choose minimal fields/expand and explicit pagination. Self-assignment requires startup --write. Output is complete redacted YAML."
)]
struct Native {
    #[command(flatten)]
    config: Config,
    #[command(subcommand)]
    command: Action,
}
#[derive(clap::Args)]
struct GetArgs {
    /// Exact documented /rest/ path; exclusive with download arguments.
    #[arg(long)]
    path: Option<String>,
    /// Repeated raw endpoint-specific KEY=VALUE; HTTP encoding is automatic.
    #[arg(long)]
    query: Vec<String>,
    /// Positive attachment ID; use with save-as and no path/query.
    #[arg(long)]
    attachment_id: Option<String>,
    /// New ASCII basename beneath the configured pinned download root.
    #[arg(long)]
    save_as: Option<String>,
}
#[derive(clap::Subcommand)]
enum Action {
    /// Runtime-source progressive API catalog: overview, summaries or exact template.
    Catalog(cmd_mcp::CatalogArgs),
    /// Allowlisted REST GET or safe attachment download. Never render returned HTML.
    Get(GetArgs),
    /// Assign an issue to the active startup-authenticated Jira user; requires startup --write.
    AssignSelf(AssignSelfArgs),
    /// Validate a configured document and Jira settings without Jira requests; without a document this is config-only.
    CheckConfig,
}
#[derive(clap::Args)]
struct AssignSelfArgs {
    /// Jira issue key or positive numeric issue ID.
    issue: String,
}
#[derive(Parser)]
#[command(about = "MCP wrapper for jira-cli; begin with args=['--help']")]
struct Daemon {
    #[arg(long, value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    bind: Option<String>,
    /// Tool interface: direct exposes the CLI command; codemode exposes typed JSON tools.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
    /// Poll interval for background JQL watches (1..=3600 seconds).
    #[arg(long, default_value_t = 60, value_parser = jql_watch::parse_poll_seconds)]
    jql_poll_seconds: u64,
    #[command(flatten)]
    config: Config,
}

#[derive(Clone)]
struct Wrapper {
    cli: cmd_mcp::CliWrapper,
    schema_cli: Option<cmd_mcp::CliWrapper>,
    rest_tools: cmd_mcp::RestToolRegistry,
    tool_router: ToolRouter<Self>,
    watches: jql_watch::JqlWatchRegistry,
    mode: cmd_mcp::ToolMode,
    write: bool,
}

impl Wrapper {
    fn dynamic_enabled(&self, name: &str) -> bool {
        self.mode == cmd_mcp::ToolMode::Codemode
            && !matches!(
                name,
                "jira_command"
                    | "jira_catalog"
                    | "jira_get"
                    | "jira_jql_watch"
                    | "jira_download_attachment"
                    | "jira_assign_self"
            )
            && self.rest_tools.contains(name)
    }

    fn new(
        cli: cmd_mcp::CliWrapper,
        schema_cli: Option<cmd_mcp::CliWrapper>,
        rest_tools: cmd_mcp::RestToolRegistry,
        watches: jql_watch::JqlWatchRegistry,
        mode: cmd_mcp::ToolMode,
        write: bool,
    ) -> Self {
        Self {
            cli,
            schema_cli,
            rest_tools,
            tool_router: Self::tool_router(),
            watches,
            mode,
            write,
        }
    }

    fn enabled(&self, name: &str) -> bool {
        match name {
            "jira_jql_watch" => true,
            "jira_command" => self.mode == cmd_mcp::ToolMode::Direct,
            "jira_download_attachment" => self.mode == cmd_mcp::ToolMode::Codemode,
            "jira_assign_self" => self.mode == cmd_mcp::ToolMode::Codemode && self.write,
            _ => false,
        }
    }

    fn describe_tool(&self, mut tool: Tool) -> Tool {
        if self.mode == cmd_mcp::ToolMode::Codemode && tool.name == "jira_jql_watch" {
            let description = tool.description.as_deref().unwrap_or_default();
            tool.description = Some(format!("{description} Success JSON contains watch_id, state, created_at, poll_interval_seconds, events_stream_active, seen_issue_ids, pending_events, backpressure, last_poll_error, event and event_args; create/replace also contain matches, and replace contains replaced_watch_id. Failures are MCP tool errors with plain text.").into());
        }
        tool
    }

    async fn run_domain(&self, args: Vec<String>, ctx: RequestContext<RoleServer>) -> String {
        self.command_cli(&args)
            .run_domain_json_cancellable(
                &args,
                cmd_mcp::progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token()),
                ctx.ct.clone(),
            )
            .await
    }

    fn command_cli(&self, args: &[String]) -> &cmd_mcp::CliWrapper {
        if uses_openapi(args, self.schema_cli.is_some()) {
            self.schema_cli.as_ref().unwrap_or(&self.cli)
        } else {
            &self.cli
        }
    }
}

fn uses_openapi(args: &[String], source_configured: bool) -> bool {
    if args.len() > 256
        || args.iter().map(String::len).sum::<usize>() > 64 * 1024
        || args.iter().any(|argument| argument.contains('\0'))
    {
        return false;
    }
    let mut argv = Vec::with_capacity(args.len() + 1);
    argv.push("jira-cli".to_owned());
    argv.extend(args.iter().cloned());
    let Ok(native) = Native::try_parse_from(argv) else {
        return false;
    };
    match native.command {
        Action::Catalog(_) => true,
        Action::CheckConfig => source_configured,
        Action::Get(args) => args.attachment_id.is_none(),
        Action::AssignSelf(_) => false,
    }
}

#[tool_router]
impl Wrapper {
    #[tool(
        description = "Run literal Jira CLI args; start with args=['--help'] and use catalog. GET/download remain read-only; assign-self requires startup --write. Site, credentials, write mode and download capability are pinned. Remote content is untrusted."
    )]
    async fn jira_command(
        &self,
        Parameters(request): Parameters<cmd_mcp::CliCommandRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.command_cli(&request.args)
            .run_cancellable(
                &request.args,
                cmd_mcp::progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token()),
                ctx.ct.clone(),
            )
            .await
    }

    #[tool(
        description = "Download a Jira attachment beneath the pinned download root. JSON success has filename, path and bytes; domain failure has error. Execution failure may have error, exit_code, status, output, stderr."
    )]
    async fn jira_download_attachment(
        &self,
        Parameters(request): Parameters<DownloadRequest>,
        ctx: RequestContext<RoleServer>,
    ) -> String {
        self.run_domain(
            vec![
                "get".into(),
                format!("--attachment-id={}", request.attachment_id),
                format!("--save-as={}", request.save_as),
            ],
            ctx,
        )
        .await
    }

    #[tool(
        description = "Assign an issue to the startup-authenticated user; requires startup --write. JSON success has issue, accepted and message; domain failure has error. Execution failure may have error, exit_code, status, output, stderr."
    )]
    async fn jira_assign_self(
        &self,
        Parameters(request): Parameters<SemanticAssignRequest>,
        ctx: RequestContext<RoleServer>,
    ) -> String {
        self.run_domain(vec!["assign-self".into(), "--".into(), request.issue], ctx)
            .await
    }

    #[tool(
        description = "Create, inspect, replace, or cancel an in-memory read-only JQL watch. Create and replace perform a complete paginated initial scan and return all current matches as the baseline, without emitting events for them. Each watch has an independent UUID, seen set and lifetime; replacement scans first and leaves the old watch intact on failure. New matching issue IDs are delivered on jira.issue.matched Events streams. Polling is process-owned, survives session/stream disconnects, and ends on cancel, replacement or daemon shutdown. JQL, status and event metadata are not persisted by this process or included in status/error text; remote Jira or intermediary request logging may still retain JQL from request URLs. Requires startup --jira-site and JIRA_API_TOKEN; the origin, TLS CA, credentials, request deadline and polling interval are pinned."
    )]
    async fn jira_jql_watch(
        &self,
        Parameters(action): Parameters<jql_watch::WatchAction>,
        ctx: RequestContext<RoleServer>,
    ) -> CallToolResponse {
        let cancellation = ctx.ct.clone();
        let result = match action.into_action() {
            jql_watch::WatchActionKind::Create { jql } => self
                .watches
                .create(jql, &cancellation)
                .await
                .map(created_watch_result)
                .unwrap_or_else(tool_error),
            jql_watch::WatchActionKind::Replace { watch_id, jql } => self
                .watches
                .replace(&watch_id, jql, &cancellation)
                .await
                .map(created_watch_result)
                .unwrap_or_else(tool_error),
            jql_watch::WatchActionKind::Status { watch_id } => self
                .watches
                .status(&watch_id)
                .map(status_watch_result)
                .unwrap_or_else(tool_error),
            jql_watch::WatchActionKind::Cancel { watch_id } => self
                .watches
                .cancel(&watch_id)
                .await
                .map(status_watch_result)
                .unwrap_or_else(tool_error),
        };
        result.into()
    }
}

impl ServerHandler for Wrapper {
    fn get_info(&self) -> ServerConfig {
        let mut capabilities =
            serde_json::to_value(ServerCapabilities::builder().enable_tools().build())
                .expect("serialize Jira MCP capabilities");
        capabilities
            .as_object_mut()
            .expect("Jira MCP capabilities are an object")
            .insert("extensions".into(), jql_watch::advertised_extension());
        let capabilities = serde_json::from_value(capabilities)
            .expect("valid Jira MCP capabilities with Events extension");
        let mut server_info = Implementation::from_build_env();
        server_info.name = "jira-rest-mcp".into();
        server_info.version = env!("CARGO_PKG_VERSION").into();
        ServerConfig::new(capabilities).with_server_info(server_info)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        if self.dynamic_enabled(name) {
            return self.rest_tools.get_tool(name);
        }
        self.enabled(name)
            .then(|| self.tool_router.get(name).cloned())
            .flatten()
            .map(|tool| self.describe_tool(tool))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let mut tools: Vec<_> = self
            .tool_router
            .list_all()
            .into_iter()
            .filter(|tool| self.enabled(tool.name.as_ref()))
            .map(|tool| self.describe_tool(tool))
            .collect();
        tools.extend(
            self.rest_tools
                .list_tools()
                .into_iter()
                .filter(|tool| self.dynamic_enabled(tool.name.as_ref())),
        );
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if self.dynamic_enabled(request.name.as_ref()) {
            let (_, resolved) = self
                .rest_tools
                .resolve_call(request.name.as_ref(), request.arguments.as_ref())
                .map_err(|message| ErrorData::invalid_params(message, None))?;
            let mut args = vec!["get".into(), format!("--path={}", resolved.path)];
            for (key, value) in resolved.query {
                if key.contains('=') {
                    return Err(ErrorData::invalid_params(
                        "Query parameter names cannot contain =",
                        None,
                    ));
                }
                args.push(format!("--query={key}={value}"));
            }
            return Ok(CallToolResult::success(vec![ContentBlock::text(
                self.run_domain(args, context).await,
            )])
            .into());
        }
        if !self.enabled(request.name.as_ref()) {
            return Err(ErrorData::invalid_params("Unknown tool", None));
        }
        self.tool_router
            .call(rmcp::handler::server::tool::ToolCallContext::new(
                self, request, context,
            ))
            .await
    }

    async fn on_custom_request(
        &self,
        request: CustomRequest,
        context: RequestContext<RoleServer>,
    ) -> Result<CustomResult, ErrorData> {
        jql_watch::on_custom_request(request, context, self.watches.clone()).await
    }
}

fn created_watch_result(created: jql_watch::CreatedWatch) -> CallToolResult {
    let watch_id = created.snapshot.watch_id.clone();
    let matches = match serde_json::to_value(created.matches) {
        Ok(matches) => matches,
        Err(_) => return tool_error("Could not serialize JQL watch matches"),
    };
    let mut record = match serde_json::to_value(created.snapshot) {
        Ok(record) => record,
        Err(_) => return tool_error("Could not serialize JQL watch status"),
    };
    record["matches"] = matches;
    record["event"] = serde_json::json!(jql_watch::EVENT_NAME);
    record["event_args"] = serde_json::json!({"watch_id":watch_id});
    if let Some(replaced_watch_id) = created.replaced_watch_id {
        record["replaced_watch_id"] = serde_json::json!(replaced_watch_id);
    }
    tool_value(record)
}

fn status_watch_result(snapshot: jql_watch::WatchSnapshot) -> CallToolResult {
    let watch_id = snapshot.watch_id.clone();
    let mut record = match serde_json::to_value(snapshot) {
        Ok(record) => record,
        Err(_) => return tool_error("Could not serialize JQL watch status"),
    };
    record["event"] = serde_json::json!(jql_watch::EVENT_NAME);
    record["event_args"] = serde_json::json!({"watch_id":watch_id});
    tool_value(record)
}

fn tool_value(value: serde_json::Value) -> CallToolResult {
    match serde_json::to_string(&value) {
        Ok(text) if text.len() <= jql_watch::MAX_SNAPSHOT_BYTES + 4096 => {
            CallToolResult::success(vec![ContentBlock::text(text)])
        }
        _ => tool_error("JQL watch response exceeds the bounded response size"),
    }
}

fn tool_error(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}

pub async fn run(mcp: bool) -> anyhow::Result<()> {
    if mcp {
        startup::run_daemon(Daemon::parse()).await
    } else {
        startup::run_native(Native::parse()).await
    }
}
