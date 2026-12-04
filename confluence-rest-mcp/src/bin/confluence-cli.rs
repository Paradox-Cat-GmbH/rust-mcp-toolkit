#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    confluence_rest_mcp::run(false).await
}
