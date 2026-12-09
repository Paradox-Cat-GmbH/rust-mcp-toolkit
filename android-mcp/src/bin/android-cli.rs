#[tokio::main(flavor = "current_thread")]
async fn main() {
    std::process::exit(android_mcp::native().await);
}
