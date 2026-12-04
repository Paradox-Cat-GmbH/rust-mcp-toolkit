use crate::jql_watch::JqlWatchRegistry;
use rmcp::{
    model::ClientNotification,
    service::{RoleServer, RxJsonRpcMessage, TxJsonRpcMessage},
    transport::Transport,
};
use std::future::Future;

/// Cancel process-owned watch jobs before the stdio service drains long-lived
/// Events requests on exit or EOF.
pub(crate) struct ShutdownOnExit<T> {
    inner: T,
    watches: JqlWatchRegistry,
}

pub(crate) fn shutdown_on_exit<T>(inner: T, watches: JqlWatchRegistry) -> ShutdownOnExit<T> {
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
