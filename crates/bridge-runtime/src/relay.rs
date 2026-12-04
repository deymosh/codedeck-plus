//! The relays: the command and pairing subscriptions, and publishing.
//!
//! Publishing turns one bridge→phone message into one signed, NIP-44
//! encrypted event per copy (one per client of each phone, see
//! `bridge_core::Addressee`), tagged with the copy's recipient tag (`c`,
//! `protocol::recipients`), of the kind its type calls for:
//! - `sessions` → the replaceable heartbeat (`d` = the recipient tag, so
//!   each client keeps its own; each fragment of a split one its own `d`),
//!   expiring after a day;
//! - `output`, `usage`, `partial`, `terminal-output` → ephemeral live events
//!   (loss is recovered by sync, a re-request or a terminal replay);
//! - everything else → stored responses expiring after an hour, so a phone
//!   that was briefly away still gets them.
//!
//! A message too big for one event is split into `chunk` fragments below the
//! message layer; every fragment carries the copy's recipient tag. Each event
//! also goes to the phone's direct link, if it has one open (see
//! `crate::direct`), ahead of the relays.
//!
//! The publish queue keeps the engine's order within a lane (a session's
//! output, one terminal's output, heartbeats) and lets lanes overlap; any
//! other message waits for everything before it. The parts:
//! - `events`: the kind and tags a message rides, and the signed events;
//! - `publish`: one event to the relays, and the rate-limit hold-off every
//!   publish shares;
//! - `coalesce`: what queued behind a publish joins it or is dropped;
//! - `flight`: the lanes, the cap on publishes in flight, and heartbeats no
//!   relay took;
//! - `terminal`: terminal output paced to a window.

use std::collections::VecDeque;
use std::rc::Rc;

use bridge_core::{Addressee, InboundEvent, Input, Via};
use futures_util::stream::StreamExt;
use nostr_transport::{Filter, NostrEvent, SubCallbacks, Transport, TransportSub, WsConfig, WsTransport};
use protocol::crypto::Keypair;
use protocol::events::BridgeToPhone;
use protocol::kinds::{COMMAND_KIND, LIVE_KIND};
use tokio::sync::{mpsc, oneshot};

mod coalesce;
mod events;
mod flight;
mod publish;
mod terminal;
#[cfg(test)]
mod tests;

use coalesce::{absorb_partial, absorb_run, completed, superseded};
pub use events::{kind_for, EventFactory};
use flight::{lane_of, send_message, Flight};
use publish::publish;
use terminal::{flush_terminals, TerminalPace};

/// One item of the publish queue.
enum Job {
    Publish { to: Vec<Addressee>, message: Box<BridgeToPhone> },
    /// Resolves once every job queued before it is done.
    Flush(oneshot::Sender<()>),
    /// A relay's socket came up or went down.
    RelaysChanged,
}

/// The relay connections, the bridge's subscriptions on them, and the
/// publish queue. Single-threaded (the transport is).
pub struct Relays {
    transport: WsTransport,
    bridge_pubkey: String,
    inputs: mpsc::UnboundedSender<Input>,
    commands: Option<Box<dyn TransportSub>>,
    pairing: Option<Box<dyn TransportSub>>,
    jobs: mpsc::UnboundedSender<Job>,
}

impl Relays {
    /// Connect. From then on the transport redials each relay that fails on
    /// its own backoff, and replays every open subscription when it is back.
    pub fn start(
        relays: Vec<String>,
        keys: Keypair,
        proxy: Option<String>,
        inputs: mpsc::UnboundedSender<Input>,
        direct: Option<Rc<crate::direct::Hub>>,
    ) -> Self {
        let bridge_pubkey = keys.pubkey_hex.clone();
        let transport = WsTransport::new(WsConfig { relays, auth: Rc::new(keys.clone()), proxy });

        let (jobs, mut queue) = mpsc::unbounded_channel::<Job>();
        let relays_changed = jobs.clone();
        transport.on_relays_changed(Rc::new(move || {
            let _ = relays_changed.send(Job::RelaysChanged);
        }));
        transport.ensure_connected();
        let publisher = transport.clone();
        tokio::task::spawn_local(async move {
            let mut factory = EventFactory::new(keys);
            let mut flight = Flight::default();
            // Jobs taken off the queue but not yet done: the outputs queued
            // behind a publish go out together with it.
            let mut backlog: VecDeque<Job> = VecDeque::new();
            // Terminal output waiting for its flush window (see TerminalPace).
            let mut terminal = TerminalPace::default();
            loop {
                // A terminal whose window is up goes out before anything else
                // this turn. Doing it here, not only when the queue is idle,
                // is what keeps a busy backlog from starving a terminal: the
                // send is on the terminal's own lane, so it waits on nothing.
                flush_terminals(&mut terminal, &mut factory, &mut flight, &publisher, direct.as_ref(), false).await;
                let job = match backlog.pop_front() {
                    Some(job) => job,
                    None => tokio::select! {
                        job = queue.recv() => match job {
                            Some(job) => job,
                            None => break,
                        },
                        Some(sent) = flight.running.next(), if !flight.running.is_empty() => {
                            flight.settle(sent);
                            continue;
                        }
                        // A terminal's window is up: wake the loop, which
                        // sends it above.
                        _ = terminal.wait_due(), if terminal.has_pending() => continue,
                    },
                };
                match job {
                    Job::Flush(done) => {
                        // What a terminal merged is part of what a flush
                        // promises has gone out.
                        flush_terminals(&mut terminal, &mut factory, &mut flight, &publisher, direct.as_ref(), true).await;
                        flight.land_all().await;
                        let _ = done.send(());
                    }
                    Job::Publish { to, mut message } => {
                        if matches!(message.as_ref(), BridgeToPhone::TerminalOutput(_)) {
                            // Paced, not passed through: merge it into the
                            // terminal's pending range and let its window
                            // carry it out.
                            while let Ok(next) = queue.try_recv() {
                                backlog.push_back(next);
                            }
                            let now = tokio::time::Instant::now();
                            if let BridgeToPhone::TerminalOutput(msg) = message.as_ref() {
                                terminal.merge(to, msg, now);
                            }
                            terminal.absorb(&mut backlog, now);
                            continue;
                        }
                        let lane = lane_of(&message);
                        match &lane {
                            Some(lane) => flight.room_in(lane).await,
                            None => flight.land_all().await,
                        }
                        while let Ok(next) = queue.try_recv() {
                            backlog.push_back(next);
                        }
                        match message.as_mut() {
                            BridgeToPhone::Output(run) => absorb_run(run, &to, &mut backlog),
                            BridgeToPhone::Partial(part) => {
                                if completed(part, &to, &backlog) {
                                    continue;
                                }
                                absorb_partial(part, &to, &mut backlog);
                            }
                            _ => {}
                        }
                        let beat = matches!(*message, BridgeToPhone::Sessions(_));
                        if beat && superseded(&to, &backlog) {
                            continue;
                        }
                        send_message(&mut factory, &mut flight, &publisher, direct.as_ref(), lane, to, &message).await;
                    }
                    Job::RelaysChanged => {
                        flight.land_all().await;
                        if flight.unsent_beats.is_empty() || publisher.connected_relays().is_empty() {
                            continue;
                        }
                        for (phone, events) in std::mem::take(&mut flight.unsent_beats) {
                            let mut delivered = true;
                            for event in &events {
                                // A relay is up here (checked above), so the
                                // direct link does not shorten this wait.
                                delivered &= publish(&publisher, event, &flight.quiet, false).await;
                            }
                            if !delivered {
                                flight.unsent_beats.insert(phone, events);
                            }
                        }
                    }
                }
            }
        });

        Self { transport, bridge_pubkey, inputs, commands: None, pairing: None, jobs }
    }

    /// Start with the routing the config produced
    /// ([`NostrTransports`](crate::work::NostrTransports)): the same relays
    /// and the same proxy the Blossom client uses. Taking both from one value
    /// is what keeps a configured Tor proxy on every relay dial as well as
    /// every Blossom request.
    pub fn start_with(
        nostr: &crate::work::NostrTransports,
        keys: Keypair,
        inputs: mpsc::UnboundedSender<Input>,
        direct: Option<Rc<crate::direct::Hub>>,
    ) -> Self {
        Self::start(nostr.relays.clone(), keys, nostr.proxy.clone(), inputs, direct)
    }

    pub fn publish(&self, to: Vec<Addressee>, message: BridgeToPhone) {
        let _ = self.jobs.send(Job::Publish { to, message: Box::new(message) });
    }

    /// Wait until everything queued so far has been published (or given up on).
    pub async fn flush(&self) {
        let (done, wait) = oneshot::channel();
        if self.jobs.send(Job::Flush(done)).is_ok() {
            let _ = wait.await;
        }
    }

    fn subscribe(&self, filter: Filter, via: Via) -> Box<dyn TransportSub> {
        let inputs = self.inputs.clone();
        let label = match via {
            // Both command paths log the same way; an onion endpoint is a
            // direct link with Tor in front of it, and neither is subscribed
            // here.
            Via::Relay | Via::Direct | Via::Onion => "command",
            Via::Pairing => "pairing",
        };
        self.transport.subscribe(
            filter,
            SubCallbacks {
                on_event: Rc::new(move |event: &NostrEvent| {
                    let event = InboundEvent {
                        id: event.id.clone(),
                        pubkey: event.pubkey.clone(),
                        created_at: u64::try_from(event.created_at).unwrap_or(0),
                        content: event.content.clone(),
                        kind: event.kind,
                    };
                    let _ = inputs.send(Input::RelayEvent { event, via });
                }),
                on_eose: Rc::new(|| {}),
                on_close: Rc::new(move |reason| {
                    // The transport replays the subscription when a relay
                    // comes back; until then, nothing arrives on it.
                    log::warn!("[Relays] The {label} subscription was dropped by a relay ({reason:?}); it is restored on reconnect");
                }),
            },
        )
    }

    /// Replace the command subscription (no paired phone = none). `live` also
    /// subscribes to the live kind, so a paired phone's terminal input reaches
    /// the bridge over a relay as its commands do. Only when the owner allows
    /// a terminal over relays: off, the bridge keeps the plain command
    /// subscription and a relay never sees a keystroke.
    pub fn subscribe_commands(&mut self, authors: Vec<String>, since: u64, live: bool) {
        if let Some(old) = self.commands.take() {
            old.close();
        }
        if authors.is_empty() {
            return;
        }
        let mut kinds = vec![COMMAND_KIND];
        if live {
            kinds.push(LIVE_KIND);
        }
        let filter = Filter {
            kinds,
            authors,
            p_tags: vec![self.bridge_pubkey.clone()],
            d_tags: vec![],
            c_tags: vec![],
            since: Some(since as i64),
        };
        self.commands = Some(self.subscribe(filter, Via::Relay));
    }

    /// The pairing window's subscription: no author filter.
    pub fn open_pairing(&mut self, since: u64) {
        self.close_pairing();
        let filter = Filter {
            kinds: vec![COMMAND_KIND],
            authors: vec![],
            p_tags: vec![self.bridge_pubkey.clone()],
            d_tags: vec![],
            c_tags: vec![],
            since: Some(since as i64),
        };
        self.pairing = Some(self.subscribe(filter, Via::Pairing));
    }

    pub fn close_pairing(&mut self) {
        if let Some(sub) = self.pairing.take() {
            sub.close();
        }
    }

    pub fn shutdown(&mut self) {
        self.close_pairing();
        if let Some(sub) = self.commands.take() {
            sub.close();
        }
        self.transport.shutdown();
    }
}
