use clap::Parser;
use cmd_mcp::{
    DirectCliServer, LoopbackPolicy, ServerTransportArgs, ToolMode, serve_mcp, validate_bind,
};
use rmcp::{handler::server::wrapper::Parameters, tool};

#[derive(Parser)]
#[command(
    name = "spec-mcp",
    about = "MCP wrapper for spec-cli; begin with spec_command args=['--help']"
)]
struct Cli {
    #[command(flatten)]
    transport: ServerTransportArgs,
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
#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    validate_bind(
        cli.transport.bind.as_deref(),
        LoopbackPolicy::Always,
        "spec-mcp",
    )?;
    let allowed =
        git_support::normalize_allowed_repos(cli.allow_repo).map_err(anyhow::Error::msg)?;
    let args = allowed
        .into_iter()
        .flat_map(|identity| ["--allow-repo".to_owned(), identity.to_string()])
        .collect();
    let mut wrapper = cmd_mcp::CliWrapper::new(
        "spec-cli",
        args,
        vec!["--bind", "--allow-repo", "--timeout-seconds", "--tool-mode"],
        std::time::Duration::from_secs(cli.timeout_seconds),
        "spec-mcp",
    )?;
    if cli.transport.tool_mode == ToolMode::Codemode {
        wrapper = wrapper.with_json_output();
    }
    wrapper.check_configuration().await?;
    match cli.transport.tool_mode {
        ToolMode::Direct => {
            let server = DirectCliServer::new(
                "spec-mcp",
                env!("CARGO_PKG_VERSION"),
                "spec_command",
                "Run the Spec CLI with literal args. Start with args=['--help']; run spec-auth or task-auth for complete guides, and reconcile only when explicitly requested by the user. Startup authorization is pinned. Validate repairs generated surfaces; setup writes only activation.",
                wrapper,
            );
            serve_mcp(cli.transport.bind, "spec_mcp", server).await
        }
        ToolMode::Codemode => {
            serve_mcp(
                cli.transport.bind,
                "spec_mcp",
                CodemodeServer { cli: wrapper },
            )
            .await
        }
    }
}
