mod ffmpeg;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    ffmpeg::run().await
}
