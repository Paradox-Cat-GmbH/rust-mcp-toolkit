#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    jira_rest_mcp::run(true).await
}
