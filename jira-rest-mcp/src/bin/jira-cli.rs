#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    jira_rest_mcp::run(false).await
}
