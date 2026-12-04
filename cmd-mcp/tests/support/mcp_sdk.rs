use crate::mcp_sdk as rmcp;
use rmcp::{
    service::{RoleClient, RunningService, ServiceExt},
    transport::TokioChildProcess,
};
use tokio::process::Command;

pub(crate) async fn stdio<H: rmcp::ClientHandler>(
    mut command: Command,
    handler: H,
) -> anyhow::Result<RunningService<RoleClient, H>> {
    command.kill_on_drop(true);
    Ok(handler.serve(TokioChildProcess::new(command)?).await?)
}
