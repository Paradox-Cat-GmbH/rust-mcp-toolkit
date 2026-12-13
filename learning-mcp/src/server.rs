use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};

#[derive(Clone)]
pub struct LearningServer {
    cli: cmd_mcp::CliWrapper,
    tool_router: ToolRouter<Self>,
}
#[tool_router]
impl LearningServer {
    pub fn new(cli: cmd_mcp::CliWrapper) -> Self {
        Self {
            cli,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "Run the Learning CLI with literal args. Start with args=['--help']; use <command> --help and guide for focused guides. Compare the reported repository with the workspace automatically; matching paths need no confirmation. Save approval remains required."
    )]
    async fn learning_command(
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
#[tool_handler(router = self.tool_router)]
impl ServerHandler for LearningServer {
    fn get_info(&self) -> ServerConfig {
        let mut server_info = Implementation::from_build_env();
        server_info.name = "learning-mcp".into();
        server_info.version = env!("CARGO_PKG_VERSION").into();
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(server_info)
            .with_instructions("Begin with learning_command args=['--help'], then ['guide'] and the relevant focused guide. Compare the reported repository with the canonical workspace automatically; matching paths need no learner/operator confirmation. Real mismatches block local record access/saving. The startup repository is pinned; learning/save approval and Git policy remain client responsibilities.")
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct GuideRequest {
    /// Optional guide section.
    section: Option<String>,
    /// Zero-based Unicode character offset.
    offset: Option<usize>,
    /// Characters per page, 1..2000.
    limit: Option<usize>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct DateRequest {
    /// Reference date in YYYY-MM-DD format.
    as_of: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct TopicsRequest {
    /// Exact discovered subject ID.
    subject_id: String,
    /// Reference date in YYYY-MM-DD format.
    as_of: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ValidateRequest {
    /// Repair generated sections only when approved.
    repair: Option<bool>,
    /// Reference date in YYYY-MM-DD format.
    as_of: Option<String>,
}

#[derive(Clone)]
pub struct LearningCodemodeServer {
    cli: cmd_mcp::CliWrapper,
}

impl LearningCodemodeServer {
    pub fn new(cli: cmd_mcp::CliWrapper) -> Self {
        Self { cli }
    }

    async fn run(
        &self,
        args: Vec<String>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        self.cli
            .run_domain_json_cancellable(
                &args,
                cmd_mcp::progress_reporter(ctx.peer.clone(), ctx.meta.get_progress_token()),
                ctx.ct.clone(),
            )
            .await
    }
}

fn optional_arg(args: &mut Vec<String>, flag: &str, value: Option<impl ToString>) {
    if let Some(value) = value {
        args.extend([flag.to_owned(), value.to_string()]);
    }
}

#[tool_router(server_handler)]
impl LearningCodemodeServer {
    /// Concise guidance index or a focused guide. Returns JSON {schema_version, instructions, sections, issues, repository} for the index, or {schema_version, section, instructions, offset, total_chars, next_offset, issues, repository} for a page; invalid requests return {issues, repository}.
    #[tool]
    async fn learning_guide(
        &self,
        Parameters(r): Parameters<GuideRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        let mut args = vec!["guide".into()];
        optional_arg(&mut args, "--section", r.section);
        optional_arg(&mut args, "--offset", r.offset);
        optional_arg(&mut args, "--limit", r.limit);
        self.run(args, ctx).await
    }
    /// List compact subject summaries. Returns JSON {data: {subjects: [...]}, issues, repository}, or {issues, repository} on failure.
    #[tool]
    async fn learning_list_subjects(
        &self,
        Parameters(r): Parameters<DateRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        let mut args = vec!["list-subjects".into()];
        optional_arg(&mut args, "--as-of", r.as_of);
        self.run(args, ctx).await
    }
    /// List objectives and evidence for a subject. Returns JSON {data: {subject, topics: [...]}, issues, repository}, or {issues, repository} on failure.
    #[tool]
    async fn learning_list_topics(
        &self,
        Parameters(r): Parameters<TopicsRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        let mut args = vec!["list-topics".into(), "--subject-id".into(), r.subject_id];
        optional_arg(&mut args, "--as-of", r.as_of);
        self.run(args, ctx).await
    }
    /// List due review candidates. Returns JSON {data: {reviews: [...]}, issues, repository}, or {issues, repository} on failure.
    #[tool]
    async fn learning_due_reviews(
        &self,
        Parameters(r): Parameters<DateRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        let mut args = vec!["due-reviews".into()];
        optional_arg(&mut args, "--as-of", r.as_of);
        self.run(args, ctx).await
    }
    /// Validate learning records, optionally repairing generated sections. Returns JSON {valid, repaired, changed_paths?, pending_paths?, issues, summary?, repository}; invalid dates return {issues, repository}.
    #[tool]
    async fn learning_validate(
        &self,
        Parameters(r): Parameters<ValidateRequest>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> String {
        let mut args = vec!["validate".into()];
        if r.repair.unwrap_or(false) {
            args.push("--repair".into());
        }
        optional_arg(&mut args, "--as-of", r.as_of);
        self.run(args, ctx).await
    }
}
