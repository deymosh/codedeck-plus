//! The signed-in browsers on disk (`web-sessions.json`): written in order
//! off the bridge's thread, read back at start with anything unusable
//! dropped.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use protocol::web::BrowserKey;

use super::{Access, Browser, Web};

/// One signed-in browser as it is kept on disk. Never a token: the `key` is
/// already the token's SHA-256, so a copy of this file cannot be replayed as
/// a cookie.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredSession {
    key: String,
    /// The browser's public key (base64url of the raw point). A record
    /// without one predates browser keys and is skipped: that browser signs
    /// in again.
    #[serde(default)]
    public_key: String,
    by: String,
    since_ms: u64,
    expires_ms: u64,
    last_seen_ms: u64,
    peer: String,
    agent: String,
}

impl Web {
    /// Write the signed-in browsers to disk, owner-only and atomically. A
    /// pending one is not written (its code is short-lived and useless after
    /// a restart), and no token ever is — only the key's SHA-256.
    pub(super) fn persist(&self) {
        let mut sessions: Vec<StoredSession> = self
            .browsers
            .borrow()
            .iter()
            .filter_map(|(key, browser)| match &browser.access {
                Access::SignedIn { by, since_ms, expires_ms } => Some(StoredSession {
                    key: key.clone(),
                    public_key: browser.key.to_base64url(),
                    by: by.clone(),
                    since_ms: *since_ms,
                    expires_ms: *expires_ms,
                    last_seen_ms: browser.last_seen_ms,
                    peer: browser.peer.to_string(),
                    agent: browser.agent.clone(),
                }),
                Access::Pending { .. } => None,
            })
            .collect();
        sessions.sort_by(|a, b| a.since_ms.cmp(&b.since_ms).then_with(|| a.key.cmp(&b.key)));
        let Ok(json) = serde_json::to_vec_pretty(&sessions) else { return };
        self.writer.write(self.sessions_path.clone(), json);
    }
}

/// The signed-in browsers a previous run left in `path`, expired ones
/// dropped. A missing or unreadable file is an empty set, with a warning: a
/// page that will not start is worse than one whose browsers sign in again.
pub(super) fn load_sessions(path: &Path, now: u64) -> HashMap<String, Browser> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return HashMap::new(),
        Err(e) => {
            log::warn!("[Web] cannot read {}: {e}; starting with no signed-in browsers", path.display());
            return HashMap::new();
        }
    };
    let stored: Vec<StoredSession> = match serde_json::from_str(&raw) {
        Ok(stored) => stored,
        Err(e) => {
            log::warn!("[Web] ignoring {}: {e}; starting with no signed-in browsers", path.display());
            return HashMap::new();
        }
    };
    let mut browsers = HashMap::new();
    let mut order = 1;
    for session in stored {
        // A key is always 64 hex characters; anything else is not one this
        // page wrote, so it is dropped rather than trusted.
        let Ok(peer) = session.peer.parse::<IpAddr>() else { continue };
        let Some(key) = BrowserKey::parse(&session.public_key) else { continue };
        let access = Access::SignedIn { by: session.by, since_ms: session.since_ms, expires_ms: session.expires_ms };
        let browser = Browser { access, key, peer, order, agent: session.agent, last_seen_ms: session.last_seen_ms };
        if browser.lapses_ms() <= now || session.key.len() != 64 {
            continue;
        }
        browsers.insert(session.key, browser);
        order += 1;
    }
    browsers
}

/// Writes files in order on a thread of its own. The bridge runs on one
/// thread, and a write ends in an fsync that a slow disk (or a Docker
/// Desktop volume) can hold for tens of milliseconds — time every relay and
/// phone link would otherwise wait. Writes keep their order, so the file on
/// disk is always the latest one handed over.
pub(super) struct Writer {
    tx: std::sync::mpsc::Sender<WriterJob>,
}

enum WriterJob {
    Write(PathBuf, Vec<u8>),
    /// Answered once every earlier write is done (tests).
    #[cfg(test)]
    Flush(std::sync::mpsc::Sender<()>),
}

impl Writer {
    pub(super) fn spawn() -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<WriterJob>();
        let spawned = std::thread::Builder::new().name("codedeck-web-writer".into()).spawn(move || {
            for job in rx {
                match job {
                    WriterJob::Write(path, bytes) => {
                        if let Err(e) = crate::state::write_private(&path, &bytes) {
                            log::warn!("[Web] cannot write {}: {e}", path.display());
                        }
                    }
                    #[cfg(test)]
                    WriterJob::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        if let Err(e) = spawned {
            log::warn!("[Web] no writer thread ({e}); signed-in browsers will not survive a restart");
        }
        Self { tx }
    }

    fn write(&self, path: PathBuf, bytes: Vec<u8>) {
        let _ = self.tx.send(WriterJob::Write(path, bytes));
    }

    #[cfg(test)]
    pub(super) fn flush(&self) {
        let (done, wait) = std::sync::mpsc::channel();
        if self.tx.send(WriterJob::Flush(done)).is_ok() {
            let _ = wait.recv();
        }
    }
}
