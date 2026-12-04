#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    spec_mcp::run_cli().await
}
