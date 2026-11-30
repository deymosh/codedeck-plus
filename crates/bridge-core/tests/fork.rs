//! `fork-session`: a new session from one of an existing session's prompts —
//! the transcript before it copied, the agent asked for a copy of its
//! conversation, the source left alone.

mod support;

use agent_protocol::{BridgeMessage, ForkPoint, HostMessage, SessionEvent, TurnState};
use protocol::common::{EntryBody, Role};
use protocol::events::BridgeToPhone;
use serde_json::json;
use support::*;

fn native(rig: &mut Rig, s: &str, id: &str) {
    rig.host_event(
        s,
        SessionEvent::Info {
            native_session_id: Some(id.into()),
            model: None,
            mode: None,
            title: None,
            persona: None,
            context_window: None,
            context_percentage: None,
        },
    );
}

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

fn fork(rig: &mut Rig, s: &str, seq: u64) {
    rig.send(json!({"v":12,"type":"fork-session","sessionId":s,"seq":seq}));
}

fn texts(rig: &Rig, s: &str) -> Vec<String> {
    rig.transcripts
        .entries(s)
        .into_iter()
        .filter_map(|e| match e.entry.body {
            EntryBody::Text { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn refused(rig: &mut Rig, why: &str) {
    let msgs = rig.messages();
    assert!(matches!(&msgs[0], BridgeToPhone::SessionPending(_)), "{msgs:?}");
    assert!(matches!(&msgs[1], BridgeToPhone::SessionFailed(f) if f.reason.contains(why)), "{msgs:?}");
    assert!(!rig.has_host_request(|m| matches!(m, BridgeMessage::StartSession(_))));
}

/// A session on `agent` that has held two exchanges; returns it and the
/// seq of each prompt.
fn conversation(rig: &mut Rig, agent: &str) -> (String, u64, u64) {
    rig.host_up();
    let s = rig.ready_session(agent);
    native(rig, &s, "conv-1");
    let one = exchange(rig, &s, "write the parser", "done, parser written");
    let two = exchange(rig, &s, "now add tests", "tests added");
    (s, one, two)
}

#[test]
fn a_later_prompt_forks_the_conversation_and_copies_the_transcript_before_it() {
    let mut rig = Rig::new();
    let (s, _, two) = conversation(&mut rig, "alpha");
    rig.send(json!({"v":12,"type":"set-option","sessionId":s,"option":"mode","value":"plan"}));
    let (id, _) = rig.host_request(|m| matches!(m, BridgeMessage::SetOption { .. }));
    rig.host_reply(&id, HostMessage::Ack);
    rig.take();

    // The topic the agent gave the source names its project.
    rig.say(&s, "<!-- session-meta: {\"topic\": \"Parser work\", \"project\": \"parsers\"} -->");
    rig.send(json!({"v":12,"type":"refresh-sessions"}));
    let source_project = last_heartbeat(&rig.messages()).sessions.into_iter().find(|x| x.id == s).unwrap().project;
    fork(&mut rig, &s, two);
    assert!(matches!(&rig.messages()[0], BridgeToPhone::SessionPending(_)));
    let (id, start) = rig.start_request();
    assert_ne!(start.session_id, s);
    assert_eq!(start.agent, "alpha");
    assert_eq!(start.mode.as_deref(), Some("plan"), "the source's settings, as they are now");
    assert_eq!(start.resume, None);
    assert_eq!(start.fork, Some(ForkPoint { from: "conv-1".into(), text: "now add tests".into(), occurrence: 0 }));

    // What the phone will fetch: everything before the prompt, from seq 1.
    let copied = rig.transcripts.entries(&start.session_id);
    assert_eq!(copied.first().map(|e| e.seq), Some(1));
    assert_eq!(texts(&rig, &start.session_id), ["write the parser", "done, parser written"]);
    // The source is untouched.
    assert_eq!(texts(&rig, &s), ["write the parser", "done, parser written", "now add tests", "tests added"]);

    rig.host_reply(&id, HostMessage::Ack);
    rig.host_event(&start.session_id, SessionEvent::Ready {});
    let msgs = rig.messages();
    let ready = msgs
        .iter()
        .find_map(|m| match m {
            BridgeToPhone::SessionReady(r) => Some(r),
            _ => None,
        })
        .expect("session-ready");
    assert_eq!(ready.session.title.as_deref(), Some("Parser work (fork)"));
    assert_eq!((source_project.as_str(), ready.session.project.as_str()), ("parsers", "parsers"));
    assert_eq!(ready.session.seq_high, Some(copied.len() as u64));

    // The copy asked for its topic already: the first message goes as typed.
    rig.send(json!({"v":12,"type":"input","sessionId":start.session_id,"text":"add property tests instead"}));
    let (_, prompt) = rig.host_request(|m| matches!(m, BridgeMessage::Prompt { .. }));
    assert!(matches!(prompt, BridgeMessage::Prompt { text, .. } if text == "add property tests instead"));
}

#[test]
fn the_fork_point_counts_identical_earlier_prompts() {
    let mut rig = Rig::new();
    rig.host_up();
    let s = rig.ready_session("alpha");
    native(&mut rig, &s, "conv-1");
    exchange(&mut rig, &s, "start", "ok");
    exchange(&mut rig, &s, "continue", "more");
    exchange(&mut rig, &s, "check the logs", "clean");
    let again = exchange(&mut rig, &s, "continue", "even more");
    fork(&mut rig, &s, again);
    let (_, start) = rig.start_request();
    assert_eq!(start.fork, Some(ForkPoint { from: "conv-1".into(), text: "continue".into(), occurrence: 1 }));
}

#[test]
fn the_first_prompt_forks_into_a_fresh_start_for_any_agent() {
    let mut rig = Rig::new();
    // Beta cannot fork a conversation; its first prompt needs no copy.
    let (s, one, two) = conversation(&mut rig, "beta");
    fork(&mut rig, &s, one);
    let (_, start) = rig.start_request();
    assert_eq!((start.fork, start.resume), (None, None));
    assert!(rig.transcripts.entries(&start.session_id).is_empty());
    rig.take();

    fork(&mut rig, &s, two);
    refused(&mut rig, "only be forked from its first message");
}

#[test]
fn a_fork_waits_for_the_running_turn_and_takes_only_prompts() {
    let mut rig = Rig::new();
    let (s, one, two) = conversation(&mut rig, "alpha");
    rig.host_event(&s, SessionEvent::Turn { state: TurnState::Running });
    rig.take();
    fork(&mut rig, &s, two);
    refused(&mut rig, "still working");

    rig.host_event(&s, SessionEvent::Turn { state: TurnState::Idle });
    rig.take();
    // The agent's reply to the first prompt.
    fork(&mut rig, &s, one + 1);
    refused(&mut rig, "Only a message you sent");
    fork(&mut rig, &s, 999);
    refused(&mut rig, "no longer in the session's transcript");
    fork(&mut rig, "nope", 1);
    refused(&mut rig, "no longer on this machine");
}

#[test]
fn a_conversation_the_agent_never_named_cannot_be_copied() {
    let mut rig = Rig::new();
    rig.host_up();
    let s = rig.ready_session("alpha");
    exchange(&mut rig, &s, "one", "a");
    let two = exchange(&mut rig, &s, "two", "b");
    fork(&mut rig, &s, two);
    refused(&mut rig, "nothing to copy");
}

#[test]
fn once_the_agent_names_its_copy_a_restart_continues_that_copy() {
    let mut rig = Rig::new();
    let (s, _, two) = conversation(&mut rig, "alpha");
    fork(&mut rig, &s, two);
    let (id, start) = rig.start_request();
    rig.host_reply(&id, HostMessage::Ack);
    rig.host_event(&start.session_id, SessionEvent::Ready {});
    native(&mut rig, &start.session_id, "conv-2");
    rig.take();

    let mut rig = rig.restart();
    rig.host_up();
    let starts: Vec<_> = rig
        .host_frames()
        .into_iter()
        .filter_map(|f| match f.message {
            BridgeMessage::StartSession(p) if p.session_id == start.session_id => Some(*p),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].resume.as_deref(), Some("conv-2"));
    assert_eq!(starts[0].fork, None);
}
