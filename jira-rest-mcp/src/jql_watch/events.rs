use super::api::{EVENT_NAME, parse_watch_id};
use super::registry::JqlWatchRegistry;
use rmcp::{
    ErrorData,
    model::{CustomNotification, CustomRequest, CustomResult, ErrorCode, ServerNotification},
    service::{Peer, RequestContext, RoleServer},
};
use serde_json::{Value, json};
use std::future::Future;
use watch_support::{
    Error, EventCatalog, EventDescriptor, EventSource, NotificationSink, WatchLease,
};

pub(crate) async fn on_custom_request(
    request: CustomRequest,
    context: RequestContext<RoleServer>,
    watches: JqlWatchRegistry,
) -> Result<CustomResult, ErrorData> {
    let method = request.method.to_string();
    let params = request.params.unwrap_or_else(|| json!({}));
    let request_meta = serde_json::to_value(&context.meta).unwrap_or(Value::Null);
    if !watch_support::supports_events(&params, &request_meta) {
        return Err(to_rmcp_error(Error::method_not_found()));
    }

    match method.as_str() {
        "events/list" => event_catalog()
            .list(&params)
            .map(CustomResult)
            .map_err(to_rmcp_error),
        "events/stream" => stream_events(&params, context, watches).await,
        _ => Err(to_rmcp_error(Error::method_not_found())),
    }
}

pub(crate) fn advertised_extension() -> Value {
    watch_support::advertised_extension()
}

fn event_catalog() -> EventCatalog {
    EventCatalog::new(vec![EventDescriptor::new(
        EVENT_NAME,
        "A Jira issue newly matched a process-owned JQL watch.",
        vec!["push".to_owned()],
        json!({
            "type":"object",
            "properties":{"watch_id":{"type":"string","format":"uuid"}},
            "required":["watch_id"],
            "additionalProperties":false
        }),
        json!({
            "type":"object",
            "properties":{
                "watch_id":{"type":"string","format":"uuid"},
                "issue":{
                    "type":"object",
                    "properties":{
                        "id":{"type":"string","maxLength":64},
                        "key":{"type":"string","maxLength":255},
                        "summary":{"type":"string","maxLength":1024}
                    },
                    "required":["id","key","summary"],
                    "additionalProperties":false
                },
                "matched_at":{"type":"string","format":"date-time"}
            },
            "required":["watch_id","issue","matched_at"],
            "additionalProperties":false
        }),
    )])
}

async fn stream_events(
    params: &Value,
    context: RequestContext<RoleServer>,
    watches: JqlWatchRegistry,
) -> Result<CustomResult, ErrorData> {
    let subscription_id = serde_json::to_value(context.id.clone())
        .map_err(|_| to_rmcp_error(Error::invalid_params("Invalid JSON-RPC request identifier")))?;
    let request_cancellation = context.ct.clone();
    let shutdown = watches.shared_shutdown_token();
    let sink = PeerNotificationSink {
        peer: context.peer.clone(),
    };
    let result = watch_support::stream(
        params,
        &event_catalog(),
        &watches,
        &sink,
        subscription_id,
        &request_cancellation,
        &shutdown,
    )
    .await
    .map_err(to_rmcp_error)?;
    Ok(CustomResult(result))
}

struct PeerNotificationSink {
    peer: Peer<RoleServer>,
}

impl NotificationSink for PeerNotificationSink {
    fn send<'a>(
        &'a self,
        method: &'a str,
        params: Value,
    ) -> impl Future<Output = bool> + Send + 'a {
        send_peer_notification(&self.peer, method, params)
    }
}

async fn send_peer_notification(peer: &Peer<RoleServer>, method: &str, params: Value) -> bool {
    let notification = CustomNotification::new(method.to_owned(), Some(params));
    peer.send_notification(ServerNotification::CustomNotification(notification))
        .await
        .is_ok()
}

impl EventSource for JqlWatchRegistry {
    type Arguments = String;
    type Lease = WatchLease;

    fn parse_arguments(
        &self,
        _event_name: &str,
        arguments: &Value,
    ) -> Result<Self::Arguments, Error> {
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
        parse_watch_id(watch_id)
            .map(|id| id.to_string())
            .map_err(|_| Error::invalid_params("arguments.watch_id must be a UUID"))
    }

    fn acquire(&self, _event_name: &str, watch_id: Self::Arguments) -> Result<Self::Lease, Error> {
        self.acquire_event_stream(&watch_id)
    }
}

fn to_rmcp_error(error: Error) -> ErrorData {
    let (code, message, data) = error.into_parts();
    ErrorData::new(ErrorCode(code), message, data)
}
