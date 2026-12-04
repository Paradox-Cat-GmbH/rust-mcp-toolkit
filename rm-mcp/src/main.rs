mod rm;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    rm::run().await
}
