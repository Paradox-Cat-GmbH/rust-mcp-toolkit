#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    android_mcp::serve().await
}
