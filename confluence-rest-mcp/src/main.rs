#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    confluence_rest_mcp::run(true).await
}
