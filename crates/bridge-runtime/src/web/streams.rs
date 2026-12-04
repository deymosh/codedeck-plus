//! The browsers' open streams as the page tracks them: who may open one,
//! the caps, delivery, and closing them when a sign-in ends. Each stream
//! itself is served by `web_stream`.

use std::cell::Cell;
use std::rc::Rc;

use bridge_core::Input;

use super::http::{host_allowed, parse_head};
use super::{Access, Browser, OpenStream, StreamGrant, Web, WebStream, MAX_STREAMS, MAX_STREAMS_PER_BROWSER};

impl Web {
    /// Whether a stream request may be upgraded: an allowed `Host`, an
    /// `Origin` that is the page's own (a browser sends cookies on a
    /// cross-site WebSocket handshake too), and a cookie naming a signed-in
    /// browser. Checked before any signature work, so a stranger costs one
    /// hash. The error is the HTTP status to refuse with.
    pub(crate) fn stream_grant(&self, head: &[u8]) -> Result<StreamGrant, u16> {
        let request = parse_head(head).ok_or(400u16)?;
        let host = request.host.as_deref().filter(|h| host_allowed(h, &self.hosts)).ok_or(403u16)?;
        if request.origin.as_deref() != Some(&format!("https://{host}")) {
            return Err(403);
        }
        match self.browser(request.cookie.as_deref()) {
            Some((key, Browser { access: Access::SignedIn { by, .. }, key: browser_key, .. })) if self.is_paired(&by) => {
                Ok(StreamGrant { id: browser_key.id(), key, by, browser_key })
            }
            _ => Err(401),
        }
    }

    /// Whether the identity `by` (an npub) is paired now, as the heartbeat
    /// last told the page.
    pub(super) fn is_paired(&self, by: &str) -> bool {
        self.devices.borrow().iter().any(|d| d.npub == by)
    }

    /// Close every stream whose browser is no longer signed in: one dropped
    /// to make room, or lapsed and reaped, would otherwise stay open.
    pub(super) fn close_orphan_streams(&self) {
        let orphans: Vec<u64> = {
            let browsers = self.browsers.borrow();
            self.streams
                .borrow()
                .iter()
                .filter(|(_, s)| !matches!(browsers.get(&s.key), Some(Browser { access: Access::SignedIn { .. }, .. })))
                .map(|(n, _)| *n)
                .collect()
        };
        for n in orphans {
            self.end_stream(n, protocol::web::closed::SIGNED_OUT);
        }
    }

    /// Open a stream for `grant`: its lane, and the cell its closing reason
    /// is left in. `None` past the caps (per browser, and in all). The first
    /// stream of a browser makes it a present client of its identity.
    pub(crate) fn open_stream(&self, grant: &StreamGrant) -> Option<OpenStream> {
        let mut streams = self.streams.borrow_mut();
        let of_browser = streams.values().filter(|s| s.key == grant.key).count();
        if streams.len() >= MAX_STREAMS || of_browser >= MAX_STREAMS_PER_BROWSER {
            return None;
        }
        let n = self.next_stream.get();
        self.next_stream.set(n + 1);
        let lane = Rc::new(crate::direct::FrameLane::new());
        let reason = Rc::new(Cell::new(protocol::web::closed::SIGNED_OUT));
        streams.insert(n, WebStream { key: grant.key.clone(), id: grant.id.clone(), lane: Rc::clone(&lane), reason: Rc::clone(&reason) });
        if of_browser == 0 {
            let _ = self.inputs.send(Input::WebBrowserOnline { id: grant.id.clone(), by: grant.by.clone() });
        }
        Some((n, lane, reason))
    }

    /// The stream `n` ended (either side). A browser whose last stream it
    /// was gets nothing more until it opens one.
    pub(crate) fn close_stream(&self, n: u64) {
        let Some(stream) = self.streams.borrow_mut().remove(&n) else { return };
        let others = self.streams.borrow().values().any(|s| s.key == stream.key);
        if !others {
            let _ = self.inputs.send(Input::WebBrowserOffline { id: stream.id });
        }
    }

    /// Close stream `n` from the page's side, with `reason`.
    pub(super) fn end_stream(&self, n: u64, reason: &'static str) {
        if let Some(stream) = self.streams.borrow().get(&n) {
            stream.reason.set(reason);
            stream.lane.close();
        }
        self.close_stream(n);
    }

    /// Queue `message` (a `BridgeToPhone`, encoded) on each stream of the
    /// browser `id`. A browser whose sign-in lapsed is ended instead; one
    /// that stopped reading is closed as busy, never waited on — the phones'
    /// links share this thread.
    pub fn deliver(&self, id: &str, message: &str) {
        let targets: Vec<(u64, String, Rc<crate::direct::FrameLane>)> =
            self.streams.borrow().iter().filter(|(_, s)| s.id == id).map(|(n, s)| (*n, s.key.clone(), Rc::clone(&s.lane))).collect();
        let Some((_, key, _)) = targets.first() else { return };
        if self.by_key(key).is_none() {
            self.close_orphan_streams();
            return;
        }
        let frame = protocol::web::encode_web_frame(&protocol::web::WebFrame::Msg(message.to_string()));
        for (n, _, lane) in targets {
            if !lane.push(frame.clone()) {
                log::info!("[Web] A browser stopped reading its stream; closing it");
                self.end_stream(n, protocol::web::closed::BUSY);
            }
        }
    }

    /// Whether the browser `key` is still signed in: what each frame on its
    /// stream is checked against, so a lapse or a sign-out ends the stream
    /// at its next frame even when nothing was sent to it.
    pub(crate) fn still_signed_in(&self, key: &str) -> bool {
        matches!(self.by_key(key), Some((_, Browser { access: Access::SignedIn { .. }, .. })))
    }
}
