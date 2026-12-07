#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    sonarqube_rest_mcp::run(false).await
}
