use crate::merge_watch::MergeWatchRegistry;
use rmcp::{
    ErrorData,
    model::{CustomNotification, CustomRequest, CustomResult, ErrorCode, ServerNotification},
    service::{Peer, RequestContext, RoleServer},
};
use serde_json::{Value, json};
use std::future::Future;
use uuid::Uuid;
use watch_support::{
    Error, EventCatalog, EventDescriptor, EventSource, NotificationSink, WatchLease,
};

const EVENT_NAME: &str = "github.pr.merged";

pub(crate) async fn on_custom_request(
    request: CustomRequest,
    context: RequestContext<RoleServer>,
    watches: MergeWatchRegistry,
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

async fn stream_events(
    params: &Value,
    context: RequestContext<RoleServer>,
    watches: MergeWatchRegistry,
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

fn event_catalog() -> EventCatalog {
    EventCatalog::new(vec![EventDescriptor::new(
        EVENT_NAME,
        "A monitored pull request was confirmed merged by a native GitHub read.",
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
                "repo":{"type":"string"},
                "pr_number":{"type":"integer","minimum":1},
                "merged_at":{"type":"string","format":"date-time"},
                "url":{"type":"string","format":"uri"},
                "base_branch":{"type":"string"},
                "head_branch":{"type":"string"},
                "merge_commit":{"type":["string","null"]}
            },
            "required":["watch_id","repo","pr_number","merged_at","url","base_branch","head_branch","merge_commit"],
            "additionalProperties":false
        }),
    )])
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

impl EventSource for MergeWatchRegistry {
    type Arguments = String;
    type Lease = WatchLease;

    fn parse_arguments(
        &self,
        _event_name: &str,
        arguments: &Value,
    ) -> Result<Self::Arguments, Error> {
        parse_watch_id(arguments)
    }

    fn acquire(&self, _event_name: &str, watch_id: Self::Arguments) -> Result<Self::Lease, Error> {
        self.acquire_event_stream(&watch_id)
            .map_err(|error| map_watch_error(&error))
    }
}

fn parse_watch_id(arguments: &Value) -> Result<String, Error> {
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
    Uuid::parse_str(watch_id)
        .map(|watch_id| watch_id.to_string())
        .map_err(|_| Error::invalid_params("arguments.watch_id must be a UUID"))
}

fn map_watch_error(error: &str) -> Error {
    if error == "Unknown watch_id" || error == "Watch is cancelled" || error == "Watch has expired"
    {
        Error::new(-32023, "Merge watch is unavailable")
    } else if error == "An Events stream is already active for this watch" {
        Error::new(-32024, "Events stream is already active")
    } else {
        Error::new(-32000, "Events service is unavailable")
    }
}

fn to_rmcp_error(error: Error) -> ErrorData {
    let (code, message, data) = error.into_parts();
    ErrorData::new(ErrorCode(code), message, data)
}
