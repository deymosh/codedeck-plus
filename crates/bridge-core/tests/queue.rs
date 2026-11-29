//! Messages queued behind the running turn: held by the bridge, listed for
//! the phone, sent one per finished turn, and held for the user after a stop
//! or a restart.

mod support;

use agent_protocol::{BridgeMessage, HostMessage, PermissionRequest, QuestionRequest, QuestionSpec, SessionEvent, TurnState};
use protocol::common::{EntryBody, PermissionOption, PermissionOptionKind, QueuedInput, Role, ToolKind};
use protocol::events::{BridgeToPhone, InputFailedReason};
use serde_json::json;
use support::*;

/// The prompts the engine handed the host since the last take, in order.
fn prompts(rig: &mut Rig) -> Vec<String> {
    rig.host_frames()
        .into_iter()
        .filter_map(|f| match f.message {
            BridgeMessage::Prompt { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn queue(rig: &mut Rig, s: &str, id: &str, text: &str) {
    rig.send(json!({"v":12,"type":"input","sessionId":s,"text":text,"inputId":id,"queue":true}));
}

fn queued(rig: &mut Rig) -> Vec<QueuedInput> {
    rig.send(json!({"v":12,"type":"refresh-sessions"}));
    last_heartbeat(&rig.messages()).sessions[0].queued.clone()
}

fn turn(rig: &mut Rig, s: &str, state: TurnState) {
    rig.host_event(s, SessionEvent::Turn { state });
}

/// A session with its first message sent and that turn running.
fn running_session(rig: &mut Rig) -> String {
    rig.host_up();
    let s = rig.ready_session("alpha");
    rig.send(json!({"v":12,"type":"input","sessionId":s,"text":"fix the build"}));
    turn(rig, &s, TurnState::Running);
    rig.take();
    s
}

fn user_texts(msgs: &[BridgeToPhone]) -> Vec<String> {
    outputs(msgs)
        .into_iter()
        .filter_map(|(_, e)| match e.body {
            EntryBody::Text { role: Role::User, text } => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn a_queued_message_waits_for_the_turn_then_goes_one_per_turn() {
    let mut rig = Rig::new();
    let s = running_session(&mut rig);
    queue(&mut rig, &s, "q1", "then run lint");
    queue(&mut rig, &s, "q2", "and the tests");
    let msgs = rig.messages();
    // Acknowledged as held, listed, and neither in the transcript nor sent.
    assert!(msgs.iter().any(|m| matches!(m, BridgeToPhone::InputAck(a) if a.input_id == "q1")));
    assert!(user_texts(&msgs).is_empty());
    assert!(prompts(&mut rig).is_empty());
    let ids: Vec<_> = queued(&mut rig).into_iter().map(|q| (q.id, q.preview)).collect();
    assert_eq!(ids, [("q1".into(), "then run lint".into()), ("q2".into(), "and the tests".into())]);

    turn(&mut rig, &s, TurnState::Idle);
    assert_eq!(prompts(&mut rig), ["then run lint"]);
    assert_eq!(user_texts(&rig.messages()), ["then run lint"], "written when it goes, not when it came");
    assert_eq!(queued(&mut rig).len(), 1);

    // The next one waits for the turn the first one started.
    turn(&mut rig, &s, TurnState::Running);
    assert!(prompts(&mut rig).is_empty());
    turn(&mut rig, &s, TurnState::Idle);
    assert_eq!(prompts(&mut rig), ["and the tests"]);
    assert!(queued(&mut rig).is_empty());
}

#[test]
fn a_queued_message_with_nothing_ahead_of_it_goes_at_once() {
    let mut rig = Rig::new();
    rig.host_up();
    let s = rig.ready_session("alpha");
    queue(&mut rig, &s, "q1", "hello");
    assert_eq!(prompts(&mut rig).len(), 1);
    assert!(rig.messages().iter().any(|m| matches!(m, BridgeToPhone::InputAck(a) if a.input_id == "q1")));
    assert!(queued(&mut rig).is_empty());
}

#[test]
fn a_message_sent_without_queue_still_reaches_the_running_turn() {
    let mut rig = Rig::new();
    let s = running_session(&mut rig);
    queue(&mut rig, &s, "q1", "later");
    rig.send(json!({"v":12,"type":"input","sessionId":s,"text":"now, please"}));
    assert_eq!(prompts(&mut rig), ["now, please"]);
    assert_eq!(queued(&mut rig).len(), 1);
}

#[test]
fn a_stop_holds_the_queue_until_the_users_next_turn_has_ended() {
    let mut rig = Rig::new();
    let s = running_session(&mut rig);
    queue(&mut rig, &s, "q1", "then run lint");
    rig.send(json!({"v":12,"type":"interrupt","sessionId":s}));
    turn(&mut rig, &s, TurnState::Idle);
    assert!(prompts(&mut rig).is_empty(), "a stop never starts work by itself");
    assert_eq!(queued(&mut rig).len(), 1);

    // A queued message while held joins the queue rather than jumping it.
    queue(&mut rig, &s, "q2", "and the tests");
    assert!(prompts(&mut rig).is_empty());

    rig.send(json!({"v":12,"type":"input","sessionId":s,"text":"try again"}));
    assert_eq!(prompts(&mut rig), ["try again"]);
    turn(&mut rig, &s, TurnState::Running);
    turn(&mut rig, &s, TurnState::Idle);
    assert_eq!(prompts(&mut rig), ["then run lint"]);
}

#[test]
fn send_now_and_remove_act_on_one_held_message() {
    let mut rig = Rig::new();
    let s = running_session(&mut rig);
    queue(&mut rig, &s, "q1", "first");
    queue(&mut rig, &s, "q2", "second");
    rig.send(json!({"v":12,"type":"queued-action","sessionId":s,"inputId":"q2","action":"send-now"}));
    assert_eq!(prompts(&mut rig), ["second"], "into the running turn");
    rig.send(json!({"v":12,"type":"queued-action","sessionId":s,"inputId":"q1","action":"remove"}));
    assert!(queued(&mut rig).is_empty());
    // An id no longer held is ignored.
    rig.send(json!({"v":12,"type":"queued-action","sessionId":s,"inputId":"q1","action":"send-now"}));
    turn(&mut rig, &s, TurnState::Idle);
    assert!(prompts(&mut rig).is_empty());
}

#[test]
fn a_card_waiting_on_the_user_holds_the_message_back_too() {
    let mut rig = Rig::new();
    let s = running_session(&mut rig);
    rig.host_ask(HostMessage::RequestPermission(PermissionRequest {
        session_id: s.clone(),
        request_id: "r1".into(),
        tool_name: "Bash".into(),
        kind: ToolKind::Execute,
        title: "rm -rf build".into(),
        description: None,
        locations: vec![],
        options: vec![PermissionOption { id: "allow".into(), label: "Allow".into(), kind: PermissionOptionKind::AllowOnce }],
        subagent: None,
        reason: None,
        hook: None,
        hook_plugin: None,
    }));
    rig.take();
    // Even with the agent saying idle, an open card means the turn waits.
    turn(&mut rig, &s, TurnState::Idle);
    queue(&mut rig, &s, "q1", "later");
    assert!(prompts(&mut rig).is_empty());
    assert_eq!(queued(&mut rig).len(), 1);
    // Answered, the card no longer holds it back: the turn is already over.
    rig.send(json!({"v":12,"type":"permission-response","sessionId":s,"requestId":"r1","optionId":"allow"}));
    assert_eq!(prompts(&mut rig), ["later"]);
}

#[test]
fn send_now_never_answers_a_waiting_question() {
    let mut rig = Rig::new();
    let s = running_session(&mut rig);
    queue(&mut rig, &s, "q1", "then run lint");
    rig.host_ask(HostMessage::AskQuestion(QuestionRequest {
        session_id: s.clone(),
        request_id: "ask".into(),
        questions: vec![QuestionSpec { header: None, question: "Which?".into(), options: vec![], multi_select: false }],
    }));
    rig.take();
    rig.send(json!({"v":12,"type":"queued-action","sessionId":s,"inputId":"q1","action":"send-now"}));
    assert!(!rig.has_host_request(|m| matches!(m, BridgeMessage::QuestionOutcome(_))), "not taken as the answer");
    assert_eq!(queued(&mut rig).len(), 1, "still held");
}

#[test]
fn a_restart_keeps_the_queue_held_until_the_user_acts() {
    let mut rig = Rig::new();
    let s = running_session(&mut rig);
    queue(&mut rig, &s, "q1", "then run lint");

    let mut rig = rig.restart();
    assert_eq!(last_heartbeat(&rig.messages()).sessions[0].queued.len(), 1, "kept across the restart");
    rig.host_up();
    let _ = rig.start_request();
    turn(&mut rig, &s, TurnState::Running);
    turn(&mut rig, &s, TurnState::Idle);
    assert!(prompts(&mut rig).is_empty(), "the turn it waited for died with the bridge");
    rig.send(json!({"v":12,"type":"queued-action","sessionId":s,"inputId":"q1","action":"send-now"}));
    assert_eq!(prompts(&mut rig), ["then run lint"]);
}

#[test]
fn an_agent_that_died_mid_turn_leaves_the_queue_held() {
    let mut rig = Rig::new();
    let s = running_session(&mut rig);
    queue(&mut rig, &s, "q1", "then run lint");
    rig.host_event(&s, SessionEvent::Ended { error: Some("boom".into()), resume_lost: false });
    let (id, _) = rig.start_request();
    rig.host_reply(&id, HostMessage::Ack);
    turn(&mut rig, &s, TurnState::Running);
    turn(&mut rig, &s, TurnState::Idle);
    assert!(prompts(&mut rig).is_empty(), "the turn it waited for never ended");
    assert_eq!(queued(&mut rig).len(), 1);
}

#[test]
fn a_resend_is_held_once_and_a_full_queue_refuses_with_a_reason() {
    let mut rig = Rig::new();
    let s = running_session(&mut rig);
    queue(&mut rig, &s, "q0", "x");
    queue(&mut rig, &s, "q0", "x");
    assert_eq!(queued(&mut rig).len(), 1);
    for i in 1..bridge_core::MAX_QUEUED {
        queue(&mut rig, &s, &format!("q{i}"), "x");
    }
    rig.take();
    queue(&mut rig, &s, "over", "x");
    let refused = rig.messages().into_iter().find_map(|m| match m {
        BridgeToPhone::InputFailed(f) => Some(f),
        _ => None,
    });
    let refused = refused.expect("refused, not dropped");
    assert_eq!((refused.input_id.as_deref(), refused.reason), (Some("over"), InputFailedReason::Error));
    assert!(refused.detail.is_some());
    assert_eq!(queued(&mut rig).len(), bridge_core::MAX_QUEUED);
}

#[test]
fn a_long_message_is_listed_by_its_start() {
    let mut rig = Rig::new();
    let s = running_session(&mut rig);
    let long = "word ".repeat(100);
    queue(&mut rig, &s, "q1", &long);
    let preview = queued(&mut rig).remove(0).preview;
    assert!(preview.ends_with('…') && preview.chars().count() <= protocol::common::QUEUED_PREVIEW_CHARS + 1, "{preview}");
    turn(&mut rig, &s, TurnState::Idle);
    assert_eq!(prompts(&mut rig), [long], "the whole text goes");
}
