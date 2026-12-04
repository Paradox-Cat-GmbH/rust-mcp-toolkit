#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    gerrit_rest_mcp::run(false).await
}
