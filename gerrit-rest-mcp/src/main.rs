#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    gerrit_rest_mcp::run(true).await
}
