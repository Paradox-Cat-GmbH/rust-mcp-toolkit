use anyhow::Context;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use std::{net::SocketAddr, sync::Arc};
use tokio_util::sync::CancellationToken;

use crate::server::HerdrServer;

pub fn validate_bind(value: &str) -> anyhow::Result<SocketAddr> {
    value.parse::<SocketAddr>().map_err(|error| {
        anyhow::anyhow!("HTTP bind address must be a numeric socket address: {error}")
    })
}

pub async fn serve_http(bind: SocketAddr, server: HerdrServer) -> anyhow::Result<()> {
    let cancellation = CancellationToken::new();
    // RMCP's allowed-host set is loopback-only; the shared router policy below
    // replaces it with the shared Host/Origin checks while preserving numeric binds.
    let config = StreamableHttpServerConfig::default()
        .with_cancellation_token(cancellation.child_token())
        .disable_allowed_hosts();
    let service = StreamableHttpService::new(
        move || Ok::<_, std::io::Error>(server.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    // Keep explicit numeric non-loopback/wildcard binds available while
    // applying the same strict Host/Origin checks as other shared transports.
    let router = cmd_mcp::apply_request_policy(axum::Router::new().nest_service("/mcp", service));
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("failed to bind HTTP listener at {bind}"))?;
    eprintln!(
        "herdr_mcp: listening on http://{}/mcp",
        listener.local_addr()?
    );
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            cancellation.cancel();
        })
        .await?;
    Ok(())
}
