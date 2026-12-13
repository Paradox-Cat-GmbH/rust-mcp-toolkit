use std::collections::BTreeMap;

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CatalogRequest {
    /// Case-insensitive endpoint summary search.
    search: Option<String>,
    /// Exact category from the catalog overview.
    category: Option<String>,
    /// Exact endpoint template, exclusive with filters and paging.
    path: Option<String>,
    /// Zero-based summary offset.
    offset: Option<usize>,
    /// Maximum number of summaries in a page.
    limit: Option<usize>,
}

impl CatalogRequest {
    pub(super) fn args(self) -> Vec<String> {
        let mut args = vec!["catalog".into()];
        for (flag, value) in [
            ("search", self.search),
            ("category", self.category),
            ("path", self.path),
            ("offset", self.offset.map(|v| v.to_string())),
            ("limit", self.limit.map(|v| v.to_string())),
        ] {
            if let Some(value) = value {
                args.push(format!("--{flag}={value}"));
            }
        }
        args
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SemanticGetRequest {
    /// Exact reviewed read-only /rest/api/2/ path.
    pub(super) path: String,
    /// Reviewed query parameters, encoded as data.
    pub(super) query: Option<BTreeMap<String, String>>,
}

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
