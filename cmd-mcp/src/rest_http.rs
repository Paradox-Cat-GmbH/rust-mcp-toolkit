//! Shared fixed-origin HTTPS client construction, bounded JSON reads, and secret redaction.

use crate::ResponseTail;
use reqwest::{Client, Response, Url};
use serde_json::Value;
use std::time::Duration;

/// Validate a bare HTTPS origin (no credentials, context path, query, or fragment).
pub fn parse_bare_https_origin(
    site: &str,
    flag: &str,
    strict_authority: bool,
    message: &str,
) -> anyhow::Result<Url> {
    let origin = Url::parse(site).map_err(|_| anyhow::anyhow!("Invalid {flag}"))?;
    let raw_ok = if strict_authority {
        let authority = site
            .strip_prefix("https://")
            .and_then(|s| s.strip_suffix('/').or(Some(s)))
            .unwrap_or("");
        !authority.is_empty()
            && !authority.contains(['@', '/', '\\', '?', '#'])
            && !site.chars().any(|c| c.is_whitespace() || c == '\\')
    } else {
        true
    };
    anyhow::ensure!(
        raw_ok
            && origin.scheme() == "https"
            && origin.host_str().is_some()
            && origin.username().is_empty()
            && origin.password().is_none()
            && origin.path() == "/"
            && origin.query().is_none()
            && origin.fragment().is_none(),
        "{message}"
    );
    Ok(origin)
}

/// Validate an ASCII bearer/API token within the shared 8 KiB ceiling.
pub fn validate_api_token(token: &str, env_name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !token.is_empty()
            && token.len() <= 8192
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b)),
        "Invalid {env_name}"
    );
    Ok(())
}

/// Build a fixed-origin HTTPS client with redirects and proxies disabled and optional PEM CA.
pub fn build_fixed_origin_client(
    ca_path: Option<&str>,
    ca_pem: Option<&[u8]>,
    service: &str,
    timeout: Duration,
    disable_retry: bool,
    disable_pool: bool,
) -> anyhow::Result<Client> {
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(timeout)
        .connect_timeout(timeout);
    if disable_retry {
        builder = builder.retry(reqwest::retry::never());
    }
    if disable_pool {
        builder = builder.pool_max_idle_per_host(0);
    }
    if let Some(pem) = ca_pem {
        let certificate = reqwest::Certificate::from_pem(pem)
            .map_err(|_| anyhow::anyhow!("Invalid {service} CA certificate"))?;
        builder = builder.add_root_certificate(certificate);
    } else if let Some(path) = ca_path {
        let pem = std::fs::read(path)
            .map_err(|_| anyhow::anyhow!("Cannot read {service} CA certificate"))?;
        let certificate = reqwest::Certificate::from_pem(&pem)
            .map_err(|_| anyhow::anyhow!("Invalid {service} CA certificate"))?;
        builder = builder.add_root_certificate(certificate);
    }
    builder
        .build()
        .map_err(|_| anyhow::anyhow!("Cannot initialize {service} HTTPS client"))
}

/// Return the normalized lowercase MIME type from a response's Content-Type header.
pub fn response_media_type(response: &Response) -> String {
    response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

pub fn is_json_media_type(kind: &str) -> bool {
    kind == "application/json" || (kind.starts_with("application/") && kind.ends_with("+json"))
}

/// Validate a 2xx JSON response, stream its bounded body into `body`, and return complete bytes.
pub async fn read_bounded_json_response(
    mut response: Response,
    body: &mut ResponseTail,
    service: &str,
) -> Result<Vec<u8>, String> {
    if !response.status().is_success() {
        return Err(format!(
            "{service} returned HTTP {}; redirects are never followed; error body withheld",
            response.status().as_u16()
        ));
    }
    if !is_json_media_type(&response_media_type(&response)) {
        return Err(format!(
            "{service} must return JSON; HTML/login pages and binary downloads are unsupported"
        ));
    }
    read_bounded_tail(&mut response, body, service).await
}

/// Stream response chunks into `body` under the shared 16 MiB cap.
pub async fn read_bounded_tail(
    response: &mut Response,
    body: &mut ResponseTail,
    service: &str,
) -> Result<Vec<u8>, String> {
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        if error.is_timeout() {
            format!("{service} GET timed out")
        } else {
            format!("{service} response read failed")
        }
    })? {
        body.push(&chunk);
    }
    if body.overflowed() {
        return Err(format!("{service} response output limit exceeded"));
    }
    Ok(std::mem::take(body).into_bytes())
}

fn replace_secrets(mut text: String, secrets: &[&str]) -> String {
    for secret in secrets {
        if text.contains(secret) {
            text = text.replace(secret, "[REDACTED]");
        }
    }
    text
}

/// Recursively redact secrets from parsed JSON strings and object keys with a
/// zero-allocation fast path when no secret appears, failing closed on key collisions.
pub fn redact_json_secrets(
    value: &mut Value,
    secrets: &[&str],
    service: &str,
) -> Result<(), String> {
    match value {
        Value::String(text) => {
            if secrets.iter().any(|secret| text.contains(secret)) {
                *text = replace_secrets(std::mem::take(text), secrets);
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_json_secrets(item, secrets, service)?;
            }
        }
        Value::Object(object) => {
            let needs_rekey = object
                .keys()
                .any(|key| secrets.iter().any(|secret| key.contains(secret)));
            if !needs_rekey {
                for item in object.values_mut() {
                    redact_json_secrets(item, secrets, service)?;
                }
            } else {
                for (key, mut item) in std::mem::take(object) {
                    redact_json_secrets(&mut item, secrets, service)?;
                    let redacted_key = replace_secrets(key, secrets);
                    if object.insert(redacted_key, item).is_some() {
                        return Err(format!(
                            "{service} response withheld: credential redaction would collide object keys"
                        ));
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}
