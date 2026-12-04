use crate::merge_watch::MergeWatchRegistry;
use cmd_mcp::{ProgressReporter, apply_request_policy};
use rmcp::{
    model::ClientNotification,
    model::{ProgressNotificationParam, ProgressToken},
    service::Peer,
    service::{RoleServer, RxJsonRpcMessage, TxJsonRpcMessage},
    transport::Transport,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use std::{future::Future, pin::Pin, sync::Arc};
use tokio_util::sync::CancellationToken;

struct McpProgressReporter {
    peer: Peer<RoleServer>,
    token: ProgressToken,
}

/// Interrupt process-wide event streams as stdio reaches exit or EOF, before
/// the RMCP service waits for its in-flight request handlers.
pub(super) struct ShutdownOnExit<T> {
    inner: T,
    watches: MergeWatchRegistry,
}

pub(super) fn shutdown_on_exit<T>(inner: T, watches: MergeWatchRegistry) -> ShutdownOnExit<T> {
    ShutdownOnExit { inner, watches }
}

impl<T> Transport<RoleServer> for ShutdownOnExit<T>
where
    T: Transport<RoleServer>,
{
    type Error = T::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleServer>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.inner.send(item)
    }

    fn receive(&mut self) -> impl Future<Output = Option<RxJsonRpcMessage<RoleServer>>> + Send {
        let inner = &mut self.inner;
        let watches = self.watches.clone();
        async move {
            let Some(message) = inner.receive().await else {
                watches.begin_shutdown();
                return None;
            };
            if let RxJsonRpcMessage::<RoleServer>::Notification(notification) = &message
                && let ClientNotification::CustomNotification(custom) = &notification.notification
                && custom.method == "notifications/exit"
            {
                watches.begin_shutdown();
            }
            Some(message)
        }
    }

    fn close(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send {
        self.inner.close()
    }
}

impl ProgressReporter for McpProgressReporter {
    fn notify_progress<'a>(
        &'a self,
        progress: f64,
        message: String,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let notification =
                ProgressNotificationParam::new(self.token.clone(), progress).with_message(message);
            let _ = self.peer.notify_progress(notification).await;
        })
    }
}

pub(super) fn progress_reporter(
    peer: Peer<RoleServer>,
    token: Option<ProgressToken>,
) -> Option<Arc<dyn ProgressReporter>> {
    token.map(|token| Arc::new(McpProgressReporter { peer, token }) as _)
}

pub(super) async fn serve_http(
    bind_addr: &str,
    server_name: &str,
    server: super::GitHubServer,
    watches: MergeWatchRegistry,
) -> anyhow::Result<()> {
    let cancellation = CancellationToken::new();
    let config = StreamableHttpServerConfig::default()
        .with_cancellation_token(cancellation.child_token())
        .disable_allowed_hosts();
    let service = StreamableHttpService::new(
        move || Ok::<_, std::io::Error>(server.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let router = apply_request_policy(axum::Router::new().nest_service("/mcp", service));
    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    eprintln!("{server_name}: listening on http://{bind_addr}/mcp");
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            watches.begin_shutdown();
            cancellation.cancel();
        })
        .await?;
    Ok(())
}
