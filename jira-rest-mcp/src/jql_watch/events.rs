use super::api::{EVENT_NAME, parse_watch_id};
use super::registry::JqlWatchRegistry;
use rmcp::{
    ErrorData,
    model::{CustomRequest, CustomResult},
    service::{RequestContext, RoleServer},
};
use serde_json::{Value, json};
use std::sync::OnceLock;
use watch_support::{
    Error, EventCatalog, EventDescriptor, EventSource, WatchLease, on_rmcp_custom_request,
    parse_watch_id_argument,
};

pub(crate) async fn on_custom_request(
    request: CustomRequest,
    context: RequestContext<RoleServer>,
    watches: JqlWatchRegistry,
) -> Result<CustomResult, ErrorData> {
    let shutdown = watches.shared_shutdown_token();
    on_rmcp_custom_request(request, context, event_catalog(), &watches, &shutdown).await
}

pub(crate) fn advertised_extension() -> Value {
    watch_support::advertised_extension()
}

fn event_catalog() -> &'static EventCatalog {
    static CATALOG: OnceLock<EventCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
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
    })
}

impl EventSource for JqlWatchRegistry {
    type Arguments = String;
    type Lease = WatchLease;

    fn parse_arguments(
        &self,
        _event_name: &str,
        arguments: &Value,
    ) -> Result<Self::Arguments, Error> {
        parse_watch_id_argument(arguments, |id| parse_watch_id(id).map(|u| u.to_string()))
    }

    fn acquire(&self, _event_name: &str, watch_id: Self::Arguments) -> Result<Self::Lease, Error> {
        self.acquire_event_stream(&watch_id)
    }
}
