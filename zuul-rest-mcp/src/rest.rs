//! Fixed-origin GET only: no redirects, proxies, returned-link fetching or filesystem writes.
use reqwest::{Client, Url};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

#[derive(Clone)]
pub(crate) struct Zuul {
    client: Client,
    origin: Url,
    token: Option<Arc<String>>,
}

impl Zuul {
    pub(crate) fn new(
        site: &str,
        token: Option<String>,
        ca: Option<&str>,
        timeout: Duration,
    ) -> anyhow::Result<Self> {
        let origin = Url::parse(site).map_err(|_| anyhow::anyhow!("Invalid --zuul-site"))?;
        let raw_path = site
            .strip_prefix("https://")
            .and_then(|s| s.find('/').map(|i| &s[i..]))
            .unwrap_or("/");
        let prefix = origin.path().strip_suffix('/').unwrap_or(origin.path());
        anyhow::ensure!(
            origin.scheme() == "https"
                && !site.chars().any(|c| c.is_whitespace() || c == '\\')
                && origin.host_str().is_some()
                && origin.username().is_empty()
                && origin.password().is_none()
                && raw_path == origin.path()
                && (prefix.is_empty()
                    || prefix.strip_prefix('/').is_some_and(|p| {
                        p.split('/').all(|s| {
                            !s.is_empty()
                                && s != "."
                                && s != ".."
                                && s.bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                        })
                    }))
                && origin.query().is_none()
                && origin.fragment().is_none(),
            "--zuul-site must be an HTTPS base URL with an optional safe path prefix, without credentials, query or fragment"
        );
        if let Some(token) = &token {
            cmd_mcp::validate_api_token(token, "ZUUL_API_TOKEN")?;
        }
        let client = cmd_mcp::build_fixed_origin_client(ca, None, "Zuul", timeout, false, false)?;
        Ok(Self {
            client,
            origin,
            token: token.map(Arc::new),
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
        url.set_path(&format!(
            "{}{path}",
            self.origin.path().trim_end_matches('/')
        ));
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut request = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(token) = &self.token {
            request = request.bearer_auth(token.as_str());
        }
        let response = request
            .send()
            .await
            .map_err(|_| "Zuul request failed (connection, TLS or deadline)")?;
        let bytes = cmd_mcp::read_bounded_json_response(response, body, "Zuul").await?;
        let mut value =
            serde_json::from_slice(&bytes).map_err(|_| "Zuul returned malformed JSON")?;
        if let Some(token) = &self.token {
            cmd_mcp::redact_json_secrets(&mut value, &[token.as_str()], "Zuul")?;
        }
        Ok(value)
    }

    pub(crate) fn response_error(
        &self,
        message: impl Into<String>,
        body: cmd_mcp::ResponseTail,
    ) -> String {
        if let Some(token) = &self.token {
            body.into_error(message, token)
        } else if body.overflowed() {
            format!(
                "{}; body exceeds 16 MiB; incomplete response tail (untrusted text):\n{}",
                message.into(),
                String::from_utf8_lossy(&body.into_bytes())
            )
        } else {
            message.into()
        }
    }
}
