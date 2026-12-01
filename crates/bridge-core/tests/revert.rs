//! `revert-session`: a session taken back to before one of its prompts, in
//! place — the agent asked to restore and cut, the transcript appended to,
//! never rewritten.

mod support;

use agent_protocol::{BridgeMessage, HostMessage, SessionEvent, TurnState};
use protocol::common::{EntryBody, Role};
use protocol::events::{BridgeToPhone, RevertAckMsg};
use serde_json::json;
use support::*;

/// Send `text`, then let the agent answer `reply` and finish the turn.
/// Returns the seq of the user's entry.
fn exchange(rig: &mut Rig, s: &str, text: &str, reply: &str) -> u64 {
    rig.send(json!({"v":12,"type":"input","sessionId":s,"text":text}));
    let seq = outputs(&rig.messages())
        .into_iter()
        .find(|(_, e)| matches!(&e.body, EntryBody::Text { role: Role::User, text: t } if t == text))
        .map(|(seq, _)| seq)
        .expect("the prompt's entry");
    rig.host_event(s, SessionEvent::Turn { state: TurnState::Running });
    rig.say(s, reply);
    rig.host_event(s, SessionEvent::Turn { state: TurnState::Idle });
    rig.take();
    seq
}

fn revert(rig: &mut Rig, s: &str, seq: u64) {
    rig.send(json!({"v":12,"type":"revert-session","sessionId":s,"seq":seq}));
}

fn acks(rig: &mut Rig) -> Vec<RevertAckMsg> {
    rig.messages()
        .into_iter()
        .filter_map(|m| match m {
            BridgeToPhone::RevertAck(a) => Some(a),
            _ => None,
        })
        .collect()
}

fn refused(rig: &mut Rig, why: &str) {
    let acks = acks(rig);
    assert!(matches!(&acks[..], [a] if !a.success && a.error.as_deref().is_some_and(|e| e.contains(why))), "{acks:?}");
    assert!(!rig.has_host_request(|m| matches!(m, BridgeMessage::RevertSession { .. })));
}

/// The agent's revert request, answered with `files`; returns what it asked.
fn agent_reverts(rig: &mut Rig, files: &[&str]) -> BridgeMessage {
    let (id, asked) = rig.host_request(|m| matches!(m, BridgeMessage::RevertSession { .. }));
    rig.host_reply(&id, HostMessage::Reverted { files: files.iter().map(|f| f.to_string()).collect() });
    asked
}

fn conversation(rig: &mut Rig, agent: &str) -> (String, u64, u64) {
    rig.host_up();
    let s = rig.ready_session(agent);
    let one = exchange(rig, &s, "write the parser", "done, parser written");
    let two = exchange(rig, &s, "now add tests", "tests added");
    (s, one, two)
}

#[test]
fn a_revert_asks_the_agent_then_appends_an_entry_naming_the_prompt() {
    let mut rig = Rig::new();
    let (s, _, two) = conversation(&mut rig, "alpha");
    let before = rig.transcripts.entries(&s);
    revert(&mut rig, &s, two);
    let asked = agent_reverts(&mut rig, &["src/parser_test.rs"]);
    assert_eq!(asked, BridgeMessage::RevertSession { session_id: s.clone(), text: "now add tests".into(), occurrence: 0 });

    let msgs = rig.messages();
    let out = outputs(&msgs);
    let high = before.last().unwrap().seq;
    assert!(
        matches!(&out[..], [(seq, e)] if *seq == high + 1
            && e.body == EntryBody::Revert { to_seq: two, files: vec!["src/parser_test.rs".into()] }),
        "{out:?}"
    );
    assert!(msgs.iter().any(|m| matches!(m, BridgeToPhone::RevertAck(a) if a.success && a.seq == two && a.error.is_none())));
    // Append-only: every entry before it is still there under its seq.
    assert_eq!(&rig.transcripts.entries(&s)[..before.len()], &before[..]);
}

#[test]
fn a_refused_revert_says_why_and_appends_nothing() {
    let mut rig = Rig::new();
    let (s, _, two) = conversation(&mut rig, "alpha");
    let before = rig.transcripts.entries(&s).len();
    revert(&mut rig, &s, two);
    let (id, _) = rig.host_request(|m| matches!(m, BridgeMessage::RevertSession { .. }));
    rig.host_reply(&id, HostMessage::Error { message: "no checkpoint for that message".into() });
    let acks = acks(&mut rig);
    assert!(matches!(&acks[..], [a] if !a.success && a.error.as_deref() == Some("no checkpoint for that message")), "{acks:?}");
    assert_eq!(rig.transcripts.entries(&s).len(), before);
}

#[test]
fn a_revert_waits_for_the_turn_and_takes_only_prompts_the_agent_can_revert() {
    let mut rig = Rig::new();
    let (s, one, two) = conversation(&mut rig, "alpha");
    rig.host_event(&s, SessionEvent::Turn { state: TurnState::Running });
    rig.take();
    revert(&mut rig, &s, two);
    refused(&mut rig, "still working");
    rig.host_event(&s, SessionEvent::Turn { state: TurnState::Idle });
    rig.take();

    revert(&mut rig, &s, one + 1);
    refused(&mut rig, "Only a message you sent");
    revert(&mut rig, &s, 999);
    refused(&mut rig, "no longer in the session's transcript");
    revert(&mut rig, "nope", 1);
    refused(&mut rig, "no longer on this machine");

    // Beta cannot revert at all.
    let (b, b_one, _) = conversation(&mut rig, "beta");
    revert(&mut rig, &b, b_one);
    refused(&mut rig, "cannot revert");
}

#[test]
fn input_is_refused_while_the_agent_reverts() {
    let mut rig = Rig::new();
    let (s, _, two) = conversation(&mut rig, "alpha");
    revert(&mut rig, &s, two);
    let (id, _) = rig.host_request(|m| matches!(m, BridgeMessage::RevertSession { .. }));
    revert(&mut rig, &s, two);
    refused(&mut rig, "already being reverted");
    rig.send(json!({"v":12,"type":"input","sessionId":s,"text":"too soon","inputId":"i1"}));
    assert!(rig.messages().iter().any(|m| matches!(m, BridgeToPhone::InputFailed(f) if f.input_id.as_deref() == Some("i1"))));
    assert!(!rig.has_host_request(|m| matches!(m, BridgeMessage::Prompt { .. })));

    rig.host_reply(&id, HostMessage::Reverted { files: vec![] });
    rig.take();
    rig.send(json!({"v":12,"type":"input","sessionId":s,"text":"now it goes"}));
    assert!(rig.has_host_request(|m| matches!(m, BridgeMessage::Prompt { text, .. } if text == "now it goes")));
}

#[test]
fn a_reverted_prompt_cannot_be_reverted_again_and_no_longer_counts() {
    let mut rig = Rig::new();
    rig.host_up();
    let s = rig.ready_session("alpha");
    exchange(&mut rig, &s, "start", "ok");
    let gone = exchange(&mut rig, &s, "continue", "more");
    revert(&mut rig, &s, gone);
    agent_reverts(&mut rig, &[]);
    rig.take();

    // The agent's conversation no longer holds the first "continue".
    let again = exchange(&mut rig, &s, "continue", "more, again");
    revert(&mut rig, &s, again);
    let asked = agent_reverts(&mut rig, &[]);
    assert!(matches!(asked, BridgeMessage::RevertSession { occurrence: 0, .. }), "{asked:?}");
    rig.take();

    revert(&mut rig, &s, gone);
    refused(&mut rig, "already reverted");
}

#[test]
fn the_agent_host_stopping_answers_a_revert_in_flight() {
    let mut rig = Rig::new();
    let (s, _, two) = conversation(&mut rig, "alpha");
    revert(&mut rig, &s, two);
    rig.host_request(|m| matches!(m, BridgeMessage::RevertSession { .. }));
    rig.input(bridge_core::Input::HostDown { reason: "crashed".into() });
    let acks = acks(&mut rig);
    assert!(matches!(&acks[..], [a] if !a.success), "{acks:?}");
}
