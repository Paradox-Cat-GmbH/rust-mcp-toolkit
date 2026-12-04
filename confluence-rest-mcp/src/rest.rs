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
        let origin = Url::parse(site).map_err(|_| anyhow::anyhow!("Invalid --confluence-site"))?;
        anyhow::ensure!(
            origin.scheme() == "https"
                && origin.host_str().is_some()
                && origin.username().is_empty()
                && origin.password().is_none()
                && origin.path() == "/"
                && origin.query().is_none()
                && origin.fragment().is_none(),
            "--confluence-site must be a bare HTTPS origin without credentials, context path, query or fragment"
        );
        anyhow::ensure!(
            !token.is_empty()
                && token.len() <= 8192
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b)),
            "Invalid CONFLUENCE_API_TOKEN"
        );
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(timeout)
            .connect_timeout(timeout);
        if let Some(path) = ca {
            // Do not include certificate contents or potentially sensitive path in errors.
            let pem = std::fs::read(path)
                .map_err(|_| anyhow::anyhow!("Cannot read Confluence CA certificate"))?;
            let certificate = reqwest::Certificate::from_pem(&pem)
                .map_err(|_| anyhow::anyhow!("Invalid Confluence CA certificate"))?;
            builder = builder.add_root_certificate(certificate);
        }
        Ok(Self {
            client: builder.build()?,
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
        // Never allow caller-controlled viewing-history updates. Send an explicit
        // false for content lookup/search rather than relying on server defaults.
        if path == "/rest/api/search"
            || path
                .strip_prefix("/rest/api/content/")
                .is_some_and(|id| !id.contains('/'))
        {
            url.query_pairs_mut().append_pair("updateHistory", "false");
        }
        let mut response = self
            .client
            .get(url)
            .bearer_auth(self.token.as_str())
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|_| "Confluence request failed (connection, TLS or deadline)")?;
        if !response.status().is_success() {
            // Deliberately do not read/retain arbitrary server error bodies,
            // headers or URLs, which may contain secrets or private CQL literals.
            return Err(format!(
                "Confluence returned HTTP {}; redirects are never followed; error body withheld",
                response.status().as_u16()
            ));
        }
        let kind = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !(kind == "application/json"
            || kind.starts_with("application/") && kind.ends_with("+json"))
        {
            return Err("Confluence must return JSON; HTML/login pages and binary downloads are unsupported".into());
        }
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            if error.is_timeout() {
                "Confluence GET timed out"
            } else {
                "Confluence response read failed"
            }
        })? {
            body.push(&chunk);
        }
        if body.overflowed() {
            return Err("Confluence response output limit exceeded".into());
        }
        let bytes = std::mem::take(body).into_bytes();
        let mut value =
            serde_json::from_slice(&bytes).map_err(|_| "Confluence returned malformed JSON")?;
        self.redact(&mut value)?;
        Ok(value)
    }

    fn redact(&self, value: &mut serde_json::Value) -> Result<(), &'static str> {
        match value {
            serde_json::Value::String(text) => {
                *text = text.replace(self.token.as_str(), "[REDACTED]")
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    self.redact(item)?;
                }
            }
            serde_json::Value::Object(object) => {
                for (key, mut item) in std::mem::take(object) {
                    self.redact(&mut item)?;
                    if object
                        .insert(key.replace(self.token.as_str(), "[REDACTED]"), item)
                        .is_some()
                    {
                        return Err(
                            "Confluence response withheld: credential redaction would collide object keys",
                        );
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn response_error(
        &self,
        message: impl Into<String>,
        body: cmd_mcp::ResponseTail,
    ) -> String {
        body.into_error(message, &self.token)
    }
}
