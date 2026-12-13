use clap::Parser;
use rmcp::{ServiceExt, handler::server::wrapper::Parameters, tool, transport::stdio};

#[derive(Parser)]
#[command(
    name = "spec-mcp",
    about = "MCP wrapper for spec-cli; begin with spec_command args=['--help']"
)]
struct Cli {
    /// Tool interface: direct exposes spec_command; codemode exposes typed semantic tools.
    #[arg(long = "tool-mode", value_enum, default_value_t = cmd_mcp::ToolMode::Direct)]
    tool_mode: cmd_mcp::ToolMode,
    /// Numeric loopback HTTP bind; defaults to stdio.
    #[arg(long, value_name = "HOST:PORT", default_missing_value = "127.0.0.1:8080", num_args = 0..=1)]
    bind: Option<String>,
    /// Immutable repository authorization identities.
    #[arg(long)]
    allow_repo: Vec<String>,
    #[arg(long, default_value_t = cmd_mcp::COMMAND_TIMEOUT.as_secs(), value_parser = cmd_mcp::parse_timeout_seconds)]
    timeout_seconds: u64,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct CwdRequest {
    /// Repository directory; invalid directories never fall back.
    cwd: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct CapabilityRequest {
    /// Exact capability code.
    capability_code: String,
    /// Repository directory; invalid directories never fall back.
    cwd: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct RequirementRequest {
    /// Exact unambiguous requirement code.
    requirement_code: String,
    /// Repository directory; invalid directories never fall back.
    cwd: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct MilestoneRequest {
    /// Exact milestone ID.
    milestone_id: String,
    /// Repository directory; invalid directories never fall back.
    cwd: Option<String>,
}

#[derive(Clone)]
struct CodemodeServer {
    cli: cmd_mcp::CliWrapper,
}

impl CodemodeServer {
    async fn run(
        &self,
        mut args: Vec<String>,
        cwd: Option<String>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        if let Some(cwd) = cwd {
            args.extend(["--cwd".into(), cwd]);
        }
        self.cli
            .run_domain_json_cancellable(
                &args,
                cmd_mcp::progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token()),
                ctx.ct.clone(),
            )
            .await
    }
}

#[rmcp::tool_router(server_handler)]
impl CodemodeServer {
    /// Complete specification authoring and validation guide. Returns JSON {version, instruction, capability_example, evidence_example, validation_contract}.
    #[tool]
    async fn spec_auth(&self, ctx: rmcp::service::RequestContext<rmcp::RoleServer>) -> String {
        self.run(vec!["spec-auth".into()], None, ctx).await
    }
    /// Complete optional task authoring guide. Returns JSON {version, instruction, roadmap_example}.
    #[tool]
    async fn task_auth(&self, ctx: rmcp::service::RequestContext<rmcp::RoleServer>) -> String {
        self.run(vec!["task-auth".into()], None, ctx).await
    }
    /// On-demand audit procedure; only invoke when explicitly requested. Returns JSON {version, instruction}.
    #[tool]
    async fn reconcile(&self, ctx: rmcp::service::RequestContext<rmcp::RoleServer>) -> String {
        self.run(vec!["reconcile".into()], None, ctx).await
    }
    /// List capabilities and coverage. Returns JSON {capabilities: [{code, ...}], totals}, or {issues} on failure.
    #[tool]
    async fn list_capabilities(
        &self,
        Parameters(r): Parameters<CwdRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.run(vec!["list-capabilities".into()], r.cwd, ctx).await
    }
    /// List requirements for a capability. Returns JSON {capability, requirements: [{id, ...}]}, or {issues} on failure.
    #[tool]
    async fn list_requirements(
        &self,
        Parameters(r): Parameters<CapabilityRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.run(
            vec![
                "list-requirements".into(),
                "--capability-code".into(),
                r.capability_code,
            ],
            r.cwd,
            ctx,
        )
        .await
    }
    /// List direct scenario evidence for a requirement. Returns JSON {capability, requirement, scenarios: [...]}, or {issues} on failure.
    #[tool]
    async fn list_scenarios(
        &self,
        Parameters(r): Parameters<RequirementRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.run(
            vec![
                "list-scenarios".into(),
                "--requirement-code".into(),
                r.requirement_code,
            ],
            r.cwd,
            ctx,
        )
        .await
    }
    /// List roadmap milestones. Returns JSON {path, milestones: [{milestone_id, title, anchor, task_count, completed_task_count}]}, or {issues} on failure.
    #[tool]
    async fn list_milestones(
        &self,
        Parameters(r): Parameters<CwdRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.run(vec!["list-milestones".into()], r.cwd, ctx).await
    }
    /// List tasks for a milestone. Returns JSON {path, milestone, tasks: [...]}, or {issues} on failure.
    #[tool]
    async fn list_tasks(
        &self,
        Parameters(r): Parameters<MilestoneRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.run(
            vec!["list-tasks".into(), "--milestone-id".into(), r.milestone_id],
            r.cwd,
            ctx,
        )
        .await
    }
    /// Find unblocked unfinished tasks. Returns JSON {tasks: [...], instruction, reason?}, or {issues} on failure.
    #[tool]
    async fn next_task(
        &self,
        Parameters(r): Parameters<CwdRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.run(vec!["next-task".into()], r.cwd, ctx).await
    }
    /// Validate specifications and repair generated surfaces. Returns JSON {valid, repaired, failure, issues, totals}, including on validation failure.
    #[tool]
    async fn validate(
        &self,
        Parameters(r): Parameters<CwdRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.run(vec!["validate".into()], r.cwd, ctx).await
    }
    /// Establish the repository activation marker. Returns JSON {path, changed, activation_marker, instruction}, or {issues} on failure.
    #[tool]
    async fn setup(
        &self,
        Parameters(r): Parameters<CwdRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.run(vec!["setup".into()], r.cwd, ctx).await
    }
}
#[derive(Clone)]
struct Server {
    cli: cmd_mcp::CliWrapper,
}
#[rmcp::tool_router(server_handler)]
impl Server {
    #[tool(
        description = "Run the Spec CLI with literal args. Start with args=['--help']; run spec-auth or task-auth for complete guides, and reconcile only when explicitly requested by the user. Startup authorization is pinned. Validate repairs generated surfaces; setup writes only activation."
    )]
    async fn spec_command(
        &self,
        Parameters(request): Parameters<cmd_mcp::CliCommandRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.cli
            .run_cancellable(
                &request.args,
                cmd_mcp::progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token()),
                ctx.ct.clone(),
            )
            .await
    }
}
#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if let Some(bind) = &cli.bind {
        let address: std::net::SocketAddr = bind
            .parse()
            .map_err(|_| anyhow::anyhow!("HTTP bind address must be numeric: {bind}"))?;
        anyhow::ensure!(
            address.ip().is_loopback(),
            "refusing to expose spec-mcp over non-loopback HTTP bind address {bind}"
        );
    }
    let allowed =
        git_support::normalize_allowed_repos(cli.allow_repo).map_err(anyhow::Error::msg)?;
    let args = allowed
        .into_iter()
        .flat_map(|identity| ["--allow-repo".to_owned(), identity.to_string()])
        .collect();
    let wrapper = cmd_mcp::CliWrapper::new(
        "spec-cli",
        args,
        vec!["--bind", "--allow-repo", "--timeout-seconds", "--tool-mode"],
        std::time::Duration::from_secs(cli.timeout_seconds),
        "spec-mcp",
    )?;
    let wrapper = if cli.tool_mode == cmd_mcp::ToolMode::Codemode {
        wrapper.with_json_output()
    } else {
        wrapper
    };
    wrapper.check_configuration().await?;
    match (cli.tool_mode, cli.bind) {
        (cmd_mcp::ToolMode::Direct, Some(bind)) => {
            cmd_mcp::serve_http(&bind, "spec_mcp", move || {
                Ok(Server {
                    cli: wrapper.clone(),
                })
            })
            .await?
        }
        (cmd_mcp::ToolMode::Codemode, Some(bind)) => {
            cmd_mcp::serve_http(&bind, "spec_mcp", move || {
                Ok(CodemodeServer {
                    cli: wrapper.clone(),
                })
            })
            .await?
        }
        (cmd_mcp::ToolMode::Direct, None) => {
            Server { cli: wrapper }
                .serve(stdio())
                .await?
                .waiting()
                .await?;
        }
        (cmd_mcp::ToolMode::Codemode, None) => {
            CodemodeServer { cli: wrapper }
                .serve(stdio())
                .await?
                .waiting()
                .await?;
        }
    }
    Ok(())
}
