//! Fixed-origin GET client. Never follows response links, redirects or proxies.
use reqwest::{Client, Url};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

#[derive(Clone)]
pub(crate) struct Confluence {
    client: Client,
    origin: Url,
    token: Arc<String>,
}

impl Confluence {
    pub(crate) fn new(
        site: &str,
        token: String,
        ca: Option<&str>,
        timeout: Duration,
    ) -> anyhow::Result<Self> {
        let origin = cmd_mcp::parse_bare_https_origin(
            site,
            "--confluence-site",
            false,
            "--confluence-site must be a bare HTTPS origin without credentials, context path, query or fragment",
        )?;
        cmd_mcp::validate_api_token(&token, "CONFLUENCE_API_TOKEN")?;
        let client =
            cmd_mcp::build_fixed_origin_client(ca, None, "Confluence", timeout, false, false)?;
        Ok(Self {
            client,
            origin,
            token: Arc::new(token),
        })
    }

    pub(crate) async fn value(
        &self,
        path: &str,
        query: &BTreeMap<String, String>,
        body: &mut cmd_mcp::ResponseTail,
    ) -> Result<serde_json::Value, String> {
        super::catalog::authorize_get(path, query)?;
        let mut url = self.origin.clone();
        url.set_path(path);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        // Never allow caller-controlled viewing-history updates.
        if path == "/rest/api/search"
            || path
                .strip_prefix("/rest/api/content/")
                .is_some_and(|id| !id.contains('/'))
        {
            url.query_pairs_mut().append_pair("updateHistory", "false");
        }
        let response = self
            .client
            .get(url)
            .bearer_auth(self.token.as_str())
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|_| "Confluence request failed (connection, TLS or deadline)")?;
        let bytes = cmd_mcp::read_bounded_json_response(response, body, "Confluence").await?;
        let mut value =
            serde_json::from_slice(&bytes).map_err(|_| "Confluence returned malformed JSON")?;
        cmd_mcp::redact_json_secrets(&mut value, &[self.token.as_str()], "Confluence")?;
        Ok(value)
    }

    pub(crate) fn response_error(
        &self,
        message: impl Into<String>,
        body: cmd_mcp::ResponseTail,
    ) -> String {
        body.into_error(message, &self.token)
    }
}
