#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    zuul_rest_mcp::run(false).await
}
