//! Guard for the local HTTP API (docs/DESIGN.md §6, "Security").
//!
//! The server only listens on loopback, but a web page in the user's browser can
//! still reach `http://127.0.0.1:<port>`. Two checks close that door:
//!
//! 1. **Host allow-list** (DNS rebinding): the `Host` header must be exactly
//!    `127.0.0.1:<port>` or `localhost:<port>`. A page served from `evil.example`
//!    that re-points its DNS name at 127.0.0.1 still sends `Host: evil.example`.
//! 2. **Client marker on writes** (cross-site form posts): every request that is not
//!    `GET` / `HEAD` must carry `X-SeeAgents: 1`. A custom header can not be set by an
//!    HTML form, and `fetch` from another origin needs a CORS preflight for it, which
//!    is never granted because no CORS headers are ever sent.

use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

/// Header every non-GET request must carry, with the value `1`.
pub const CLIENT_HEADER: &str = "x-seeagents";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// `Host` is missing or is not this server's loopback address and port.
    ForbiddenHost,
    /// A write request without `X-SeeAgents: 1`.
    MissingClientHeader,
}

impl Rejection {
    pub fn code(self) -> &'static str {
        match self {
            Rejection::ForbiddenHost => "forbidden_host",
            Rejection::MissingClientHeader => "missing_client_header",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Rejection::ForbiddenHost => {
                "The Host header must be 127.0.0.1:<port> or localhost:<port> of this server."
            }
            Rejection::MissingClientHeader => {
                "Requests other than GET must carry the header X-SeeAgents: 1."
            }
        }
    }
}

/// Is `host` (the raw `Host` header) this server on loopback?
pub fn host_allowed(host: &str, port: u16) -> bool {
    let host = host.trim().to_ascii_lowercase();
    let (name, host_port) = match host.rsplit_once(':') {
        Some((name, raw_port)) => match raw_port.parse::<u16>() {
            Ok(parsed) => (name, parsed),
            Err(_) => return false,
        },
        // No port means the scheme default; this server speaks plain HTTP.
        None => (host.as_str(), 80),
    };
    host_port == port && matches!(name, "127.0.0.1" | "localhost")
}

/// The decision, separated from axum so it can be tested exhaustively.
pub fn check(
    method: &Method,
    host: Option<&str>,
    marker: Option<&str>,
    port: u16,
) -> Result<(), Rejection> {
    if !host.is_some_and(|h| host_allowed(h, port)) {
        return Err(Rejection::ForbiddenHost);
    }
    let read_only = matches!(*method, Method::GET | Method::HEAD);
    if !read_only && marker.map(str::trim) != Some("1") {
        return Err(Rejection::MissingClientHeader);
    }
    Ok(())
}

/// Shared state of the guard middleware.
#[derive(Debug, Clone)]
pub struct Guard {
    port: u16,
    /// Unix seconds of the last accepted `/api` request (drives the adaptive quota refresh).
    last_api_request: Arc<AtomicI64>,
}

impl Guard {
    pub fn new(port: u16) -> Self {
        Self {
            port,
            last_api_request: Arc::new(AtomicI64::new(0)),
        }
    }

    /// Did a client talk to the API within the last `seconds`?
    pub fn active_within(&self, seconds: i64) -> bool {
        let last = self.last_api_request.load(Ordering::Relaxed);
        last > 0 && chrono::Utc::now().timestamp() - last <= seconds
    }
}

/// axum middleware: reject foreign hosts and unmarked writes, then add response
/// headers that keep API answers out of caches and out of other origins.
pub async fn guard(State(guard): State<Guard>, request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        // HTTP/2 carries the authority in the request target instead.
        .or_else(|| request.uri().authority().map(|a| a.as_str().to_owned()));
    let marker = request
        .headers()
        .get(CLIENT_HEADER)
        .and_then(|v| v.to_str().ok());
    if let Err(rejection) = check(request.method(), host.as_deref(), marker, guard.port) {
        tracing::warn!(
            reason = rejection.code(),
            method = %request.method(),
            "request rejected by the local API guard"
        );
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": rejection.code(),
                "message": rejection.message(),
            })),
        )
            .into_response();
    }

    let is_api = request.uri().path().starts_with("/api/");
    if is_api {
        guard
            .last_api_request
            .store(chrono::Utc::now().timestamp(), Ordering::Relaxed);
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    if is_api {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_servers_loopback_host_is_allowed() {
        for host in [
            "127.0.0.1:4747",
            "localhost:4747",
            "LOCALHOST:4747",
            " 127.0.0.1:4747 ",
        ] {
            assert!(host_allowed(host, 4747), "{host}");
        }
        for host in [
            "evil.example:4747",
            "127.0.0.1.evil.example:4747",
            "localhost.evil.example:4747",
            "127.0.0.1:4748",
            "localhost",
            "127.0.0.1",
            "0.0.0.0:4747",
            "[::1]:4747",
            "192.168.0.10:4747",
            "localhost:4747:1",
            "localhost:abc",
            "localhost.:4747",
            "",
        ] {
            assert!(!host_allowed(host, 4747), "{host}");
        }
        // Port 80 may be left out of the header.
        assert!(host_allowed("localhost", 80));
    }

    #[test]
    fn writes_need_the_client_header_and_reads_do_not() {
        let ok_host = Some("127.0.0.1:4747");
        assert_eq!(check(&Method::GET, ok_host, None, 4747), Ok(()));
        assert_eq!(check(&Method::HEAD, ok_host, None, 4747), Ok(()));
        for method in [
            Method::POST,
            Method::PATCH,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ] {
            assert_eq!(
                check(&method, ok_host, None, 4747),
                Err(Rejection::MissingClientHeader),
                "{method}"
            );
            assert_eq!(
                check(&method, ok_host, Some("yes"), 4747),
                Err(Rejection::MissingClientHeader)
            );
            assert_eq!(check(&method, ok_host, Some("1"), 4747), Ok(()));
        }
        // The host check comes first, also for requests that carry the header.
        assert_eq!(
            check(&Method::POST, Some("evil.example"), Some("1"), 4747),
            Err(Rejection::ForbiddenHost)
        );
        assert_eq!(
            check(&Method::GET, None, None, 4747),
            Err(Rejection::ForbiddenHost)
        );
    }
}
