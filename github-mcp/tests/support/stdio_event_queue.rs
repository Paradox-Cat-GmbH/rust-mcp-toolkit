use crate::stdio_client::StdioClient;

impl StdioClient {
    pub(crate) fn has_queued_notifications(&self) -> bool {
        self.queued
            .iter()
            .any(|message| message.get("method").is_some())
    }
}
