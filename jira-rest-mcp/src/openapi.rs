//! Bounded, unauthenticated startup download of the configured OpenAPI document.
use std::{io::Read, path::Path, time::Duration};
use url::{Host, Url};

pub(crate) const DOCUMENT_LIMIT: usize = 8 * 1024 * 1024;

fn allowed_url(input: &str) -> anyhow::Result<Url> {
    let url = Url::parse(input).map_err(|_| anyhow::anyhow!("Invalid --openapi-url"))?;
    let authority = input
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or_default());
    let has_userinfo = authority.is_none_or(|authority| authority.contains('@'));
    let loopback = match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        None => false,
    };
    anyhow::ensure!(
        !has_userinfo
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && (url.scheme() == "https" || (url.scheme() == "http" && loopback)),
        "--openapi-url must use HTTPS or HTTP on localhost/loopback, without userinfo or fragment"
    );
    Ok(url)
}

pub(crate) async fn download(input: &str, timeout: Duration) -> anyhow::Result<Vec<u8>> {
    let url = allowed_url(input)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(0)
        .timeout(timeout)
        .connect_timeout(timeout)
        .build()
        .map_err(|_| anyhow::anyhow!("OpenAPI download client could not be initialized"))?;
    let response = client.get(url).send().await.map_err(|error| {
        if error.is_timeout() {
            anyhow::anyhow!("OpenAPI download deadline expired")
        } else {
            anyhow::anyhow!("OpenAPI download failed (connection or TLS)")
        }
    })?;
    let status = response.status();
    anyhow::ensure!(
        status.is_success(),
        "OpenAPI download failed with HTTP status {}",
        status.as_u16()
    );
    if response
        .content_length()
        .is_some_and(|length| length > DOCUMENT_LIMIT as u64)
    {
        anyhow::bail!("OpenAPI document exceeds the 8 MiB limit");
    }

    let capacity = response
        .content_length()
        .unwrap_or_default()
        .min(DOCUMENT_LIMIT as u64) as usize;
    let mut response = response;
    let mut bytes = Vec::with_capacity(capacity);
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if bytes.len().saturating_add(chunk.len()) <= DOCUMENT_LIMIT => {
                bytes.extend_from_slice(&chunk);
            }
            Ok(Some(_)) => anyhow::bail!("OpenAPI document exceeds the 8 MiB limit"),
            Ok(None) => break,
            Err(error) if error.is_timeout() => {
                anyhow::bail!("OpenAPI download deadline expired while reading the response")
            }
            Err(_) => anyhow::bail!("OpenAPI download response stream failed"),
        }
    }
    Ok(bytes)
}

pub(crate) async fn load_for_cli(
    source_url: Option<&str>,
    snapshot_path: Option<&str>,
    timeout: Duration,
) -> anyhow::Result<Vec<u8>> {
    if let Some(path) = snapshot_path {
        return read_snapshot(Path::new(path));
    }
    let source_url = source_url.ok_or_else(|| anyhow::anyhow!("--openapi-url is required"))?;
    download(source_url, timeout).await
}

pub(crate) fn read_snapshot(path: &Path) -> anyhow::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)
        .map_err(|_| anyhow::anyhow!("Cannot read the pinned OpenAPI snapshot"))?;
    if file
        .metadata()
        .map_err(|_| anyhow::anyhow!("Cannot inspect the pinned OpenAPI snapshot"))?
        .len()
        > DOCUMENT_LIMIT as u64
    {
        anyhow::bail!("OpenAPI snapshot exceeds the 8 MiB limit");
    }
    let mut bytes = Vec::new();
    file.by_ref()
        .take(DOCUMENT_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow::anyhow!("Cannot read the pinned OpenAPI snapshot"))?;
    anyhow::ensure!(
        bytes.len() <= DOCUMENT_LIMIT,
        "OpenAPI snapshot exceeds the 8 MiB limit"
    );
    Ok(bytes)
}
