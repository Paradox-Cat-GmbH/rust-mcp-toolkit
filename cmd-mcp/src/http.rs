//! Shared defense-in-depth checks for Streamable HTTP request headers.

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, Version, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use std::net::{Ipv4Addr, Ipv6Addr};

/// Adds the common Host/Origin checks in front of an HTTP MCP router.
///
/// Only `localhost`, the exact case-insensitive `host.docker.internal` alias, or
/// numeric IP literals (with an optional valid port) are accepted as the request
/// authority. Every request with an `Origin` header is rejected. These checks
/// reduce browser/DNS-rebinding exposure but do not authenticate callers or
/// replace network access controls.
pub fn apply_request_policy(router: Router) -> Router {
    router.layer(middleware::from_fn(validate_request))
}

async fn validate_request(request: Request<Body>, next: Next) -> Response {
    if trusted_request_headers(&request) {
        next.run(request).await
    } else {
        StatusCode::BAD_REQUEST.into_response()
    }
}

fn trusted_request_headers(request: &Request<Body>) -> bool {
    let headers = request.headers();
    if headers.contains_key(header::ORIGIN) {
        return false;
    }

    let mut hosts = headers.get_all(header::HOST).iter();
    let host = hosts.next();
    if hosts.next().is_some() {
        return false;
    }

    let uri_authority = request
        .uri()
        .authority()
        .map(|authority| authority.as_str());
    let authority = match (host, request.version()) {
        (Some(host), _) => {
            let Ok(host) = host.to_str() else {
                return false;
            };
            if uri_authority.is_some_and(|uri| !uri.eq_ignore_ascii_case(host)) {
                return false;
            }
            host
        }
        (None, Version::HTTP_2 | Version::HTTP_3) => {
            let Some(authority) = uri_authority else {
                return false;
            };
            authority
        }
        (None, _) => return false,
    };

    is_trusted_authority(authority)
}

fn is_trusted_authority(value: &str) -> bool {
    if value.is_empty()
        || !value.is_ascii()
        || value
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        || value.contains('@')
    {
        return false;
    }

    if let Some(bracketed) = value.strip_prefix('[') {
        let Some((address, suffix)) = bracketed.split_once(']') else {
            return false;
        };
        if address.parse::<Ipv6Addr>().is_err() {
            return false;
        }
        return match suffix {
            "" => true,
            suffix => suffix.strip_prefix(':').is_some_and(is_valid_port),
        };
    }

    if value.contains('[') || value.contains(']') {
        return false;
    }

    let (host, port) = match value.split_once(':') {
        Some((host, port)) if !host.contains(':') && !port.contains(':') => (host, Some(port)),
        Some(_) => return false,
        None => (value, None),
    };
    if port.is_some_and(|port| !is_valid_port(port)) {
        return false;
    }

    host.eq_ignore_ascii_case("localhost")
        || host.eq_ignore_ascii_case("host.docker.internal")
        || host.parse::<Ipv4Addr>().is_ok()
}

fn is_valid_port(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 5
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.parse::<u16>().is_ok_and(|port| port != 0)
}
