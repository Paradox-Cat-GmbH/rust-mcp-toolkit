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
