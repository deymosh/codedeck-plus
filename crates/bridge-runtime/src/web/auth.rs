//! Browser sign-in: the code a paired phone approves, the cookie that names
//! the browser, the rate limit and caps on starts, and signing out.

use std::collections::HashMap;
use std::net::IpAddr;

use base64::Engine as _;
use bridge_core::Input;
use protocol::events::WebBrowserInfo;
use protocol::web::BrowserKey;
use sha2::{Digest, Sha256};

use super::{
    Access, Browser, Web, CODE_ALPHABET, ID_LEN, LAST_SEEN_WRITE_MS, MAX_PENDING, MAX_SESSIONS, MAX_START_WINDOWS, PENDING_TTL_MS,
    SESSION_TTL_MS, STARTS_PER_MINUTE,
};

impl Web {
    /// A phone of `by` sent `code`, and the engine matched it to a code this
    /// page showed: that browser is signed in.
    pub fn signed_in(&self, code: &str, by: &str) {
        let now = self.now();
        {
            let mut browsers = self.browsers.borrow_mut();
            for browser in browsers.values_mut() {
                if matches!(&browser.access, Access::Pending { code: c, .. } if c == code) {
                    log::info!("[Web] A browser at {} signed in", browser.peer);
                    browser.access = Access::SignedIn { by: by.to_string(), since_ms: now, expires_ms: now + SESSION_TTL_MS };
                    browser.last_seen_ms = now;
                    // The session's age is from its sign-in, so the cap below
                    // drops the longest signed in, never the one just let in.
                    browser.order = self.next_order();
                }
            }
            evict_oldest(&mut browsers, MAX_SESSIONS, |b| matches!(b.access, Access::SignedIn { .. }));
        }
        self.close_orphan_streams();
        self.persist();
    }

    /// The browser a cookie names, by its key, unless it has lapsed — a
    /// lapsed one is ended here. A cookie alone never moves `lastSeenMs`:
    /// only a signature does ([`Self::seen`]).
    pub(super) fn browser(&self, token: Option<&str>) -> Option<(String, Browser)> {
        self.by_key(&token_key(token?))
    }

    /// [`Self::browser`], by the cookie's hash.
    pub(super) fn by_key(&self, key: &str) -> Option<(String, Browser)> {
        let lapsed = self.browsers.borrow().get(key)?.lapses_ms() <= self.now();
        if lapsed {
            self.sign_out_for(key, protocol::web::closed::EXPIRED);
            return None;
        }
        self.browsers.borrow().get(key).map(|b| (key.to_string(), b.clone()))
    }

    /// The browser `key` signed a frame: it is in use, so its idle limit
    /// starts again. The file follows at most once a minute.
    pub(crate) fn seen(&self, key: &str) {
        let now = self.now();
        if let Some(browser) = self.browsers.borrow_mut().get_mut(key) {
            browser.last_seen_ms = now;
        }
        if now.saturating_sub(self.last_persist_ms.get()) >= LAST_SEEN_WRITE_MS {
            self.last_persist_ms.set(now);
            self.persist();
        }
    }

    /// Start a sign-in for a browser at `peer` (its `User-Agent` is `agent`)
    /// holding `key`: a new code, and the cookie that names it. The key is
    /// bound here, before any phone sees the code, so the code an identity
    /// approves names exactly one key. `None` when the address started too
    /// many lately.
    pub(super) fn start_sign_in(&self, peer: IpAddr, agent: &str, key: BrowserKey) -> Option<(String, String)> {
        let now = self.now();
        {
            let mut starts = self.starts.borrow_mut();
            starts.retain(|_, (window, _)| now - *window < 60_000);
            let key = rate_key(peer);
            while !starts.contains_key(&key) && starts.len() >= MAX_START_WINDOWS {
                let Some(oldest) = starts.iter().min_by_key(|(_, (window, _))| *window).map(|(k, _)| *k) else { break };
                starts.remove(&oldest);
            }
            let entry = starts.entry(key).or_insert((now, 0));
            if entry.1 >= STARTS_PER_MINUTE {
                return None;
            }
            entry.1 += 1;
        }
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let code = new_code();
        let expires_ms = now + PENDING_TTL_MS;
        let mut browsers = self.browsers.borrow_mut();
        browsers.retain(|_, b| b.lapses_ms() > now);
        let browser = Browser {
            access: Access::Pending { code: code.clone(), expires_ms },
            key,
            peer,
            order: self.next_order(),
            agent: agent.to_string(),
            last_seen_ms: now,
        };
        browsers.insert(token_key(&token), browser);
        let _ = self.inputs.send(Input::WebSignInPending { code: code.clone(), expires_ms });
        // Pending browsers are not written to disk, so a dropped one needs no
        // persist — but the file may have lost an expired signed-in one above.
        for dropped in evict_oldest(&mut browsers, MAX_PENDING, |b| matches!(b.access, Access::Pending { .. })) {
            self.withdraw(&dropped);
        }
        drop(browsers);
        // A lapsed signed-in browser reaped above may still hold a stream.
        self.close_orphan_streams();
        Some((token, code))
    }

    pub(super) fn sign_out(&self, key: &str) {
        self.sign_out_for(key, protocol::web::closed::SIGNED_OUT);
    }

    /// End the browser `key`: its record, its code if it was showing one,
    /// and its streams, each closed with `reason`.
    fn sign_out_for(&self, key: &str, reason: &'static str) {
        let removed = self.browsers.borrow_mut().remove(key);
        if let Some(browser) = removed {
            self.withdraw(&browser);
            self.persist();
        }
        let ended: Vec<u64> = self.streams.borrow().iter().filter(|(_, s)| s.key == key).map(|(n, _)| *n).collect();
        for n in ended {
            self.end_stream(n, reason);
        }
    }

    /// Sign out the browser whose id (the first `ID_LEN` hex characters of
    /// its key) is `id`; false when no signed-in browser has it. Any
    /// signed-in browser may sign out any other: they are all the owner's.
    /// The engine asks for this on `web-browser-sign-out`, and the page's own
    /// API on `POST /api/browsers/sign-out` — one path, so the two cannot
    /// end different browsers.
    pub fn revoke(&self, id: &str) -> bool {
        if id.len() != ID_LEN {
            return false;
        }
        let key = self
            .browsers
            .borrow()
            .iter()
            .find(|(_, browser)| browser.key.id() == id && matches!(browser.access, Access::SignedIn { .. }))
            .map(|(key, _)| key.clone());
        match key {
            Some(key) => {
                self.sign_out(&key);
                true
            }
            None => false,
        }
    }

    /// Sign out every browser the identity `by` (an npub) let in: it is no
    /// longer paired, and what it let in goes with it.
    pub fn end_by(&self, by: &str) {
        let keys: Vec<String> = self
            .browsers
            .borrow()
            .iter()
            .filter(|(_, b)| matches!(&b.access, Access::SignedIn { by: approver, .. } if approver == by))
            .map(|(key, _)| key.clone())
            .collect();
        if !keys.is_empty() {
            log::info!("[Web] {} browser(s) signed out: the identity that let them in was unpaired", keys.len());
        }
        for key in keys {
            self.sign_out(&key);
        }
    }

    fn next_order(&self) -> u64 {
        let order = self.order.get();
        self.order.set(order + 1);
        order
    }

    /// The page stopped showing a pending browser's code: the engine must not
    /// let a phone use it.
    fn withdraw(&self, browser: &Browser) {
        if let Access::Pending { code, .. } = &browser.access {
            let _ = self.inputs.send(Input::WebSignInWithdrawn { code: code.clone() });
        }
    }

    /// The signed-in browsers, oldest signed in first: what a
    /// `web-browsers-request` is answered with, from a phone or a browser.
    /// `expiresMs` is when each actually lapses — the sooner of its 30 days
    /// and its idle limit. A browser whose sign-in has lapsed is left out: it
    /// is only reaped when it next asks for something, and until then it is
    /// not signed in.
    pub fn browsers(&self) -> Vec<WebBrowserInfo> {
        let now = self.now();
        let mut rows: Vec<(u64, WebBrowserInfo)> = self
            .browsers
            .borrow()
            .values()
            .filter(|browser| browser.lapses_ms() > now)
            .filter_map(|browser| match &browser.access {
                Access::SignedIn { by, since_ms, .. } => Some((
                    browser.order,
                    WebBrowserInfo {
                        id: browser.key.id(),
                        by: by.clone(),
                        since_ms: *since_ms,
                        last_seen_ms: browser.last_seen_ms,
                        expires_ms: browser.lapses_ms(),
                        peer: browser.peer.to_string(),
                        agent: browser.agent.clone(),
                    },
                )),
                Access::Pending { .. } => None,
            })
            .collect();
        rows.sort_by_key(|(order, _)| *order);
        rows.into_iter().map(|(_, info)| info).collect()
    }
}

/// Drop the oldest browsers matching `which` until at most `cap` of them are
/// left, and return them.
fn evict_oldest(browsers: &mut HashMap<String, Browser>, cap: usize, which: impl Fn(&Browser) -> bool) -> Vec<Browser> {
    let mut dropped = Vec::new();
    loop {
        let matching: Vec<(&String, &Browser)> = browsers.iter().filter(|(_, b)| which(b)).collect();
        if matching.len() <= cap {
            return dropped;
        }
        let Some(oldest) = matching.iter().min_by_key(|(_, b)| b.order).map(|(k, _)| (*k).clone()) else { return dropped };
        dropped.extend(browsers.remove(&oldest));
    }
}

/// What sign-in starts are counted by: an IPv4 address, or an IPv6
/// address's /64. One host holds a whole /64 and can pick any address in it,
/// so counting single IPv6 addresses would let it start without limit.
pub(crate) fn rate_key(peer: IpAddr) -> IpAddr {
    match peer {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let s = v6.segments();
                IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
            }
        },
    }
}

pub(super) fn token_key(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Eight characters in two groups (`K7QM-4XPA`): about 39 bits, guessed only
/// by sending a signed command from a paired phone within its five minutes.
pub(super) fn new_code() -> String {
    let bytes = rand::random::<[u8; 8]>();
    let chars: String = bytes.iter().map(|b| CODE_ALPHABET[*b as usize % CODE_ALPHABET.len()] as char).collect();
    format!("{}-{}", &chars[..4], &chars[4..])
}
