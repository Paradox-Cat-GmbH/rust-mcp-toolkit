//! Shared RMCP Events transport glue for watch services.

use crate::{Error, EventCatalog, EventSource, NotificationSink, stream, supports_events};
use rmcp::{
    ErrorData,
    model::{CustomNotification, CustomRequest, CustomResult, ErrorCode, ServerNotification},
    service::{Peer, RequestContext, RoleServer},
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// Route `events/list` and `events/stream` custom MCP requests through `watch-support`.
pub async fn on_rmcp_custom_request<S: EventSource>(
    request: CustomRequest,
    context: RequestContext<RoleServer>,
    catalog: &EventCatalog,
    source: &S,
    shutdown: &CancellationToken,
) -> Result<CustomResult, ErrorData> {
    let params = request.params.unwrap_or_else(|| json!({}));
    let request_meta = serde_json::to_value(&context.meta).unwrap_or(Value::Null);
    if !supports_events(&params, &request_meta) {
        return Err(to_rmcp_error(Error::method_not_found()));
    }

    match request.method.as_ref() {
        "events/list" => catalog
            .list(&params)
            .map(CustomResult)
            .map_err(to_rmcp_error),
        "events/stream" => {
            let subscription_id = serde_json::to_value(context.id.clone()).map_err(|_| {
                to_rmcp_error(Error::invalid_params("Invalid JSON-RPC request identifier"))
            })?;
            let sink = PeerNotificationSink {
                peer: context.peer.clone(),
            };
            stream(
                &params,
                catalog,
                source,
                &sink,
                subscription_id,
                &context.ct,
                shutdown,
            )
            .await
            .map(CustomResult)
            .map_err(to_rmcp_error)
        }
        _ => Err(to_rmcp_error(Error::method_not_found())),
    }
}

/// Extract and validate an exclusive `watch_id` string argument for Events streams.
pub fn parse_watch_id_argument<F, E>(arguments: &Value, validate: F) -> Result<String, Error>
where
    F: FnOnce(&str) -> Result<String, E>,
{
    let object = arguments
        .as_object()
        .ok_or_else(|| Error::invalid_params("arguments must be an object"))?;
    if object.keys().any(|key| key != "watch_id") {
        return Err(Error::invalid_params("Unexpected parameter"));
    }
    let watch_id = object
        .get("watch_id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::invalid_params("arguments.watch_id must be a UUID"))?;
    validate(watch_id).map_err(|_| Error::invalid_params("arguments.watch_id must be a UUID"))
}

pub fn to_rmcp_error(error: Error) -> ErrorData {
    let (code, message, data) = error.into_parts();
    ErrorData::new(ErrorCode(code), message, data)
}

struct PeerNotificationSink {
    peer: Peer<RoleServer>,
}

impl NotificationSink for PeerNotificationSink {
    async fn send(&self, method: &str, params: Value) -> bool {
        let notification = CustomNotification::new(method.to_owned(), Some(params));
        self.peer
            .send_notification(ServerNotification::CustomNotification(notification))
            .await
            .is_ok()
    }
}
