#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DownloadRequest {
    /// Positive numeric Jira attachment ID.
    pub(super) attachment_id: String,
    /// New ASCII basename under the pinned download root.
    pub(super) save_as: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SemanticAssignRequest {
    /// Jira issue key or positive numeric issue ID.
    pub(super) issue: String,
}
