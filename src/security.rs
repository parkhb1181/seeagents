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
//! 3. **Per-user API token** (other OS users on the same machine): loopback is shared
//!    by every account on the computer, so every `/api/*` request (reads included)
//!    must carry `Authorization: Bearer <token>`. The token is random, lives in
//!    `<data dir>/api-token` (mode 0600, directory 0700) and is only readable by the
//!    user running SeeAgents. Local tools (CLI, MCP, hooks) read the file; the web UI
//!    receives a separate per-run credential from the desktop shell (`?token=`) or from a one-time ticket that
//!    `seeagents open` mints (`?ticket=`), and keeps it in its origin's storage.
//!    Exempt: `/api/health`, the Google OAuth redirect (protected by its `state`), and
//!    `/api/auth/exchange` (needs a single-use ticket). Static UI files carry no data.
//!
//! Every response also forbids framing (clickjacking of approvals and other buttons).

use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::{Duration, Instant},
};

/// Header every non-GET request must carry, with the value `1`.
pub const CLIENT_HEADER: &str = "x-seeagents";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// `Host` is missing or is not this server's loopback address and port.
    ForbiddenHost,
    /// A write request without `X-SeeAgents: 1`.
    MissingClientHeader,
    /// An `/api` request without this user's API token.
    Unauthorized,
}

impl Rejection {
    pub fn code(self) -> &'static str {
        match self {
            Rejection::ForbiddenHost => "forbidden_host",
            Rejection::MissingClientHeader => "missing_client_header",
            Rejection::Unauthorized => "unauthorized",
        }
    }

    fn status(self) -> StatusCode {
        match self {
            Rejection::Unauthorized => StatusCode::UNAUTHORIZED,
            _ => StatusCode::FORBIDDEN,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Rejection::ForbiddenHost => {
                "The Host header must match this server's loopback address and port."
            }
            Rejection::MissingClientHeader => {
                "Requests other than GET must carry the header X-SeeAgents: 1."
            }
            Rejection::Unauthorized => {
                "Open SeeAgents from the app or with `seeagents open`; API clients send \
                 Authorization: Bearer <token from the api-token file in the data directory>."
            }
        }
    }
}

/// Is `host` (the raw `Host` header) this server on loopback?
pub fn host_allowed(host: &str, port: u16) -> bool {
    host_allowed_at(host, SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
}

fn host_allowed_at(host: &str, addr: SocketAddr) -> bool {
    if !addr.ip().is_loopback() {
        return false;
    }
    let host = host.trim();
    let ip = match addr.ip() {
        std::net::IpAddr::V4(ip) => ip.to_string(),
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
    };
    host == format!("{ip}:{}", addr.port())
        || host.eq_ignore_ascii_case(&format!("localhost:{}", addr.port()))
        || (addr.port() == 80 && (host == ip || host.eq_ignore_ascii_case("localhost")))
}

/// The decision, separated from axum so it can be tested exhaustively.
pub fn check(
    method: &Method,
    host: Option<&str>,
    marker: Option<&str>,
    port: u16,
) -> Result<(), Rejection> {
    check_at(
        method,
        host,
        marker,
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
    )
}

fn check_at(
    method: &Method,
    host: Option<&str>,
    marker: Option<&str>,
    addr: SocketAddr,
) -> Result<(), Rejection> {
    if !host.is_some_and(|h| host_allowed_at(h, addr)) {
        return Err(Rejection::ForbiddenHost);
    }
    let read_only = matches!(*method, Method::GET | Method::HEAD);
    if !read_only && marker.map(str::trim) != Some("1") {
        return Err(Rejection::MissingClientHeader);
    }
    Ok(())
}

/// File in the data directory that holds the per-user API token.
pub const TOKEN_FILE: &str = "api-token";
/// How long a ticket from `POST /api/auth/ticket` can be exchanged for the token.
pub const TICKET_TTL: Duration = Duration::from_secs(60);
const MAX_TICKETS: usize = 32;

/// `/api` paths that do not need the token.
fn token_exempt(path: &str) -> bool {
    matches!(
        path,
        "/api/health" | "/api/oauth/google/callback" | "/api/auth/exchange"
        // A WebSocket cannot carry the token: it needs a single-use ticket instead
        // (`POST /api/sessions/{provider}/{id}/terminal`, token-checked).
        | "/api/terminal/ws"
    )
}

fn needs_token(path: &str) -> bool {
    (path == "/api" || path.starts_with("/api/")) && !token_exempt(path)
}

/// The token from an `Authorization: Bearer …` header value.
pub fn bearer(value: Option<&str>) -> Option<&str> {
    let value = value?.trim();
    let (scheme, rest) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| rest.trim())
}

/// Does `presented` match `token` (constant time)?
pub fn token_matches(token: &str, presented: Option<&str>) -> bool {
    presented.is_some_and(|p| {
        !token.is_empty() && crate::phone_crypto::same(p.as_bytes(), token.as_bytes())
    })
}

fn random_hex(bytes: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn valid_token(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Path of the token file in `data_dir`.
pub fn token_path(data_dir: &Path) -> PathBuf {
    data_dir.join(TOKEN_FILE)
}

/// The token stored in `data_dir`, if there is a valid one.
pub fn read_token(data_dir: &Path) -> Option<String> {
    std::fs::read_to_string(token_path(data_dir))
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| valid_token(raw))
}

/// Restrict a Windows file/directory to the current process user and SYSTEM.
/// Returns whether its ACL was already the desired protected ACL.
#[cfg(windows)]
pub(crate) fn restrict_windows_acl(path: &Path, directory: bool) -> std::io::Result<bool> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree},
        Security::{Authorization::*, *},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    struct Local(*mut c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: these pointers are allocated by the Windows security APIs.
            unsafe {
                LocalFree(self.0);
            }
        }
    }
    let failed = std::io::Error::last_os_error;
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let path = wide(path.as_os_str());
    // SAFETY: all pointer outputs refer to local storage, and the allocated
    // token buffer is aligned for TOKEN_USER. Windows owns the returned ACLs
    // until the corresponding LocalFree below.
    unsafe {
        let mut token = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(failed());
        }
        let mut length = 0;
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut length);
        if length == 0 {
            let e = failed();
            CloseHandle(token);
            return Err(e);
        }
        let mut buffer = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            length,
            &mut length,
        );
        let e = failed();
        CloseHandle(token);
        if ok == 0 {
            return Err(e);
        }
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut sid = ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut sid) == 0 {
            return Err(failed());
        }
        let _sid = Local(sid.cast());
        let len = (0..).find(|&i| *sid.add(i) == 0).unwrap();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid, len));
        let inherit = if directory { "OICI" } else { "" };
        let sddl = wide(std::ffi::OsStr::new(&format!(
            "D:P(A;{inherit};FA;;;{sid})(A;{inherit};FA;;;SY)"
        )));
        let mut descriptor = ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(failed());
        }
        let _desired = Local(descriptor);
        let mut dacl = ptr::null_mut();
        let mut present = 0;
        let mut defaulted = 0;
        if GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) == 0
            || present == 0
            || dacl.is_null()
        {
            return Err(failed());
        }
        let mut old = ptr::null_mut();
        let mut old_dacl = ptr::null_mut();
        let code = GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut old_dacl,
            ptr::null_mut(),
            &mut old,
        );
        if code != 0 {
            return Err(std::io::Error::from_raw_os_error(code as i32));
        }
        let _old = Local(old);
        let mut control = 0;
        let mut revision = 0;
        if GetSecurityDescriptorControl(old, &mut control, &mut revision) == 0 {
            return Err(failed());
        }
        // ACL buffers can contain spare capacity. Compare complete ACEs, not
        // unused bytes or header padding, so a private token stays stable.
        if !old_dacl.is_null()
            && control & SE_DACL_PROTECTED != 0
            && (*old_dacl).AceCount == (*dacl).AceCount
            && (0..u32::from((*dacl).AceCount)).all(|index| {
                let mut current = ptr::null_mut();
                let mut expected = ptr::null_mut();
                if GetAce(old_dacl, index, &mut current) == 0
                    || GetAce(dacl, index, &mut expected) == 0
                {
                    return false;
                }
                let size = (*current.cast::<ACE_HEADER>()).AceSize;
                size == (*expected.cast::<ACE_HEADER>()).AceSize
                    && std::slice::from_raw_parts(current.cast::<u8>(), size as usize)
                        == std::slice::from_raw_parts(expected.cast::<u8>(), size as usize)
            })
        {
            return Ok(true);
        }
        let code = SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null(),
        );
        if code != 0 {
            return Err(std::io::Error::from_raw_os_error(code as i32));
        }
        Ok(false)
    }
}

/// The stored token, or a new one written owner-only (0600 in a 0700 directory).
/// A file that is readable by others is replaced with a fresh token.
pub fn load_or_create_token(data_dir: &Path) -> std::io::Result<String> {
    let path = token_path(data_dir);
    #[cfg(unix)]
    let private = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::symlink_metadata(&path)
            .is_ok_and(|m| m.file_type().is_file() && m.permissions().mode() & 0o077 == 0)
    };
    #[cfg(windows)]
    let private = match std::fs::symlink_metadata(&path) {
        Ok(m) if m.file_type().is_file() => restrict_windows_acl(&path, false)?,
        _ => false,
    };
    #[cfg(not(any(unix, windows)))]
    let private = true;
    // Older releases gave the disk token to browsers. Rotate it once on upgrade.
    // Keep the token file format compatible with existing CLI clients.
    use sha2::{Digest, Sha256};
    let marker = data_dir.join("api-token-generation");
    let fingerprint = |token: &str| format!("{:x}", Sha256::digest(token.as_bytes()));
    if private
        && let Some(token) = read_token(data_dir)
        && std::fs::read_to_string(&marker).ok().as_deref() == Some(&fingerprint(&token))
    {
        return Ok(token);
    }
    let token = random_hex(32);
    crate::store::write_private(&path, format!("{token}\n").as_bytes())?;
    crate::store::write_private(&marker, fingerprint(&token).as_bytes())?;
    Ok(token)
}

/// The secret behind the saved chat recovery data and browser drafts. Apart from the API
/// token, so that replacing the token loses nothing. Earlier versions used the token
/// itself: the one stored now is taken over, to keep what it encrypted.
/// `Err`: the real one is there but could not be read, or a first one could not be saved.
/// This one is for this run only, and nothing may be written with it over what the real one
/// encrypted.
pub fn load_or_create_recovery_secret(data_dir: &Path) -> Result<String, String> {
    let path = data_dir.join("recovery-key");
    match std::fs::read(&path) {
        Ok(stored) => {
            let stored = String::from_utf8_lossy(&stored);
            if valid_token(stored.trim()) {
                return Ok(stored.trim().to_owned());
            }
            tracing::error!("the recovery key is damaged; saved chats cannot be read");
            let aside = data_dir.join(format!("recovery-key.damaged-{}", random_hex(4)));
            if std::fs::rename(&path, aside).is_err() {
                return Err(random_hex(32));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            // It is there: never replaced, or what it encrypted would be lost for good.
            tracing::error!(kind = ?e.kind(), "could not read the recovery key; saved chats are unavailable in this run");
            return Err(random_hex(32));
        }
    }
    if let Err(error) = std::fs::read(token_path(data_dir))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        // It may be what the saved chats were written with: nothing is settled yet.
        tracing::error!(kind = ?error.kind(), "could not read the API token to take it over");
        return Err(random_hex(32));
    }
    let secret = read_token(data_dir).unwrap_or_else(|| random_hex(32));
    if let Err(error) = crate::store::write_private(&path, format!("{secret}\n").as_bytes()) {
        tracing::warn!(kind = ?error.kind(), "could not save the recovery key");
        return Err(secret);
    }
    Ok(secret)
}

/// Answer to `GET /api/health?challenge=…`: proves that the server knows this
/// user's token without revealing it. Clients check it before they send the token,
/// so a process of another user that took over the port never receives it.
/// The proof names the port the server listens on: a process on another port that
/// relays the challenge to the real server gets a proof for the wrong port.
pub fn server_proof(token: &str, port: u16, challenge: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"seeagents-server-proof\0");
    h.update(token.as_bytes());
    h.update(b"\0");
    h.update(port.to_be_bytes());
    h.update(b"\0");
    h.update(challenge.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// A fresh challenge for [`server_proof`].
pub fn new_challenge() -> String {
    random_hex(16)
}

/// Shared state of the guard middleware.
#[derive(Debug, Clone)]
pub struct Guard {
    addr: SocketAddr,
    token: Arc<str>,
    browser_token: Arc<str>,
    /// One-time tickets for `seeagents open` → when they stop working.
    tickets: Arc<Mutex<HashMap<String, Instant>>>,
    /// Unix seconds of the last authenticated `/api` request (drives the adaptive quota refresh).
    last_api_request: Arc<AtomicI64>,
}

/// Request extension set by in-process callers (the phone dispatcher), which have
/// already been authenticated their own way. Never set from the network.
#[derive(Debug, Clone, Copy)]
pub struct InProcess;

impl Guard {
    pub fn new(port: u16, token: impl Into<Arc<str>>) -> Self {
        Self::for_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, port)), token)
    }

    pub fn for_addr(addr: SocketAddr, token: impl Into<Arc<str>>) -> Self {
        Self {
            addr,
            token: token.into(),
            browser_token: random_hex(32).into(),
            tickets: Arc::default(),
            last_api_request: Arc::new(AtomicI64::new(0)),
        }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub(crate) fn browser_token(&self) -> &str {
        &self.browser_token
    }

    /// A single-use ticket that [`Guard::redeem_ticket`] trades for the token within
    /// [`TICKET_TTL`] (so a browser URL never carries the long-lived token).
    pub fn issue_ticket(&self) -> String {
        let ticket = random_hex(32);
        let mut tickets = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        tickets.retain(|_, until| *until > now);
        if tickets.len() >= MAX_TICKETS
            && let Some(oldest) = tickets
                .iter()
                .min_by_key(|(_, until)| *until)
                .map(|(k, _)| k.clone())
        {
            tickets.remove(&oldest);
        }
        tickets.insert(ticket.clone(), now + TICKET_TTL);
        ticket
    }

    /// The token for a valid, unused ticket (which is used up).
    pub fn redeem_ticket(&self, ticket: &str) -> Option<String> {
        let mut tickets = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        tickets.retain(|_, until| *until > now);
        let key = tickets
            .keys()
            .find(|k| crate::phone_crypto::same(k.as_bytes(), ticket.trim().as_bytes()))
            .cloned()?;
        tickets.remove(&key);
        Some(self.browser_token.to_string())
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
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let in_process = request.extensions().get::<InProcess>().is_some();
    // The phone dispatcher addresses the router with this listener's own address.
    let checked = check_at(request.method(), host.as_deref(), marker, guard.addr).and_then(|()| {
        if in_process
            || !needs_token(request.uri().path())
            || token_matches(&guard.token, bearer(authorization))
            || token_matches(&guard.browser_token, bearer(authorization))
        {
            Ok(())
        } else {
            Err(Rejection::Unauthorized)
        }
    });
    if let Err(rejection) = checked {
        tracing::warn!(
            reason = rejection.code(),
            method = %request.method(),
            endpoint = match request.uri().path().rsplit('/').next() {
                Some("live") => "live",
                Some("events") => "events",
                Some("board") => "board",
                _ => "other",
            },
            credential_present = bearer(authorization).is_some(),
            "request rejected by the local API guard"
        );
        let mut response = (
            rejection.status(),
            Json(serde_json::json!({
                "error": rejection.code(),
                "message": rejection.message(),
            })),
        )
            .into_response();
        let headers = response.headers_mut();
        if rejection == Rejection::Unauthorized {
            headers.insert("x-seeagents-auth", HeaderValue::from_static("rejected"));
        }
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return response;
    }

    let is_api = request.uri().path().starts_with("/api/");
    if needs_token(request.uri().path()) {
        guard
            .last_api_request
            .store(chrono::Utc::now().timestamp(), Ordering::Relaxed);
        crate::desktop::note_api_request();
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
    // No framing by other pages (clickjacking of approvals). Appended, so a handler's
    // own policy still applies as well.
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.append(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("frame-ancestors 'none'"),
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

    #[test]
    fn api_needs_the_token_except_a_few_routes() {
        for path in [
            "/api/board",
            "/api/settings",
            "/api/sessions/shell",
            "/api",
            "/api/auth/ticket",
        ] {
            assert!(needs_token(path), "{path}");
        }
        for path in [
            "/",
            "/index.html",
            "/assets/app.js",
            "/api/health",
            "/api/oauth/google/callback",
            "/api/auth/exchange",
        ] {
            assert!(!needs_token(path), "{path}");
        }
        let token = "a".repeat(64);
        assert!(token_matches(
            &token,
            bearer(Some(&format!("Bearer {token}")))
        ));
        assert!(token_matches(
            &token,
            bearer(Some(&format!("bearer  {token} ")))
        ));
        assert!(!token_matches(&token, bearer(Some(&token))));
        assert!(!token_matches(&token, bearer(Some("Bearer nope"))));
        assert!(!token_matches(&token, None));
        assert!(!token_matches("", bearer(Some("Bearer "))));
    }

    #[tokio::test]
    async fn anonymous_health_check_does_not_mark_ui_active() {
        use axum::{Router, body::Body, middleware, routing::get};
        use tower::ServiceExt;
        let guard = Guard::new(4747, "test");
        let app = Router::new()
            .route("/api/health", get(|| async {}))
            .route("/api/meta", get(|| async {}))
            .layer(middleware::from_fn_with_state(guard.clone(), super::guard));
        for (path, status, active) in [
            ("/api/health", StatusCode::OK, false),
            ("/api/meta", StatusCode::OK, true),
        ] {
            let mut request = Request::builder()
                .uri(path)
                .header(header::HOST, "localhost:4747");
            if active {
                request = request.header(header::AUTHORIZATION, "Bearer test");
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            assert_eq!(guard.active_within(60), active);
        }
    }

    #[test]
    fn alternate_loopback_host_must_match_the_listener() {
        for addr in ["[::1]:4747", "127.0.0.2:4747"] {
            let bound = addr.parse().unwrap();
            assert!(host_allowed_at(addr, bound));
            assert!(host_allowed_at("localhost:4747", bound));
            assert!(!host_allowed_at("127.0.0.1:4747", bound));
        }
        assert!(host_allowed_at("[::1]", "[::1]:80".parse().unwrap()));
    }

    #[test]
    fn full_ticket_cache_evicts_one_ticket() {
        let guard = Guard::new(4747, "test");
        let tickets: Vec<_> = (0..MAX_TICKETS).map(|_| guard.issue_ticket()).collect();
        let newest = guard.issue_ticket();
        assert!(guard.redeem_ticket(&newest).is_some());
        assert_eq!(
            tickets
                .iter()
                .filter(|t| guard.redeem_ticket(t).is_some())
                .count(),
            MAX_TICKETS - 1
        );
    }

    #[test]
    fn tickets_are_single_use() {
        let guard = Guard::new(4747, "t".repeat(64));
        let ticket = guard.issue_ticket();
        assert_eq!(guard.redeem_ticket("wrong"), None);
        assert_eq!(
            guard.redeem_ticket(&ticket).as_deref(),
            Some(guard.browser_token())
        );
        assert_eq!(guard.redeem_ticket(&ticket), None);
    }

    #[test]
    fn saved_chats_stay_readable_when_the_token_is_replaced() {
        let dir = std::env::temp_dir().join(format!("seeagents-recovery-{}", random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        // An earlier version: a token without the marker, which is replaced once.
        let old = random_hex(32);
        // Not readable for the moment: no other key takes its place.
        std::fs::create_dir(token_path(&dir)).unwrap();
        assert!(load_or_create_recovery_secret(&dir).is_err());
        assert!(!dir.join("recovery-key").exists());
        std::fs::remove_dir(token_path(&dir)).unwrap();
        std::fs::write(token_path(&dir), &old).unwrap();
        assert_eq!(load_or_create_recovery_secret(&dir), Ok(old.clone()));
        assert_ne!(load_or_create_token(&dir).unwrap(), old);
        assert_eq!(load_or_create_recovery_secret(&dir), Ok(old.clone()));
        // There, but not readable for the moment: kept as it is.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let key = dir.join("recovery-key");
            let mode = |mode| {
                std::fs::set_permissions(&key, std::fs::Permissions::from_mode(mode)).unwrap()
            };
            mode(0o000);
            assert_ne!(load_or_create_recovery_secret(&dir).unwrap_err(), old);
            mode(0o600);
            assert_eq!(load_or_create_recovery_secret(&dir), Ok(old.clone()));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn token_file_is_private_and_stable() {
        let dir = std::env::temp_dir().join(format!("seeagents-token-{}", uuid::Uuid::new_v4()));
        let legacy = random_hex(32);
        crate::store::write_private(&token_path(&dir), legacy.as_bytes()).unwrap();
        let first = load_or_create_token(&dir).unwrap();
        assert_ne!(first, legacy);
        assert!(valid_token(&first));
        assert_eq!(load_or_create_token(&dir).unwrap(), first);
        assert_eq!(read_token(&dir).as_deref(), Some(first.as_str()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = token_path(&dir);
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            // A token others could read is replaced.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let second = load_or_create_token(&dir).unwrap();
            assert_ne!(second, first);
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
