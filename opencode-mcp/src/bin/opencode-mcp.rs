#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    opencode_mcp::run_mcp().await
}
