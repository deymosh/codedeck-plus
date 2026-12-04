use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use protocol::common::{EntryBody, OutputEntry};
use protocol::crypto::{decrypt_from, generate_keypair};
use protocol::events::{OutputMsg, PartialMsg, SessionListMsg, TerminalOutputMsg};
use protocol::kinds::{LIVE_KIND, RESPONSE_KIND, SESSION_LIST_EXPIRY_SECONDS, SESSION_LIST_KIND};
use protocol::nostr_event::SignedEvent;
use protocol::recipients::{self, fragment_d};

use super::coalesce::{absorb_partial, absorb_run, completed, superseded, RUN_MAX_BYTES};
use super::flight::{lane_of, Flight, Sent};
use super::publish::{rate_limited, Quiet};
use super::terminal::{TerminalPace, TERMINAL_FLUSH, TERMINAL_PENDING_MAX_BYTES};
use super::*;

fn tag<'a>(e: &'a SignedEvent, name: &str) -> Option<&'a str> {
    e.tags.iter().find(|t| t[0] == name).map(|t| t[1].as_str())
}

fn heartbeat() -> BridgeToPhone {
    BridgeToPhone::Sessions(SessionListMsg {
        machine: "m".into(),
        host: None,
        sessions: vec![],
        agents: vec![],
        credentials: vec![],
        capabilities: None,
        folders: None,
        roots: None,
        removed_sessions: None,
        machine_offline: None,
        direct: None,
        terminals: None,
        rev: None,
    })
}

/// A heartbeat published before any relay is up goes out as soon as one
/// is, without waiting for the next beat.
#[tokio::test]
async fn a_heartbeat_no_relay_took_goes_out_when_one_comes_up() {
    use futures_util::StreamExt;
    tokio::task::LocalSet::new()
        .run_until(async {
            // Dialled but not answered: the relay stays down until accepted.
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}", listener.local_addr().unwrap());
            let (inputs, _events) = mpsc::unbounded_channel();
            let bridge = generate_keypair();
            let phone = generate_keypair();
            let relays = Relays::start(vec![url], bridge, None, inputs, None);
            relays.publish(vec![to(&phone.pubkey_hex)], heartbeat());
            relays.flush().await;

            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let kind = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) = ws.next().await else { continue };
                    let frame: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if frame[0] == "EVENT" {
                        break frame[1]["kind"].as_u64();
                    }
                }
            })
            .await
            .expect("the heartbeat went out once the relay was up");
            assert_eq!(kind, Some(u64::from(SESSION_LIST_KIND)));
        })
        .await;
}

#[test]
fn each_message_type_rides_its_kind_with_its_tags() {
    let bridge = generate_keypair();
    let phone = generate_keypair();
    let mut f = EventFactory::new(bridge.clone());
    let hb = f.events(&heartbeat(), &to(&phone.pubkey_hex), 1000).unwrap().remove(0);
    let recipient = recipients::recipient_tag(&bridge.pubkey_hex, &phone.pubkey_hex);
    assert_eq!(
        (hb.kind, tag(&hb, "d"), tag(&hb, "c"), tag(&hb, "p")),
        (SESSION_LIST_KIND, Some(recipient.as_str()), Some(recipient.as_str()), Some(phone.pubkey_hex.as_str()))
    );
    assert_eq!(tag(&hb, "expiration").unwrap().parse::<u64>().unwrap(), hb.created_at + SESSION_LIST_EXPIRY_SECONDS);

    let out = BridgeToPhone::Output(OutputMsg { session_id: "s".into(), seq: 7, entries: vec![OutputEntry::new("t", EntryBody::Status { text: "x".into() })] });
    let ev = f.events(&out, &to(&phone.pubkey_hex), 1000).unwrap().remove(0);
    assert_eq!((ev.kind, tag(&ev, "s"), tag(&ev, "seq")), (LIVE_KIND, Some("s"), Some("7")));
    assert_eq!((tag(&ev, "c"), tag(&ev, "d")), (Some(recipient.as_str()), None));
    let plain = decrypt_from(&phone.secret_key, &bridge.pubkey_hex, &ev.content).unwrap();
    assert_eq!(protocol::decode_bridge_to_phone(&plain).unwrap(), out);

    let partial = BridgeToPhone::Partial(protocol::events::PartialMsg {
        session_id: "s".into(),
        key: "k".into(),
        entry_type: protocol::common::PartialKind::Text,
        subagent: None,
        offset: 0,
        text: "x".into(),
    });
    let ev = f.events(&partial, &to(&phone.pubkey_hex), 1000).unwrap().remove(0);
    assert_eq!((ev.kind, tag(&ev, "s"), tag(&ev, "expiration")), (LIVE_KIND, None, None));

    let ack = BridgeToPhone::InputAck(protocol::events::InputAckMsg { session_id: "s".into(), input_id: "i".into() });
    let ev = f.events(&ack, &to(&phone.pubkey_hex), 1000).unwrap().remove(0);
    assert_eq!(ev.kind, RESPONSE_KIND);
    assert_eq!(tag(&ev, "expiration").unwrap().parse::<u64>().unwrap(), ev.created_at + 3600);

    // Terminal output rides the live kind and is never stored: the bytes
    // a shell printed may hold a secret, and a stored frame would outlive
    // the terminal.
    let out = BridgeToPhone::TerminalOutput(TerminalOutputMsg {
        term: "t".into(),
        offset: 0,
        data: "aGk=".into(),
        replay: None,
    });
    let ev = f.events(&out, &to(&phone.pubkey_hex), 1000).unwrap().remove(0);
    assert_eq!((ev.kind, tag(&ev, "expiration")), (LIVE_KIND, None));
    // The small, state-like terminal messages are stored responses: a
    // phone that was briefly away still learns a terminal opened or ended.
    let opened = BridgeToPhone::TerminalOpened(protocol::events::TerminalOpenedMsg {
        open_id: "o".into(),
        term: "t".into(),
        shell: "/bin/sh".into(),
    });
    let ev = f.events(&opened, &to(&phone.pubkey_hex), 1000).unwrap().remove(0);
    assert_eq!(ev.kind, RESPONSE_KIND);
}

fn to(phone: &str) -> Addressee {
    Addressee { phone: phone.to_string(), key: phone.to_string() }
}

#[test]
fn a_session_key_encrypts_the_payload_and_the_identity_stays_the_recipient() {
    let bridge = generate_keypair();
    let (phone, session) = (generate_keypair(), generate_keypair());
    let mut f = EventFactory::new(bridge.clone());
    let addressee = Addressee { phone: phone.pubkey_hex.clone(), key: session.pubkey_hex.clone() };
    let ev = f.events(&heartbeat(), &addressee, 1000).unwrap().remove(0);
    assert_eq!(tag(&ev, "p"), Some(phone.pubkey_hex.as_str()));
    // The copy is the session key's: its tag and `d` are the key's.
    let recipient = recipients::recipient_tag(&bridge.pubkey_hex, &session.pubkey_hex);
    assert_eq!((tag(&ev, "c"), tag(&ev, "d")), (Some(recipient.as_str()), Some(recipient.as_str())));
    assert!(decrypt_from(&session.secret_key, &bridge.pubkey_hex, &ev.content).is_ok());
    assert!(decrypt_from(&phone.secret_key, &bridge.pubkey_hex, &ev.content).is_err());
}

#[test]
fn created_at_strictly_increases_within_a_second() {
    let phone = generate_keypair();
    let mut f = EventFactory::new(generate_keypair());
    let a = f.events(&heartbeat(), &to(&phone.pubkey_hex), 1000).unwrap()[0].created_at;
    let b = f.events(&heartbeat(), &to(&phone.pubkey_hex), 1000).unwrap()[0].created_at;
    assert!(b > a);
}

/// Only a heartbeat needs a later date than the last one (it replaces it on
/// the relay). Anything else stays on the clock however many go out in a
/// second: a date run ahead is refused by relays that cap how far in the
/// future an event may be, and moves the phone's stored-event cursor past
/// what a restarted bridge will date its next responses.
#[test]
fn a_burst_of_messages_keeps_its_dates_on_the_clock() {
    let (phone, other) = (generate_keypair(), generate_keypair());
    let mut f = EventFactory::new(generate_keypair());
    for seq in 1..=50 {
        let ev = f.events(&BridgeToPhone::Output(output("s", seq, &["a"])), &to(&phone.pubkey_hex), 1000).unwrap();
        assert_eq!(ev[0].created_at, 1000);
    }
    // One client's heartbeats do not move another's.
    let a = f.events(&heartbeat(), &to(&phone.pubkey_hex), 1000).unwrap()[0].created_at;
    let b = f.events(&heartbeat(), &to(&other.pubkey_hex), 1000).unwrap()[0].created_at;
    assert_eq!((a, b), (1000, 1000));
}

fn output(session: &str, seq: u64, texts: &[&str]) -> OutputMsg {
    OutputMsg {
        session_id: session.into(),
        seq,
        entries: texts.iter().map(|t| OutputEntry::new("t", EntryBody::Status { text: t.to_string() })).collect(),
    }
}
fn job(to: &[Addressee], m: OutputMsg) -> Job {
    Job::Publish { to: to.to_vec(), message: Box::new(BridgeToPhone::Output(m)) }
}

#[test]
fn outputs_queued_behind_a_run_join_it_while_they_continue_it() {
    let phone = [to("p")];
    let mut run = output("s", 1, &["a"]);
    let mut backlog: VecDeque<Job> = VecDeque::from([
        job(&phone, output("s", 2, &["b", "c"])),
        job(&phone, output("s", 4, &["d"])),
        // Another session: it and everything after it wait their turn.
        job(&phone, output("other", 1, &["x"])),
        job(&phone, output("s", 5, &["e"])),
    ]);
    absorb_run(&mut run, &phone, &mut backlog);
    assert_eq!((run.seq, run.entries.len()), (1, 4));
    assert_eq!(backlog.len(), 2);
}

#[test]
fn a_run_takes_in_nothing_that_does_not_continue_it_or_would_not_fit() {
    let phone = [to("p")];
    let mut run = output("s", 1, &["a"]);
    // Other phones, a gap in the seqs, a flush between.
    for next in [job(&[to("q")], output("s", 2, &["b"])), job(&phone, output("s", 3, &["b"])), Job::Flush(oneshot::channel().0)] {
        let mut backlog = VecDeque::from([next]);
        absorb_run(&mut run, &phone, &mut backlog);
        assert_eq!((run.entries.len(), backlog.len()), (1, 1));
    }
    // More than one event holds.
    let big = "x".repeat(RUN_MAX_BYTES / 2);
    let mut run = output("s", 1, &[&big]);
    let mut backlog = VecDeque::from([job(&phone, output("s", 2, &[&big])), job(&phone, output("s", 3, &["y"]))]);
    absorb_run(&mut run, &phone, &mut backlog);
    assert_eq!((run.entries.len(), backlog.len()), (1, 2));
}

fn piece(key: &str, offset: u64, text: &str) -> PartialMsg {
    PartialMsg {
        session_id: "s".into(),
        key: key.into(),
        entry_type: protocol::common::PartialKind::Text,
        subagent: None,
        offset,
        text: text.into(),
    }
}

fn piece_job(to: &[Addressee], m: PartialMsg) -> Job {
    Job::Publish { to: to.to_vec(), message: Box::new(BridgeToPhone::Partial(m)) }
}

#[test]
fn queued_pieces_of_a_part_go_out_as_one() {
    let phone = [to("p")];
    let mut run = piece("k", 0, "ab");
    let mut backlog = VecDeque::from([
        piece_job(&phone, piece("k", 2, "c🎉")),
        piece_job(&phone, piece("k", 5, "d")),
        // Another part, and a piece that does not continue: both stay.
        piece_job(&phone, piece("j", 0, "x")),
        piece_job(&phone, piece("k", 9, "e")),
    ]);
    absorb_partial(&mut run, &phone, &mut backlog);
    assert_eq!((run.offset, run.text.as_str(), backlog.len()), (0, "abc🎉d", 2));
}

#[test]
fn a_piece_whose_part_is_already_completed_in_the_queue_is_not_sent() {
    let phone = [to("p")];
    let mut done = output("s", 1, &["abc"]);
    done.entries[0].part = Some("k".into());
    let backlog = VecDeque::from([job(&phone, done)]);
    assert!(completed(&piece("k", 0, "ab"), &phone, &backlog));
    assert!(!completed(&piece("j", 0, "ab"), &phone, &backlog));
    assert!(!completed(&piece("k", 0, "ab"), &[to("q")], &backlog));
}

fn beat(to: &[Addressee]) -> Job {
    Job::Publish { to: to.to_vec(), message: Box::new(heartbeat()) }
}

#[test]
fn a_heartbeat_with_a_newer_one_queued_behind_it_is_superseded() {
    let phone = [to("p")];
    let backlog = VecDeque::from([job(&phone, output("s", 1, &["a"])), beat(&phone)]);
    assert!(superseded(&phone, &backlog));
    // Only by a heartbeat to the same phones.
    assert!(!superseded(&phone, &VecDeque::from([beat(&[to("q")])])));
    assert!(!superseded(&phone, &VecDeque::from([job(&phone, output("s", 1, &["a"]))])));
}

fn status(text: String) -> BridgeToPhone {
    BridgeToPhone::Output(OutputMsg { session_id: "s".into(), seq: 1, entries: vec![OutputEntry::new("t", EntryBody::Status { text })] })
}

#[test]
fn a_long_message_that_packs_small_goes_whole() {
    let phone = generate_keypair();
    let bridge = generate_keypair();
    let mut f = EventFactory::new(bridge.clone());
    let message = status("x".repeat(100_000));
    let events = f.events(&message, &to(&phone.pubkey_hex), 1000).unwrap();
    assert_eq!(events.len(), 1);
    let plain = decrypt_from(&phone.secret_key, &bridge.pubkey_hex, &events[0].content).unwrap();
    assert!(plain.starts_with(protocol::packing::PACKED_PREFIX));
    assert_eq!(protocol::decode_bridge_to_phone(&plain).unwrap(), message);
}

#[test]
fn a_session_s_outputs_share_a_lane_and_only_they_and_heartbeats_overlap() {
    assert_eq!(lane_of(&BridgeToPhone::Output(output("s", 1, &["a"]))), lane_of(&BridgeToPhone::Output(output("s", 9, &["b"]))));
    assert_ne!(lane_of(&BridgeToPhone::Output(output("s", 1, &["a"]))), lane_of(&BridgeToPhone::Output(output("t", 1, &["a"]))));
    assert!(lane_of(&heartbeat()).is_some());
    let end = BridgeToPhone::SyncEnd(protocol::events::SyncEndMsg { session_id: "s".into(), sync_id: "y".into(), delivered_ranges: vec![] });
    assert_eq!(lane_of(&end), None);
    // Each terminal's output overlaps another's, and never a session's.
    let a = lane_of(&BridgeToPhone::TerminalOutput(output_msg("t", 0, b"a")));
    let b = lane_of(&BridgeToPhone::TerminalOutput(output_msg("u", 0, b"a")));
    assert!(a.is_some() && b.is_some() && a != b);
    assert_ne!(a, lane_of(&BridgeToPhone::Output(output("s", 1, &["a"]))));
}

fn output_msg(term: &str, offset: u64, data: &[u8]) -> TerminalOutputMsg {
    TerminalOutputMsg { term: term.into(), offset, data: STANDARD.encode(data), replay: None }
}

fn term_job(to: &[Addressee], msg: TerminalOutputMsg) -> Job {
    Job::Publish { to: to.to_vec(), message: Box::new(BridgeToPhone::TerminalOutput(msg)) }
}

#[test]
fn terminal_output_merges_into_one_range_and_goes_once_a_window() {
    let phone = [to("p")];
    let t0 = tokio::time::Instant::now();
    let mut pace = TerminalPace::default();
    pace.merge(phone.to_vec(), &output_msg("t", 0, b"ab"), t0);
    pace.merge(phone.to_vec(), &output_msg("t", 2, b"cd"), t0);
    // Contiguous frames merge, and the window starts with the first.
    assert_eq!(pace.pending.len(), 1);
    assert_eq!((pace.pending[0].offset, pace.pending[0].data.as_slice()), (0, &b"abcd"[..]));
    assert!(pace.take_due(t0).is_empty(), "not due yet");
    let ready = pace.take_due(t0 + TERMINAL_FLUSH);
    assert_eq!((ready.len(), ready[0].offset, ready[0].data.as_slice()), (1, 0, &b"abcd"[..]));
    assert!(!pace.has_pending());
}

#[test]
fn a_terminal_frame_that_does_not_continue_the_range_starts_its_own() {
    let phone = [to("p")];
    let t0 = tokio::time::Instant::now();
    let mut pace = TerminalPace::default();
    pace.merge(phone.to_vec(), &output_msg("t", 0, b"ab"), t0);
    // A gap (a dropped frame) must not be papered over by appending.
    pace.merge(phone.to_vec(), &output_msg("t", 5, b"cd"), t0);
    assert_eq!(pace.pending.len(), 2);
    assert_eq!(pace.pending[1].offset, 5);
}

#[test]
fn terminal_output_past_the_cap_drops_the_oldest_bytes() {
    let phone = [to("p")];
    let t0 = tokio::time::Instant::now();
    let mut pace = TerminalPace::default();
    let half = TERMINAL_PENDING_MAX_BYTES / 2;
    pace.merge(phone.to_vec(), &output_msg("t", 0, &vec![b'a'; half]), t0);
    pace.merge(phone.to_vec(), &output_msg("t", half as u64, &vec![b'b'; half]), t0);
    pace.merge(phone.to_vec(), &output_msg("t", (half * 2) as u64, &vec![b'c'; half]), t0);
    assert_eq!(pace.pending[0].data.len(), TERMINAL_PENDING_MAX_BYTES);
    // The oldest bytes are gone, so the offset the phone is told to draw
    // from has moved: it sees a gap and replays from the ring.
    assert_eq!(pace.pending[0].offset, half as u64);
    assert_eq!(pace.pending[0].data[0], b'b');
}

#[test]
fn terminal_jobs_queued_behind_a_frame_join_it() {
    let phone = [to("p")];
    let t0 = tokio::time::Instant::now();
    let mut pace = TerminalPace::default();
    pace.merge(phone.to_vec(), &output_msg("t", 0, b"a"), t0);
    let mut backlog = VecDeque::from([
        term_job(&phone, output_msg("t", 1, b"b")),
        // Another terminal, then a gap: both stay.
        term_job(&phone, output_msg("u", 0, b"x")),
        term_job(&phone, output_msg("t", 9, b"c")),
    ]);
    pace.absorb(&mut backlog, t0);
    assert_eq!((pace.pending.len(), pace.pending[0].data.as_slice(), backlog.len()), (1, &b"ab"[..], 2));
}

#[tokio::test]
async fn a_terminal_window_that_is_not_due_does_not_block() {
    // `wait_due` resolves only once the window is up; with nothing
    // pending it is never awaited (the select guards on `has_pending`).
    let t0 = tokio::time::Instant::now();
    let mut pace = TerminalPace::default();
    pace.merge(vec![to("p")], &output_msg("t", 0, b"a"), t0);
    let waited = tokio::time::timeout(TERMINAL_FLUSH / 2, pace.wait_due()).await;
    assert!(waited.is_err(), "the window is not up yet");
    tokio::time::sleep(TERMINAL_FLUSH).await;
    tokio::time::timeout(std::time::Duration::from_millis(50), pace.wait_due()).await.expect("the window is up");
}

fn sent(lane: &str, phone: &str, beat: Option<u64>, delivered: bool) -> Sent {
    Sent { lane: Some(lane.into()), phone: phone.into(), beat, events: Vec::new(), delivered }
}

#[test]
fn only_the_latest_heartbeat_decides_whether_one_is_owed() {
    let mut f = Flight::default();
    let (older, newer) = (f.next_beat("p"), f.next_beat("p"));
    f.lanes.insert("heartbeat".into(), 2);
    // The newer one lands first; the older failing after says nothing.
    f.settle(sent("heartbeat", "p", Some(newer), true));
    f.settle(sent("heartbeat", "p", Some(older), false));
    assert!(f.unsent_beats.is_empty());
    assert!(f.lanes.is_empty());
    // The latest failing is owed.
    let latest = f.next_beat("p");
    f.lanes.insert("heartbeat".into(), 1);
    f.settle(sent("heartbeat", "p", Some(latest), false));
    assert!(f.unsent_beats.contains_key("p"));
}

#[test]
fn only_a_refusal_for_too_many_holds_publishes_off() {
    use nostr_transport::{PublishResult, PublishVerdict};
    let refused = |detail: &str| PublishResult { verdict: PublishVerdict::Rejected, detail: Some(detail.into()) };
    assert!(rate_limited(&refused("rate-limited: slow down")));
    assert!(!rate_limited(&refused("blocked: not on the list")));
    assert!(!rate_limited(&PublishResult { verdict: PublishVerdict::Accepted, detail: None }));
}

#[test]
fn a_short_hold_off_does_not_cut_a_longer_one_short() {
    let quiet = Quiet::default();
    let now = tokio::time::Instant::now();
    let long = now + std::time::Duration::from_secs(16);
    quiet.hold(long);
    quiet.hold(now + std::time::Duration::from_secs(2));
    assert_eq!(quiet.until(), Some(long));
    let longer = now + std::time::Duration::from_secs(30);
    quiet.hold(longer);
    assert_eq!(quiet.until(), Some(longer));
}

/// Text that does not compress: it stays past what one event holds.
fn noise() -> String {
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    (0..100_000)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            char::from(b'a' + (x % 26) as u8)
        })
        .collect()
}

#[test]
fn an_oversize_message_is_split_into_fragments_tagged_only_with_their_recipient() {
    let (bridge, phone) = (generate_keypair(), generate_keypair());
    let mut f = EventFactory::new(bridge.clone());
    let events = f.events(&status(noise()), &to(&phone.pubkey_hex), 1000).unwrap();
    assert!(events.len() >= 3);
    assert!(events.iter().all(|e| tag(e, "seq").is_none() && tag(e, "d").is_none() && e.content.len() <= 65_535));
    assert!(events.iter().all(|e| e.created_at == events[0].created_at));
    let recipient = recipients::recipient_tag(&bridge.pubkey_hex, &phone.pubkey_hex);
    assert!(events.iter().all(|e| tag(e, "c") == Some(recipient.as_str())));
}

#[test]
fn each_fragment_of_a_split_heartbeat_has_its_own_d() {
    let (bridge, phone) = (generate_keypair(), generate_keypair());
    let mut f = EventFactory::new(bridge.clone());
    let BridgeToPhone::Sessions(mut list) = heartbeat() else { unreachable!() };
    list.machine = noise();
    let events = f.events(&BridgeToPhone::Sessions(list), &to(&phone.pubkey_hex), 1000).unwrap();
    assert!(events.len() >= 3);
    let recipient = recipients::recipient_tag(&bridge.pubkey_hex, &phone.pubkey_hex);
    for (i, e) in events.iter().enumerate() {
        assert_eq!(e.kind, SESSION_LIST_KIND);
        assert_eq!(tag(e, "d"), Some(fragment_d(&recipient, i).as_str()));
        assert_eq!(tag(e, "c"), Some(recipient.as_str()));
        assert_eq!(tag(e, "expiration").unwrap().parse::<u64>().unwrap(), e.created_at + SESSION_LIST_EXPIRY_SECONDS);
    }
}
