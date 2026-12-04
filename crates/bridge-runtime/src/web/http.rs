//! HTTP framing for the page: a request read off the TLS stream, bounded
//! in size and time, and a response written whole with the headers every
//! answer carries.

use std::net::IpAddr;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::handlers::ConfigWrite;
use super::{Web, AGENT_MAX_CHARS, BODY_TIMEOUT, COOKIE, MAX_BODY_BYTES, MAX_HEAD_BYTES};

pub(super) fn error_body(status: u16) -> String {
    serde_json::json!({ "error": reason(status) }).to_string()
}

/// The fields of a request head the stream's gate reads.
pub(super) fn parse_head(buf: &[u8]) -> Option<Request> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Request::new(&mut headers);
    if !matches!(parsed.parse(buf), Ok(httparse::Status::Complete(_))) {
        return None;
    }
    let header = |name: &str| {
        parsed.headers.iter().find(|h| h.name.eq_ignore_ascii_case(name)).and_then(|h| std::str::from_utf8(h.value).ok()).map(str::to_string)
    };
    Some(Request {
        method: parsed.method.unwrap_or("").to_string(),
        path: parsed.path.unwrap_or("").split('?').next().unwrap_or("").to_string(),
        host: header("host"),
        origin: header("origin"),
        cookie: header("cookie").and_then(|all| cookie_value(&all)),
        user_agent: header("user-agent"),
        body: Vec::new(),
    })
}

/// The session cookie's value in a `Cookie` header.
fn cookie_value(all: &str) -> Option<String> {
    all.split(';').find_map(|pair| pair.trim().strip_prefix(&format!("{COOKIE}=")).map(str::to_string))
}

/// Whether the request head in `buf` asks for the browser's stream rather
/// than the direct link: a WebSocket upgrade of [`STREAM_PATH`].
pub fn is_stream_request(buf: &[u8]) -> bool {
    parse_head(buf).is_some_and(|r| r.path == STREAM_PATH)
}

/// Where a browser opens its stream.
pub const STREAM_PATH: &str = "/api/stream";

/// Refuse a request with `status` and close the connection.
pub(crate) async fn refuse<S: AsyncWrite + Unpin>(stream: &mut S, status: u16) {
    write_response(stream, Response::error(status)).await;
}

/// The host part of a direct endpoint URL, lowercase.
pub(super) fn endpoint_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split('/').next()?;
    let host = if let Some(v6) = authority.strip_prefix('[') { v6.split(']').next()? } else { authority.split(':').next()? };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Where the head of the request in `buf` ends, once it has.
pub fn head_len(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

/// Whether the request head in `buf` asks for a WebSocket.
pub fn is_websocket(buf: &[u8]) -> bool {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut request = httparse::Request::new(&mut headers);
    if request.parse(buf).is_err() {
        return false;
    }
    request.headers.iter().any(|h| {
        h.name.eq_ignore_ascii_case("upgrade") && std::str::from_utf8(h.value).is_ok_and(|v| v.trim().eq_ignore_ascii_case("websocket"))
    })
}

/// One parsed request.
pub(super) struct Request {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) host: Option<String>,
    pub(super) origin: Option<String>,
    pub(super) cookie: Option<String>,
    pub(super) user_agent: Option<String>,
    /// The body, read off whole and bounded (empty for a request without one).
    pub(super) body: Vec<u8>,
}

/// Parse the request whose head is in `buf` (with whatever of its body came
/// with it), reading the rest of the body from `stream`.
pub(super) async fn read_request<S: AsyncRead + Unpin>(buf: &[u8], stream: &mut S) -> Result<Request, u16> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Request::new(&mut headers);
    let head = match parsed.parse(buf) {
        Ok(httparse::Status::Complete(n)) => n,
        _ => return Err(400),
    };
    let header = |name: &str| {
        parsed.headers.iter().find(|h| h.name.eq_ignore_ascii_case(name)).and_then(|h| std::str::from_utf8(h.value).ok()).map(str::to_string)
    };
    let length: usize = match header("content-length") {
        Some(v) => v.trim().parse().map_err(|_| 400u16)?,
        None => 0,
    };
    if length > MAX_BODY_BYTES || header("transfer-encoding").is_some() {
        return Err(413);
    }
    // The body is read off whole and bounded, so the request ends cleanly
    // even for a route that does not look at it.
    let arrived = (buf.len() - head).min(length);
    let mut body = buf[head..head + arrived].to_vec();
    if arrived < length {
        let mut rest = vec![0u8; length - arrived];
        tokio::time::timeout(BODY_TIMEOUT, stream.read_exact(&mut rest)).await.map_err(|_| 408u16)?.map_err(|_| 400u16)?;
        body.extend_from_slice(&rest);
    }
    let cookie = header("cookie").and_then(|all| {
        all.split(';').find_map(|pair| pair.trim().strip_prefix(&format!("{COOKIE}=")).map(str::to_string))
    });
    Ok(Request {
        method: parsed.method.unwrap_or("").to_string(),
        path: parsed.path.unwrap_or("").split('?').next().unwrap_or("").to_string(),
        host: header("host"),
        origin: header("origin"),
        cookie,
        user_agent: header("user-agent"),
        body,
    })
}

/// A request's `User-Agent`, safe to store and show: control characters (a
/// newline above all) removed, at most [`AGENT_MAX_CHARS`] characters.
pub(super) fn clean_agent(raw: Option<&str>) -> String {
    raw.unwrap_or("").chars().filter(|c| !c.is_control()).take(AGENT_MAX_CHARS).collect()
}

/// Whether `host` (a `Host` header: name and optional port) may be served.
/// A bracketed host must be exactly an IPv6 literal and an optional port:
/// the redirect copies the header into its `Location`, so anything after the
/// `]` would reach a URL.
pub(super) fn host_allowed(host: &str, hosts: &[String]) -> bool {
    let name = if let Some(v6) = host.strip_prefix('[') {
        let Some((addr, rest)) = v6.split_once(']') else { return false };
        let port_ok = rest.is_empty() || rest.strip_prefix(':').is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        if !port_ok || addr.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        addr
    } else {
        host.rsplit_once(':').map_or(host, |(name, port)| if port.chars().all(|c| c.is_ascii_digit()) { name } else { host })
    };
    let name = name.to_ascii_lowercase();
    !name.is_empty() && (name.parse::<IpAddr>().is_ok() || name == "localhost" || hosts.contains(&name))
}

/// A response, written whole and the connection closed.
pub(super) struct Response {
    pub(super) status: u16,
    pub(super) content_type: &'static str,
    pub(super) body: Vec<u8>,
    pub(super) set_cookie: Option<String>,
    /// A config write this answer waits on, done off the bridge's thread
    /// ([`serve`](super::serve)): the answer stands only if it succeeds.
    pub(super) config_write: Option<ConfigWrite>,
}

impl Response {
    pub(super) fn new(status: u16, content_type: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self { status, content_type, body: body.into(), set_cookie: None, config_write: None }
    }

    pub(super) fn json(status: u16, body: String) -> Self {
        Self::new(status, "application/json", body)
    }

    pub(super) fn error(status: u16) -> Self {
        Self::json(status, serde_json::json!({ "error": reason(status) }).to_string())
    }
}

pub(super) fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

pub(super) async fn write_response<S: AsyncWrite + Unpin>(stream: &mut S, response: Response) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n\
         Referrer-Policy: no-referrer\r\nCross-Origin-Opener-Policy: same-origin\r\n\
         Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
         connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n",
        response.status,
        reason(response.status),
        response.content_type,
        response.body.len(),
    );
    if let Some(cookie) = response.set_cookie {
        head.push_str(&format!("Set-Cookie: {cookie}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&response.body).await;
    let _ = stream.shutdown().await;
}

pub(super) fn session_cookie(token: &str, max_age_secs: u64) -> String {
    format!("{COOKIE}={token}; Path=/; Max-Age={max_age_secs}; Secure; HttpOnly; SameSite=Strict")
}

/// Answer a plain-HTTP request that reached the TLS port with a redirect to
/// the same page over HTTPS. Nothing else is served in cleartext, and a
/// `Host` the page would refuse gets no redirect, so this is no open
/// redirector.
pub async fn redirect_to_https<S: AsyncRead + AsyncWrite + Unpin>(mut stream: S, web: &Web) {
    let Ok(Some(head)) = tokio::time::timeout(BODY_TIMEOUT, read_head(&mut stream)).await else { return };
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut request = httparse::Request::new(&mut headers);
    let host = match request.parse(&head) {
        Ok(httparse::Status::Complete(_)) => {
            request.headers.iter().find(|h| h.name.eq_ignore_ascii_case("host")).and_then(|h| std::str::from_utf8(h.value).ok()).map(str::to_string)
        }
        _ => None,
    };
    let path = request.path.filter(|p| p.starts_with('/') && !p.starts_with("//")).unwrap_or("/");
    let reply = match host.filter(|h| host_allowed(h, &web.hosts)) {
        Some(host) => {
            format!("HTTP/1.1 301 Moved Permanently\r\nLocation: https://{host}{path}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        }
        None => "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
    };
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Read until the request head is complete (with whatever followed it in the
/// same reads), or `None` past [`MAX_HEAD_BYTES`] or at the end.
pub async fn read_head<S: AsyncRead + Unpin>(stream: &mut S) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    while head_len(&buf).is_none() {
        if buf.len() >= MAX_HEAD_BYTES {
            return None;
        }
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..read]);
    }
    Some(buf)
}
