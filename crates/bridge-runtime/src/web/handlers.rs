//! The page's answers: the files it is made of, starting a sign-in, its QR
//! and signing out over plain requests, and the requests a signed-in
//! browser sends on its stream (devices, config).

use std::net::IpAddr;
use std::path::PathBuf;

use protocol::web::BrowserKey;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

use super::http::{clean_agent, error_body, host_allowed, read_request, session_cookie, write_response, Request, Response};
use super::{
    Access, Browser, Web, APP_CSS, APP_JS, DOCK_JS, FAVICON_PNG, INDEX_HTML, MAX_PAGE_REQUESTS, PENDING_TTL_MS, REVERT_JS,
    SESSION_TTL_MS, STEPS_JS,
};

impl Web {
    /// The listeners in effect, from the config the page shows.
    fn listeners(&self) -> crate::config::WebListeners {
        let fields = self.config_fields.borrow();
        let running = |key: &str| fields.iter().any(|f| f["key"] == key && !f["value"].is_null());
        crate::config::WebListeners { direct: running("direct.listen"), onion: running("direct.onionListen") }
    }

    /// The paired identities, for the `devices` page request.
    fn devices_json(&self) -> String {
        serde_json::json!({ "devices": self.devices.borrow().clone() }).to_string()
    }

    /// The config as it is in effect, for the `config` page request.
    fn config_json(&self) -> String {
        serde_json::json!({ "fields": self.config_fields.borrow().clone() }).to_string()
    }

    /// Apply a `config-set` page request's body: only safe-set keys, each validated,
    /// then written to the config file keeping every other key. `by` is the
    /// approver's npub, for the log line (key names only, never a value).
    fn apply_config(&self, body: &[u8], by: &str) -> Response {
        let Ok(doc) = serde_json::from_slice::<Value>(body) else { return Response::error(400) };
        let Some(obj) = doc.as_object() else { return Response::error(400) };
        if obj.keys().any(|key| key != "set") {
            return Response::error(400);
        }
        let empty = serde_json::Map::new();
        let set = match obj.get("set") {
            None => &empty,
            Some(Value::Object(map)) => map,
            Some(_) => return Response::error(400),
        };
        let mut changes: Vec<(String, Option<Value>)> = Vec::new();
        for (key, value) in set {
            if !crate::config::WEB_EDITABLE.contains(&key.as_str()) {
                return bad_request(key, "not a setting the page may change");
            }
            if let Err(message) = crate::config::validate_web_value(key, value, self.listeners()) {
                return bad_request(key, &message);
            }
            changes.push((key.clone(), Some(value.clone())));
        }
        if changes.is_empty() {
            return bad_request("", "nothing to change");
        }
        let mut response = Response::json(200, serde_json::json!({ "ok": true, "restartNeeded": true }).to_string());
        response.config_write = Some(ConfigWrite { path: self.config_file.clone(), changes, by: by[..8.min(by.len())].to_string() });
        response
    }

    /// Answer a page request (its `body`, already verified) from browser
    /// `by`'s stream: `{status, body}`, and a config write to make first
    /// when it changes the config.
    pub(crate) fn page_request(&self, body: &str, by: &str) -> (u16, String, Option<ConfigWrite>) {
        // Only for a browser whose identity is still paired: one restored
        // from disk after its phone was unpaired must not reach the config
        // before the engine has ended it.
        if !self.is_paired(by) {
            return (403, error_body(403), None);
        }
        let Ok(doc) = serde_json::from_str::<Value>(body) else { return (400, error_body(400), None) };
        match doc.get("type").and_then(Value::as_str) {
            Some("devices") => (200, self.devices_json(), None),
            Some("config") => (200, self.config_json(), None),
            Some("config-set") => {
                let set = serde_json::json!({ "set": doc.get("set").cloned().unwrap_or(Value::Null) });
                let mut response = self.apply_config(set.to_string().as_bytes(), by);
                let write = response.config_write.take();
                (response.status, String::from_utf8(response.body).unwrap_or_default(), write)
            }
            _ => (400, error_body(400), None),
        }
    }
}

/// Make a validated config write, off the bridge's thread: `{status, body}`.
pub(crate) async fn write_config_now(write: ConfigWrite) -> (u16, String) {
    let response = write_config(write).await;
    (response.status, String::from_utf8(response.body).unwrap_or_default())
}

/// Config-file changes the page validated, still to be written.
pub(crate) struct ConfigWrite {
    pub(super) path: PathBuf,
    pub(super) changes: Vec<(String, Option<Value>)>,
    /// Who asked, for the log line (an npub prefix).
    by: String,
}

/// Serve one page request whose head is in `buf`, from a browser at `peer`.
pub async fn serve<S: AsyncRead + AsyncWrite + Unpin>(buf: &[u8], mut stream: S, peer: IpAddr, web: &Web) {
    // The page shares the bridge's one thread with the relays, the engine
    // and the phones' links: past this many requests at once, a page request
    // is turned away rather than let it queue work in front of theirs.
    if web.serving.get() >= MAX_PAGE_REQUESTS {
        write_response(&mut stream, Response::error(503)).await;
        return;
    }
    web.serving.set(web.serving.get() + 1);
    let mut response = match read_request(buf, &mut stream).await {
        Ok(request) => route(&request, peer, web),
        Err(status) => Response::error(status),
    };
    if let Some(write) = response.config_write.take() {
        response = write_config(write).await;
    }
    web.serving.set(web.serving.get() - 1);
    write_response(&mut stream, response).await;
}

/// Write validated config changes on the blocking pool: a write ends in an
/// fsync, which on a slow disk would stall every phone's traffic for as long
/// if it ran on the bridge's thread.
async fn write_config(write: ConfigWrite) -> Response {
    let ConfigWrite { path, changes, by } = write;
    let keys: Vec<String> = changes.iter().map(|(key, _)| key.clone()).collect();
    match tokio::task::spawn_blocking(move || crate::config::write_web_settings(&path, &changes)).await {
        Ok(Ok(())) => {
            log::info!("[Web] config changed by {by}: keys {}", keys.join(", "));
            Response::json(200, serde_json::json!({ "ok": true, "restartNeeded": true }).to_string())
        }
        Ok(Err(err)) => {
            log::warn!("[Web] config write failed: {err}");
            Response::error(500)
        }
        Err(err) => {
            log::warn!("[Web] config write did not run: {err}");
            Response::error(500)
        }
    }
}

pub(super) fn route(request: &Request, peer: IpAddr, web: &Web) -> Response {
    let Some(host) = request.host.as_deref().filter(|h| host_allowed(h, &web.hosts)) else {
        return Response::error(403);
    };
    if request.method == "POST" && request.origin.as_deref() != Some(&format!("https://{host}")) {
        return Response::error(403);
    }
    let browser = web.browser(request.cookie.as_deref());
    let now = web.now();
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/") => Response::new(200, "text/html; charset=utf-8", INDEX_HTML),
        ("GET", "/app.js") => Response::new(200, "text/javascript; charset=utf-8", APP_JS),
        ("GET", "/steps.js") => Response::new(200, "text/javascript; charset=utf-8", STEPS_JS),
        ("GET", "/dock.js") => Response::new(200, "text/javascript; charset=utf-8", DOCK_JS),
        ("GET", "/revert.js") => Response::new(200, "text/javascript; charset=utf-8", REVERT_JS),
        ("GET", "/app.css") => Response::new(200, "text/css; charset=utf-8", APP_CSS),
        ("GET", "/favicon.png") => Response::new(200, "image/png", FAVICON_PNG),
        ("GET", "/api/me") => Response::json(200, me_json(browser.as_ref().map(|(_, b)| b), &web.machine_npub, now)),
        ("POST", "/api/sign-in") => {
            let Some(key) = sign_in_key(&request.body) else { return Response::error(400) };
            match web.start_sign_in(peer, &clean_agent(request.user_agent.as_deref()), key) {
                Some((token, code)) => {
                    let mut response = Response::json(200, serde_json::json!({ "state": "pending", "code": code, "expiresInMs": PENDING_TTL_MS }).to_string());
                    response.set_cookie = Some(session_cookie(&token, SESSION_TTL_MS / 1000));
                    response
                }
                None => Response::error(429),
            }
        }
        ("GET", "/api/sign-in/qr.svg") => match browser {
            Some((_, Browser { access: Access::Pending { code, .. }, .. })) => {
                let url = format!("codedeck://web-sign-in?machine={}&code={code}", web.machine_npub);
                match crate::qr::svg(&url) {
                    Some(svg) => Response::new(200, "image/svg+xml", svg),
                    None => Response::error(404),
                }
            }
            _ => Response::error(404),
        },
        // Ending its own sign-in is the one thing a cookie alone may do.
        ("POST", "/api/sign-out") => {
            if let Some((key, _)) = browser {
                web.sign_out(&key);
            }
            let mut response = Response::json(200, me_json(None, &web.machine_npub, now));
            response.set_cookie = Some(session_cookie("", 0));
            response
        }
        (_, "/" | "/app.js" | "/steps.js" | "/dock.js" | "/revert.js" | "/app.css" | "/favicon.png" | "/api/me" | "/api/sign-in" | "/api/sign-in/qr.svg" | "/api/sign-out") => Response::error(405),
        _ => Response::error(404),
    }
}

/// The browser's public key a sign-in start carries (`{"key": …}`), or
/// `None` when it carries none a browser could sign with.
fn sign_in_key(body: &[u8]) -> Option<BrowserKey> {
    let doc: Value = serde_json::from_slice(body).ok()?;
    BrowserKey::parse(doc.get("key")?.as_str()?)
}

/// A 400 naming the setting at fault, so the page can point at it.
fn bad_request(key: &str, message: &str) -> Response {
    Response::json(400, serde_json::json!({ "error": message, "key": key }).to_string())
}

/// What `GET /api/me` answers: where the browser stands, and what it needs
/// to sign on its stream — the machine and its own id.
fn me_json(browser: Option<&Browser>, machine: &str, now: u64) -> String {
    match browser {
        Some(Browser { access: Access::Pending { code, expires_ms }, key, .. }) => serde_json::json!({
            "state": "pending", "code": code, "expiresInMs": expires_ms.saturating_sub(now), "machine": machine, "id": key.id(),
        }),
        Some(browser @ Browser { access: Access::SignedIn { by, since_ms, .. }, key, .. }) => serde_json::json!({
            "state": "signed-in", "by": by, "since": since_ms, "lapses": browser.lapses_ms(), "machine": machine, "id": key.id(),
        }),
        None => serde_json::json!({ "state": "signed-out", "machine": machine }),
    }
    .to_string()
}
