use crate::stdio_client::StdioClient;
use serde_json::{Value, json};

impl StdioClient {
    pub(crate) async fn list_tools(&mut self) -> Value {
        self.request("tools/list", json!({})).await
    }
}
