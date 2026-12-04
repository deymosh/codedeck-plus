//! Terminal output over the relays, paced: merged per terminal and sent
//! once a window (see [`TERMINAL_FLUSH`]).

use std::collections::VecDeque;
use std::rc::Rc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use bridge_core::Addressee;
use nostr_transport::WsTransport;
use protocol::events::{BridgeToPhone, TerminalOutputMsg};

use super::events::EventFactory;
use super::flight::{lane_of, send_message, Flight};
use super::Job;

/// Terminal output over the relays is paced, not passed through. A shell
/// writes as fast as it likes, and the runtime hands the bridge one frame at
/// most every 16 ms; a relay must see far less, or a terminal spends the
/// bridge's rate limit and gets its commands throttled with it. Frames for
/// one terminal are merged while they wait — they are contiguous byte ranges,
/// so merging is appending the bytes and keeping the first offset — and one
/// merged frame goes out per window, at most ten a second whatever the shell
/// does. This is the bridge's lowest-priority traffic.
pub(super) const TERMINAL_FLUSH: std::time::Duration = std::time::Duration::from_millis(100);
/// The most merged bytes held for one terminal before the oldest are dropped.
/// The phone then sees a gap in the terminal's byte offsets and asks for a
/// replay from the ring — the recovery the design already has — so the bridge
/// holds a bounded amount for a terminal that outruns the relays.
pub(super) const TERMINAL_PENDING_MAX_BYTES: usize = 256 * 1024;

/// Terminal output waiting for its flush window, one entry per (terminal,
/// clients) pair.
#[derive(Default)]
pub(super) struct TerminalPace {
    pub(super) pending: Vec<PendingTerminal>,
}

pub(super) struct PendingTerminal {
    to: Vec<Addressee>,
    term: String,
    /// The first byte of the merged range.
    pub(super) offset: u64,
    /// The merged bytes, contiguous from `offset`.
    pub(super) data: Vec<u8>,
    /// Whether this range is the answer to a `terminal-replay`, and so may
    /// start past what the phone asked for; kept through the merge so the
    /// paced frame still says so.
    replay: Option<bool>,
    /// When this terminal's window is up.
    due: tokio::time::Instant,
}

impl PendingTerminal {
    /// Whether `msg` continues this range: the same terminal, the same
    /// clients, the same replay marking, and the byte straight after what is
    /// held. A replay answer never folds into live output, or the other way
    /// round: the marking describes where the range starts.
    fn continues(&self, to: &[Addressee], msg: &TerminalOutputMsg) -> bool {
        self.term == msg.term
            && self.to.as_slice() == to
            && self.replay == msg.replay
            && self.offset + self.data.len() as u64 == msg.offset
    }
}

impl TerminalPace {
    /// Fold one frame in: append it to the terminal's pending range, or start
    /// one. Only a frame that continues a range is appended; one that does not
    /// starts an entry of its own — the design makes frames contiguous, so
    /// this is the safe fallback, not the common case.
    pub(super) fn merge(&mut self, to: Vec<Addressee>, msg: &TerminalOutputMsg, now: tokio::time::Instant) {
        let bytes = STANDARD.decode(&msg.data).unwrap_or_default();
        if let Some(p) = self.pending.iter_mut().find(|p| p.continues(&to, msg)) {
            p.data.extend_from_slice(&bytes);
            // Past the cap, drop the oldest: a gap the phone replays from the
            // ring.
            if p.data.len() > TERMINAL_PENDING_MAX_BYTES {
                let drop = p.data.len() - TERMINAL_PENDING_MAX_BYTES;
                p.data.drain(..drop);
                p.offset += drop as u64;
            }
            return;
        }
        self.pending.push(PendingTerminal {
            to,
            term: msg.term.clone(),
            offset: msg.offset,
            data: bytes,
            replay: msg.replay,
            due: now + TERMINAL_FLUSH,
        });
    }

    /// Take the terminal-output jobs queued right behind the front into the
    /// range they continue, so they cost one event rather than one each.
    pub(super) fn absorb(&mut self, backlog: &mut VecDeque<Job>, now: tokio::time::Instant) {
        while let Some(Job::Publish { to, message }) = backlog.front() {
            let BridgeToPhone::TerminalOutput(msg) = message.as_ref() else { break };
            if !self.pending.iter().any(|p| p.continues(to, msg)) {
                break;
            }
            let Some(Job::Publish { to, message }) = backlog.pop_front() else { break };
            let BridgeToPhone::TerminalOutput(msg) = *message else { break };
            self.merge(to, &msg, now);
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The pending entries whose window is up, removed.
    pub(super) fn take_due(&mut self, now: tokio::time::Instant) -> Vec<PendingTerminal> {
        let mut ready = Vec::new();
        let mut wait = Vec::new();
        for p in self.pending.drain(..) {
            if p.due <= now {
                ready.push(p);
            } else {
                wait.push(p);
            }
        }
        self.pending = wait;
        ready
    }

    /// Every pending entry, for a flush.
    fn take_all(&mut self) -> Vec<PendingTerminal> {
        std::mem::take(&mut self.pending)
    }

    /// Resolves when the earliest pending window is up (never, with none).
    pub(super) async fn wait_due(&self) {
        if let Some(due) = self.pending.iter().map(|p| p.due).min() {
            tokio::time::sleep_until(due).await;
        }
    }
}

/// Send what a terminal has merged whose window is up (`all` for a flush).
/// Each goes on its terminal's own lane, so a terminal never waits on a
/// session's publish.
pub(super) async fn flush_terminals(
    terminal: &mut TerminalPace,
    factory: &mut EventFactory,
    flight: &mut Flight,
    publisher: &WsTransport,
    direct: Option<&Rc<crate::direct::Hub>>,
    all: bool,
) {
    let ready = if all { terminal.take_all() } else { terminal.take_due(tokio::time::Instant::now()) };
    for p in ready {
        let message = BridgeToPhone::TerminalOutput(TerminalOutputMsg {
            term: p.term,
            offset: p.offset,
            data: STANDARD.encode(&p.data),
            replay: p.replay,
        });
        let lane = lane_of(&message);
        match &lane {
            Some(lane) => flight.room_in(lane).await,
            None => flight.land_all().await,
        }
        send_message(factory, flight, publisher, direct, lane, p.to, &message).await;
    }
}
