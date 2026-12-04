//! The bridge's web page: what the bridge is doing, for a browser on the
//! machine, the LAN or a VPN.
//!
//! It is served on the direct link's `wss://` listener — the same port and
//! the same self-signed certificate (whose SHA-256 the heartbeat already
//! carries, so a paired phone can show what the browser should see). A
//! request that asks for a WebSocket goes on to the direct link as before;
//! any other is a page request, handled here. Nothing is served in
//! cleartext: the onion listener (plain `ws://` on loopback, for Tor) serves
//! no page.
//!
//! A browser signs in with the owner's phone, never with a password: the page
//! shows a short code (and a QR of it), and a paired phone sends that code as
//! a signed command, which the engine matches (`engine::web`). Until then the
//! browser sees only the sign-in page. The session lives in a cookie the
//! server alone can read, and only HTTPS carries it (`__Host-`, `Secure`,
//! `HttpOnly`, `SameSite=Strict`); it lapses after 30 days. Signed-in
//! browsers survive a restart — they are kept in `<home>/web-sessions.json`,
//! keyed by the SHA-256 of the cookie's value so the file holds no token a
//! copy could be replayed from — and signing out or revoking ends one.
//!
//! Signed in, the page can also read and change a little: `GET /api/browsers`
//! lists the signed-in browsers and `POST /api/browsers/sign-out` ends one;
//! `GET /api/devices` shows the paired identities and their clients;
//! `GET /api/config` shows the config as it is in effect and
//! `POST /api/config` changes the safe set of keys (never a path or a
//! listener).
//!
//! Hardening, since a LAN or VPN is not a trusted place:
//! - the `Host` must be an IP address, `localhost`, or a host the direct
//!   link's endpoints name — a DNS name an attacker points at this machine
//!   is refused (and its certificate would not match anyway);
//! - every `POST` must carry an `Origin` equal to the page's own;
//! - every response forbids framing, sniffing, referrers, caching and any
//!   script, style or connection not from the page itself (CSP);
//! - sign-in starts are rate-limited per address, pending codes and
//!   sessions are capped, and requests are bounded in size and time.
//!
//! The page never shows a secret: what it reads is the heartbeat, which by
//! protocol carries credential status and never a credential.
//!
//! The state lives here; the parts are `http` (reading a request, writing a
//! response), `auth` (sign-in and sign-out), `store` (the browsers file),
//! `streams` (the browsers' open streams) and `handlers` (each answer).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use bridge_core::{Input, PairedPhone};
use protocol::web::BrowserKey;
use serde_json::Value;
use tokio::sync::mpsc;

mod auth;
mod handlers;
mod http;
mod store;
mod streams;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) use auth::rate_key;
pub(crate) use handlers::write_config_now;
pub use handlers::serve;
pub(crate) use http::refuse;
pub use http::{head_len, is_stream_request, is_websocket, read_head, redirect_to_https, STREAM_PATH};
use http::endpoint_host;
use store::{load_sessions, Writer};

/// Largest request head accepted (request line and headers).
pub const MAX_HEAD_BYTES: usize = 16 * 1024;
/// Largest request body accepted; the page only ever posts a few fields.
const MAX_BODY_BYTES: usize = 16 * 1024;
/// How long a request has to arrive whole once its head has.
const BODY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a sign-in code shown on the page can be approved.
pub const PENDING_TTL_MS: u64 = 5 * 60 * 1000;
/// How long a signed-in browser stays signed in, at most.
const SESSION_TTL_MS: u64 = 30 * 24 * 3600 * 1000;
/// How long a signed-in browser stays signed in without signing anything: a
/// browser left behind lapses well before its 30 days.
pub(crate) const IDLE_TTL_MS: u64 = 7 * 24 * 3600 * 1000;
/// Streams one browser may hold open (its tabs).
const MAX_STREAMS_PER_BROWSER: usize = 4;
/// Streams open at once, every browser together.
const MAX_STREAMS: usize = 16;
/// How often a signed-in browser's `lastSeenMs` is written to disk at most;
/// a request touches it in memory every time, but the file no more often.
const LAST_SEEN_WRITE_MS: u64 = 60 * 1000;
/// Pending sign-ins kept at once; the oldest goes first past it. The
/// engine keeps as many codes, and is told of every one dropped here, so a
/// phone is never told it let in a browser this page no longer knows.
const MAX_PENDING: usize = bridge_core::MAX_WEB_SIGN_IN_CODES;
/// Signed-in browsers kept at once; the oldest goes first past it.
const MAX_SESSIONS: usize = 64;
/// Sign-in starts allowed per address per minute.
const STARTS_PER_MINUTE: u32 = 10;
/// Addresses whose sign-in starts are counted at once; the oldest windows go
/// first past it, so the count costs bounded memory whatever the peers.
const MAX_START_WINDOWS: usize = 4096;
/// The session cookie. `__Host-` makes the browser keep it only when it was
/// set over HTTPS, for the whole site, by this exact host.
const COOKIE: &str = "__Host-codedeck";
/// The characters a sign-in code is drawn from: no 0/O, 1/I/L, so it can be
/// read off a screen and typed on a phone without doubt.
const CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
/// How many hex characters of a browser's public id there are.
const ID_LEN: usize = protocol::web::BROWSER_ID_LEN;
/// Longest `User-Agent` kept for a browser; the header is the client's, so it
/// is bounded before it is stored or shown.
const AGENT_MAX_CHARS: usize = 120;

const INDEX_HTML: &str = include_str!("../web/index.html");
const JS: &str = "text/javascript; charset=utf-8";
/// The page's own files, compiled in: path, content type, body. They are
/// served before sign-in (the page is what signs in); index.html says the
/// order its scripts run in.
const PAGE_FILES: &[(&str, &str, &[u8])] = &[
    ("/", "text/html; charset=utf-8", INDEX_HTML.as_bytes()),
    ("/app.css", "text/css; charset=utf-8", include_bytes!("../web/app.css")),
    ("/favicon.png", "image/png", include_bytes!("../web/favicon.png")),
    ("/steps.js", JS, include_bytes!("../web/steps.js")),
    ("/dock.js", JS, include_bytes!("../web/dock.js")),
    ("/revert.js", JS, include_bytes!("../web/revert.js")),
    ("/page.js", JS, include_bytes!("../web/page.js")),
    ("/signin.js", JS, include_bytes!("../web/signin.js")),
    ("/link.js", JS, include_bytes!("../web/link.js")),
    ("/sessions.js", JS, include_bytes!("../web/sessions.js")),
    ("/upload.js", JS, include_bytes!("../web/upload.js")),
    ("/transcript.js", JS, include_bytes!("../web/transcript.js")),
    ("/tabs.js", JS, include_bytes!("../web/tabs.js")),
    ("/app.js", JS, include_bytes!("../web/app.js")),
];

/// Page requests served at once; past it a request is answered 503.
const MAX_PAGE_REQUESTS: usize = 16;

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Where one browser stands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Access {
    /// Showing `code`, waiting for a phone to send it.
    Pending { code: String, expires_ms: u64 },
    /// Signed in by `by` (the identity that approved it).
    SignedIn { by: String, since_ms: u64, expires_ms: u64 },
}

#[derive(Debug, Clone)]
struct Browser {
    access: Access,
    /// The key the browser made for this sign-in, sent with its start: every
    /// frame on its stream must be signed by it. Its id is the browser's.
    key: BrowserKey,
    peer: IpAddr,
    /// When it got where it stands, as a count: what the caps drop the
    /// lowest of (a clock can give two browsers the same millisecond).
    order: u64,
    /// The `User-Agent` of the request that started the sign-in, cleaned
    /// (control characters stripped, at most [`AGENT_MAX_CHARS`]). Shown on
    /// the page so the owner can tell one browser from another.
    agent: String,
    /// When it last signed something on its stream: only a signature moves
    /// it, so a copied cookie cannot keep a sign-in alive. Kept in memory on
    /// every one, written at most every [`LAST_SEEN_WRITE_MS`].
    last_seen_ms: u64,
}

impl Browser {
    /// When it stops being let in: a pending code's lapse, or for a signed-in
    /// browser the sooner of its 30 days and [`IDLE_TTL_MS`] since it last
    /// signed anything.
    fn lapses_ms(&self) -> u64 {
        match self.access {
            Access::Pending { expires_ms, .. } => expires_ms,
            Access::SignedIn { expires_ms, .. } => expires_ms.min(self.last_seen_ms.saturating_add(IDLE_TTL_MS)),
        }
    }
}

/// A browser allowed to open a stream: its cookie names a signed-in one.
#[derive(Debug)]
pub(crate) struct StreamGrant {
    /// The SHA-256 of its cookie: how the page finds it again.
    pub key: String,
    /// Its public id.
    pub id: String,
    /// The npub of the identity that let it in.
    pub by: String,
    pub browser_key: BrowserKey,
}

/// An open stream as its server holds it: its number, its lane, and the cell
/// the page leaves its closing reason in.
pub(crate) type OpenStream = (u64, Rc<crate::direct::FrameLane>, Rc<Cell<&'static str>>);

/// One open stream of a browser.
struct WebStream {
    /// The browser's cookie hash.
    key: String,
    id: String,
    lane: Rc<crate::direct::FrameLane>,
    /// Why the page closed it, for its `CLOSED` frame.
    reason: Rc<Cell<&'static str>>,
}

/// What the page's config API needs: where `config.json` lives, and the view
/// of the config as it is in effect (flags and environment already applied).
#[derive(Clone, Default)]
pub struct ConfigView {
    pub path: PathBuf,
    pub fields: Vec<Value>,
}

/// A paired phone as the devices API shows it: the identity, its label and
/// each client's key expiry. Never a secret — a session key's public half is
/// not shown either, since only its lapse matters to the page.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub npub: String,
    pub label: String,
    pub paired_at: String,
    pub clients: Vec<ClientView>,
}

/// One client of a paired identity.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientView {
    /// When the client's session key lapses (seconds since the Unix epoch).
    pub expires_at: u64,
    /// Until when (ms) the client counts as present.
    pub present_until_ms: u64,
}

/// The page's state: the latest heartbeat and the browsers it knows.
pub struct Web {
    machine_npub: String,
    /// Host names (lowercase, no port) a request may name besides an IP
    /// address and `localhost`.
    hosts: Vec<String>,
    /// By the SHA-256 of the cookie's value, so the table holds no token a
    /// memory dump could replay.
    browsers: RefCell<HashMap<String, Browser>>,
    /// Sign-in starts in the current minute, by [`rate_key`].
    starts: RefCell<HashMap<IpAddr, (u64, u32)>>,
    /// The next [`Browser::order`].
    order: Cell<u64>,
    inputs: mpsc::UnboundedSender<Input>,
    /// Where the signed-in browsers are kept between restarts.
    sessions_path: PathBuf,
    /// The config file the config API writes.
    config_file: PathBuf,
    /// The config as it is in effect, for the config API to show.
    config_fields: RefCell<Vec<Value>>,
    /// The paired identities, refreshed whenever the heartbeat is.
    devices: RefCell<Vec<DeviceView>>,
    /// When `lastSeenMs` was last written to disk.
    last_persist_ms: Cell<u64>,
    /// Where the browsers file is written, off the bridge's thread.
    writer: Writer,
    /// Page requests being served now ([`MAX_PAGE_REQUESTS`]).
    serving: Cell<usize>,
    /// The browsers' open streams, by a number of their own.
    streams: RefCell<HashMap<u64, WebStream>>,
    next_stream: Cell<u64>,
    /// The clock (ms since the Unix epoch); a test moves it.
    clock: Box<dyn Fn() -> u64>,
}

impl Web {
    pub fn new(
        machine_npub: String,
        endpoints: &[String],
        inputs: mpsc::UnboundedSender<Input>,
        home: &Path,
        config: ConfigView,
    ) -> Rc<Self> {
        Self::with_clock(machine_npub, endpoints, inputs, home, config, Box::new(now_ms))
    }

    pub(crate) fn with_clock(
        machine_npub: String,
        endpoints: &[String],
        inputs: mpsc::UnboundedSender<Input>,
        home: &Path,
        config: ConfigView,
        clock: Box<dyn Fn() -> u64>,
    ) -> Rc<Self> {
        let hosts = endpoints.iter().filter_map(|url| endpoint_host(url)).collect();
        let sessions_path = home.join("web-sessions.json");
        let browsers = load_sessions(&sessions_path, clock());
        let order = browsers.values().map(|b| b.order).max().unwrap_or(0) + 1;
        if !browsers.is_empty() {
            log::info!("[Web] {} signed-in browser(s) restored from {}", browsers.len(), sessions_path.display());
        }
        Rc::new(Self {
            machine_npub,
            hosts,
            browsers: RefCell::new(browsers),
            starts: RefCell::default(),
            order: Cell::new(order),
            inputs,
            sessions_path,
            config_file: config.path,
            config_fields: RefCell::new(config.fields),
            devices: RefCell::default(),
            last_persist_ms: Cell::new(0),
            writer: Writer::spawn(),
            serving: Cell::new(0),
            streams: RefCell::default(),
            next_stream: Cell::new(1),
            clock,
        })
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    /// The machine this page belongs to (its npub): part of every signed
    /// input, so a signature for another bridge is good for nothing here.
    pub(crate) fn machine(&self) -> &str {
        &self.machine_npub
    }

    /// Where a browser's verified commands go: the engine's inputs.
    pub(crate) fn inputs(&self) -> &mpsc::UnboundedSender<Input> {
        &self.inputs
    }

    /// The paired identities, refreshed alongside the heartbeat: what the
    /// devices API shows. Only what is not a secret goes in.
    ///
    /// Every call carries the engine's whole paired set (it loads it before
    /// emitting anything), so a browser whose identity is not in it is
    /// signed out here: one restored from disk after its phone was unpaired
    /// while the bridge was down saw no unpair effect, and would otherwise
    /// read as signed in, yet be refused everything, until its sign-in
    /// lapsed. The page's own empty set before the first call signs no one
    /// out — nothing is swept until this runs.
    pub fn set_devices(&self, phones: &[PairedPhone]) {
        let devices = phones
            .iter()
            .map(|phone| DeviceView {
                npub: phone.npub.clone(),
                label: phone.label.clone(),
                paired_at: phone.paired_at.clone(),
                clients: phone
                    .clients
                    .iter()
                    .map(|client| ClientView { expires_at: client.key.expires_at, present_until_ms: client.present_until_ms })
                    .collect(),
            })
            .collect();
        *self.devices.borrow_mut() = devices;
        let unpaired: Vec<String> = self
            .browsers
            .borrow()
            .iter()
            .filter(|(_, b)| matches!(&b.access, Access::SignedIn { by, .. } if !self.is_paired(by)))
            .map(|(key, _)| key.clone())
            .collect();
        if !unpaired.is_empty() {
            log::info!("[Web] {} browser(s) signed out: the identity that let them in is no longer paired", unpaired.len());
        }
        for key in unpaired {
            self.sign_out(&key);
        }
    }
}
