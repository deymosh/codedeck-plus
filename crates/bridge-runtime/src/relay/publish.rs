//! One event to the relays: waiting for a relay's word, and holding every
//! publish off while the relays say this bridge sends too much.

use std::rc::Rc;

use nostr_transport::WsTransport;
use protocol::nostr_event::SignedEvent;

/// The first wait after a relay says `rate-limited:`; it doubles each time
/// one says so again, up to [`RATE_LIMIT_MAX_WAIT`].
const RATE_LIMIT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
const RATE_LIMIT_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// How many times an event every relay refused as too many is sent again.
const RATE_LIMIT_RETRIES: u32 = 3;

/// Until when the relays asked the bridge to slow down. Shared by every
/// publish, whatever its lane: a relay that limits the rate limits this
/// bridge's connection, not one session's messages.
#[derive(Clone, Default)]
pub(super) struct Quiet(Rc<std::cell::Cell<Option<tokio::time::Instant>>>);

impl Quiet {
    async fn wait(&self) {
        if let Some(until) = self.0.get() {
            if until > tokio::time::Instant::now() {
                tokio::time::sleep_until(until).await;
            }
        }
    }

    /// Hold every publish until `until`, unless one is already held longer:
    /// a publish refused for the first time asks for the shortest wait, and
    /// must not cut short the longer one another publish has worked up to.
    pub(super) fn hold(&self, until: tokio::time::Instant) {
        self.0.set(Some(self.0.get().map_or(until, |held| held.max(until))));
    }

    #[cfg(test)]
    pub(super) fn until(&self) -> Option<tokio::time::Instant> {
        self.0.get()
    }
}

/// Whether every relay refused because it gets too much from this bridge.
pub(super) fn rate_limited(result: &nostr_transport::PublishResult) -> bool {
    result.verdict == nostr_transport::PublishVerdict::Rejected
        && result.detail.as_deref().is_some_and(|d| d.starts_with("rate-limited:"))
}

/// Publish `event` and wait for a relay's word; whether one took it. When
/// every relay refused it as too many, every publish holds off for a while
/// (longer each time) and this one is sent again after.
///
/// `direct_carried` says the direct link took every copy of it already. With
/// no relay up, such an event is not published at all: waiting out the
/// publish budget for a relay that may not come back holds up everything
/// queued behind it, and the phone has the event anyway. The direct link
/// never waits on a relay that is down. Once any relay is up, the publish
/// goes ahead, so a phone reached only over the relays still gets it.
pub(super) async fn publish(transport: &WsTransport, event: &SignedEvent, quiet: &Quiet, direct_carried: bool) -> bool {
    if direct_carried && transport.connected_relays().is_empty() {
        log::debug!("[Relays] No relay up; the direct link carried kind {}", event.kind);
        return false;
    }
    let mut wait = RATE_LIMIT_WAIT;
    for attempt in 0..=RATE_LIMIT_RETRIES {
        quiet.wait().await;
        let result = transport
            .publish_confirmed(event, nostr_transport::ws::PUBLISH_CONFIRM_BUDGET, nostr_transport::ws::PUBLISH_CONFIRM_ATTEMPTS)
            .await;
        if !rate_limited(&result) || attempt == RATE_LIMIT_RETRIES {
            if !result.verdict.is_delivered() {
                log::warn!("[Relays] Publish of kind {} not delivered: {:?} {:?}", event.kind, result.verdict, result.detail);
            }
            return result.verdict.is_delivered();
        }
        log::warn!("[Relays] Rate-limited; holding publishes for {}s", wait.as_secs());
        quiet.hold(tokio::time::Instant::now() + wait);
        wait = (wait * 2).min(RATE_LIMIT_MAX_WAIT);
    }
    false
}

pub(super) fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
