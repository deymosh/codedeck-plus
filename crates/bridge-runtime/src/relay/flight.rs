//! The publishes waiting on the relays: lanes that may overlap, a cap on
//! how many at once, and the heartbeats no relay took.

use std::collections::HashMap;
use std::rc::Rc;

use bridge_core::Addressee;
use futures_util::future::LocalBoxFuture;
use futures_util::stream::{FuturesUnordered, StreamExt};
use nostr_transport::WsTransport;
use protocol::events::BridgeToPhone;
use protocol::nostr_event::SignedEvent;

use super::events::EventFactory;
use super::publish::{now_secs, publish, Quiet};

/// How many publishes may wait on the relays at once. Kept low: public
/// relays limit how fast one connection may publish, and overlapping only
/// has to hide the round trips, not add to what is sent.
const IN_FLIGHT: usize = 3;

/// The lane a message travels in, if it may overlap others: a session's
/// outputs go one after another (the phone acts on each entry as it lands,
/// and a later one may undo what an earlier one did, so they must land in
/// order), heartbeats in a lane of their own; different lanes overlap. Every
/// other message — a sync's begin, chunks and end, acks, pairing — goes out
/// alone once everything before it has.
pub(super) fn lane_of(message: &BridgeToPhone) -> Option<String> {
    match message {
        BridgeToPhone::Output(o) => Some(format!("output {}", o.session_id)),
        // In its session's lane, so it never lands after the entry that
        // completes its part, and never holds up anything else.
        BridgeToPhone::Partial(p) => Some(format!("output {}", p.session_id)),
        // A terminal's output in a lane of its own: one terminal's burst
        // never delays another's, and neither delays a session's.
        BridgeToPhone::TerminalOutput(t) => Some(format!("terminal {}", t.term)),
        BridgeToPhone::Sessions(_) => Some("heartbeat".to_string()),
        _ => None,
    }
}

/// A publish that finished: its lane, and for a heartbeat, which one it was
/// for its phone and its events, to send again if no relay took it.
pub(super) struct Sent {
    pub(super) lane: Option<String>,
    pub(super) phone: String,
    pub(super) beat: Option<u64>,
    pub(super) events: Vec<SignedEvent>,
    pub(super) delivered: bool,
}

/// Publish `events` in order and report how it went. `direct_carried` says
/// the direct link took every one of them, which frees them from waiting on
/// a relay that is down (see [`publish`]).
fn send(
    transport: WsTransport,
    quiet: Quiet,
    lane: Option<String>,
    phone: String,
    beat: Option<u64>,
    events: Vec<SignedEvent>,
    direct_carried: bool,
) -> LocalBoxFuture<'static, Sent> {
    Box::pin(async move {
        let mut delivered = true;
        for event in &events {
            delivered &= publish(&transport, event, &quiet, direct_carried).await;
        }
        Sent { lane, phone, beat, events, delivered }
    })
}

/// The publishes waiting on the relays, by lane.
#[derive(Default)]
pub(super) struct Flight {
    pub(super) running: FuturesUnordered<LocalBoxFuture<'static, Sent>>,
    pub(super) lanes: HashMap<String, usize>,
    /// Per phone, the latest heartbeat no relay took (the first one goes out
    /// before any relay is up, over Tor by seconds): sent again once a relay
    /// is, instead of at the next beat a minute on.
    pub(super) unsent_beats: HashMap<String, Vec<SignedEvent>>,
    /// Per phone, the number of its latest heartbeat: an older one finishing
    /// after a newer says nothing about what the phone has.
    beats: HashMap<String, u64>,
    pub(super) quiet: Quiet,
}

impl Flight {
    pub(super) fn next_beat(&mut self, phone: &str) -> u64 {
        let n = self.beats.entry(phone.to_string()).or_default();
        *n += 1;
        *n
    }

    fn start(&mut self, lane: &str, sending: LocalBoxFuture<'static, Sent>) {
        *self.lanes.entry(lane.to_string()).or_default() += 1;
        self.running.push(sending);
    }

    pub(super) fn settle(&mut self, sent: Sent) {
        if let Some(lane) = &sent.lane {
            if let Some(n) = self.lanes.get_mut(lane) {
                *n -= 1;
                if *n == 0 {
                    self.lanes.remove(lane);
                }
            }
        }
        if sent.beat.is_some() && sent.beat == self.beats.get(&sent.phone).copied() {
            if sent.delivered {
                self.unsent_beats.remove(&sent.phone);
            } else {
                self.unsent_beats.insert(sent.phone, sent.events);
            }
        }
    }

    /// Wait until `lane` is free and there is room for one more.
    pub(super) async fn room_in(&mut self, lane: &str) {
        while self.lanes.contains_key(lane) || self.running.len() >= IN_FLIGHT {
            let Some(sent) = self.running.next().await else { break };
            self.settle(sent);
        }
    }

    /// Wait until nothing is in flight.
    pub(super) async fn land_all(&mut self) {
        while let Some(sent) = self.running.next().await {
            self.settle(sent);
        }
    }
}

/// Build the events for one message to `to`, hand each copy to the direct link
/// and start its relay publish. The caller has already waited for the lane to
/// be free.
///
/// A copy the direct link took whole is published without waiting on a relay
/// that is down (see [`publish`]); every other copy waits for one as usual.
pub(super) async fn send_message(
    factory: &mut EventFactory,
    flight: &mut Flight,
    publisher: &WsTransport,
    direct: Option<&Rc<crate::direct::Hub>>,
    lane: Option<String>,
    to: Vec<Addressee>,
    message: &BridgeToPhone,
) {
    let beat = matches!(message, BridgeToPhone::Sessions(_));
    // Terminal output rides the direct link's low-priority lane; every other
    // copy rides its normal one.
    let is_terminal = matches!(message, BridgeToPhone::TerminalOutput(_));
    for addressee in to {
        let events = match factory.events(message, &addressee, now_secs()) {
            Ok(events) => events,
            Err(err) => {
                let phone = &addressee.phone;
                log::error!("[Relays] Could not build an event for {}...: {err}", &phone[..8.min(phone.len())]);
                continue;
            }
        };
        let mut direct_carried = direct.is_some();
        if let Some(direct) = direct {
            for event in &events {
                direct_carried &= direct.deliver(&addressee.phone, event, is_terminal);
            }
        }
        let beat = beat.then(|| flight.next_beat(&addressee.phone));
        let sending = send(publisher.clone(), flight.quiet.clone(), lane.clone(), addressee.phone, beat, events, direct_carried);
        match &lane {
            Some(lane) => flight.start(lane, sending),
            // Out of any lane: nothing overlaps it.
            None => flight.settle(sending.await),
        }
    }
}
