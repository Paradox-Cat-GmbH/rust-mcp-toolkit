use crate::stdio_client::{StdioClient, with_modern_meta};
use serde_json::{Value, json};

pub(crate) const SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";

impl StdioClient {
    pub(crate) async fn begin_request(&mut self, method: &str, params: Value, id: Value) {
        self.send(json!({
            "jsonrpc":"2.0",
            "id":id,
            "method":method,
            "params":with_modern_meta(params)
        }))
        .await;
    }

    pub(crate) async fn wait_for_method(&mut self, method: &str, subscription_id: &Value) -> Value {
        let method = method.to_owned();
        let subscription_id = subscription_id.clone();
        self.wait_for_matching(|message| {
            message.get("method").and_then(Value::as_str) == Some(&method)
                && message["params"]["_meta"][SUBSCRIPTION_ID] == subscription_id
        })
        .await
    }
}
