//! Agents that are not on the machine: listed with their install state,
//! installed and removed when the phone asks, and the sessions that wait
//! for an install.

mod support;

use agent_protocol::{AgentInfo, BridgeMessage, Frame, HostMessage};
use bridge_core::Input;
use protocol::common::{AgentInstall, AgentSupports};
use protocol::events::BridgeToPhone;
use serde_json::json;
use support::*;

/// "omega" as a host reports it before it is installed: a name and a state.
fn omega(install: AgentInstall) -> AgentInfo {
    AgentInfo {
        id: "omega".into(),
        display_name: "Omega".into(),
        modes: vec![],
        efforts: vec![],
        default_mode: None,
        default_effort: None,
        default_persona: None,
        supports: AgentSupports::default(),
        credentials: vec![],
        unavailable_reason: None,
        install,
        style: None,
        version: None,
    }
}

/// "omega" once installed: everything a driver reports.
fn omega_ready() -> AgentInfo {
    AgentInfo { id: "omega".into(), display_name: "Omega".into(), install: AgentInstall::Ready { removable: true }, ..beta() }
}

fn agent_changed(rig: &mut Rig, agent: AgentInfo) {
    rig.input(Input::HostFrame(Box::new(Frame::notification(HostMessage::AgentChanged { agent: Box::new(agent) }))));
}

fn listed_install(msgs: &[BridgeToPhone], id: &str) -> AgentInstall {
    last_heartbeat(msgs).agents.into_iter().find(|a| a.id == id).expect("the agent is listed").install
}

fn agent_ack(msgs: &[BridgeToPhone]) -> (bool, Option<String>) {
    msgs.iter()
        .find_map(|m| match m {
            BridgeToPhone::AgentAck(a) => Some((a.success, a.error.clone())),
            _ => None,
        })
        .expect("an agent-ack")
}

#[test]
fn an_agent_not_installed_is_listed_and_runs_no_session() {
    let mut rig = Rig::new();
    rig.host_up_with(vec![alpha(), omega(AgentInstall::NotInstalled {})]);
    rig.advance(1_000);
    assert_eq!(listed_install(&rig.messages(), "omega"), AgentInstall::NotInstalled {});

    rig.send(json!({"v":12,"type":"create-session","agent":"omega"}));
    let msgs = rig.messages();
    assert!(msgs.iter().any(|m| matches!(m, BridgeToPhone::SessionFailed(f) if f.reason.contains("Omega is not installed"))), "{msgs:?}");
    assert!(!rig.has_host_request(|m| matches!(m, BridgeMessage::StartSession(_))));
}

#[test]
fn installing_an_agent_shows_its_progress_then_runs_sessions() {
    let mut rig = Rig::new();
    rig.host_up_with(vec![alpha(), omega(AgentInstall::NotInstalled {})]);
    rig.take();

    rig.send(json!({"v":12,"type":"agent-action","agent":"omega","action":"install"}));
    let (id, msg) = rig.host_request(|m| matches!(m, BridgeMessage::InstallAgent { .. }));
    assert_eq!(msg, BridgeMessage::InstallAgent { agent: "omega".into() });
    rig.host_reply(&id, HostMessage::Ack);
    assert_eq!(agent_ack(&rig.messages()), (true, None));

    agent_changed(&mut rig, omega(AgentInstall::Installing {}));
    rig.advance(1_000);
    assert_eq!(listed_install(&rig.messages(), "omega"), AgentInstall::Installing {});

    agent_changed(&mut rig, omega_ready());
    rig.advance(1_000);
    let msgs = rig.messages();
    assert_eq!(listed_install(&msgs, "omega"), AgentInstall::Ready { removable: true });
    assert!(last_heartbeat(&msgs).agents.iter().any(|a| a.id == "omega" && a.modes.len() == 1));
    rig.ready_session("omega");
}

#[test]
fn a_session_waits_while_its_agent_installs() {
    let mut rig = Rig::new();
    rig.host_up_with(vec![alpha(), omega_ready()]);
    let s = rig.ready_session("omega");

    // The host comes back with the agent being installed again (its files
    // were gone): the session's restart waits for it rather than fail.
    rig.input(Input::HostDown { reason: "exit 1".into() });
    rig.host_up_with(vec![alpha(), omega(AgentInstall::Installing {})]);
    assert!(!rig.has_host_request(|m| matches!(m, BridgeMessage::StartSession(_))));

    agent_changed(&mut rig, omega_ready());
    let (_, params) = rig.start_request();
    assert_eq!(params.session_id, s);
}

#[test]
fn a_waiting_session_fails_when_the_install_does() {
    let mut rig = Rig::new();
    rig.host_up_with(vec![alpha(), omega_ready()]);
    rig.ready_session("omega");
    rig.input(Input::HostDown { reason: "exit 1".into() });
    rig.host_up_with(vec![alpha(), omega(AgentInstall::Installing {})]);
    rig.take();

    agent_changed(&mut rig, omega(AgentInstall::Failed { reason: "HTTP 503".into() }));
    assert!(!rig.has_host_request(|m| matches!(m, BridgeMessage::StartSession(_))));
    let msgs = rig.messages();
    let texts: Vec<String> = outputs(&msgs).into_iter().map(|(_, e)| format!("{:?}", e.body)).collect();
    assert!(texts.iter().any(|t| t.contains("Omega could not be installed: HTTP 503")), "{texts:?}");
}

#[test]
fn a_refused_removal_is_reported_with_the_reason() {
    let mut rig = Rig::new();
    rig.host_up_with(vec![alpha(), omega_ready()]);
    rig.take();
    rig.send(json!({"v":12,"type":"agent-action","agent":"alpha","action":"remove"}));
    let (id, msg) = rig.host_request(|m| matches!(m, BridgeMessage::RemoveAgent { .. }));
    assert_eq!(msg, BridgeMessage::RemoveAgent { agent: "alpha".into() });
    rig.host_reply(&id, HostMessage::Error { message: "Alpha is on this machine outside CodeDeck.".into() });
    assert_eq!(agent_ack(&rig.messages()), (false, Some("Alpha is on this machine outside CodeDeck.".into())));
}

#[test]
fn an_agent_action_without_a_host_is_refused() {
    let mut rig = Rig::new();
    rig.send(json!({"v":12,"type":"agent-action","agent":"omega","action":"install"}));
    let (success, error) = agent_ack(&rig.messages());
    assert!(!success);
    assert!(error.unwrap().contains("not running yet"));

    rig.host_up_with(vec![alpha(), omega(AgentInstall::NotInstalled {})]);
    rig.send(json!({"v":12,"type":"agent-action","agent":"omega","action":"install"}));
    rig.take();
    rig.input(Input::HostDown { reason: "exit 1".into() });
    let (success, error) = agent_ack(&rig.messages());
    assert!(!success);
    assert!(error.unwrap().contains("stopped"));
}

/// The heartbeat names an agent's style by its hash only; the style itself
/// goes to the client that asks for it.
#[test]
fn an_agent_style_is_advertised_by_hash_and_sent_when_asked() {
    let mut rig = Rig::new();
    rig.host_up();
    let style = alpha().style.unwrap();
    rig.send(json!({"v":12,"type":"refresh-sessions"}));
    let lists: Vec<_> = rig.messages().into_iter().filter_map(|m| match m { BridgeToPhone::Sessions(l) => Some(l), _ => None }).collect();
    let agents = &lists.last().expect("a heartbeat").agents;
    let hash_of = |id: &str| agents.iter().find(|a| a.id == id).unwrap().style_hash.clone();
    assert_eq!(hash_of("alpha"), Some(style.hash()));
    assert_eq!(hash_of("beta"), None);

    rig.send(json!({"v":12,"type":"agent-style-request","agent":"alpha"}));
    let answer = rig.messages().into_iter().find_map(|m| match m { BridgeToPhone::AgentStyle(s) => Some(s), _ => None }).unwrap();
    assert_eq!((answer.style_hash, answer.style), (Some(style.hash()), Some(style)));

    rig.send(json!({"v":12,"type":"agent-style-request","agent":"nobody"}));
    let answer = rig.messages().into_iter().find_map(|m| match m { BridgeToPhone::AgentStyle(s) => Some(s), _ => None }).unwrap();
    assert_eq!((answer.agent.as_str(), answer.style_hash, answer.style), ("nobody", None, None));
}

/// The heartbeat carries each agent's release as the host reported it, so
/// no session has to announce it.
#[test]
fn an_agent_version_is_advertised_in_the_heartbeat() {
    let mut rig = Rig::new();
    rig.host_up();
    rig.send(json!({"v":12,"type":"refresh-sessions"}));
    let lists: Vec<_> = rig.messages().into_iter().filter_map(|m| match m { BridgeToPhone::Sessions(l) => Some(l), _ => None }).collect();
    let agents = &lists.last().expect("a heartbeat").agents;
    let version_of = |id: &str| agents.iter().find(|a| a.id == id).unwrap().version.clone();
    assert_eq!(version_of("alpha").as_deref(), Some("1.2.3"));
    assert_eq!(version_of("beta"), None);
}

/// A release read after the agent is ready only updates the catalog: the
/// agent's state did not change, so nothing is asked of the host again.
#[test]
fn a_version_arriving_later_only_updates_the_catalog() {
    let mut rig = Rig::new();
    rig.host_up_with(vec![alpha(), delta()]);
    rig.advance(1_000);
    rig.take();

    agent_changed(&mut rig, AgentInfo { version: Some("4.5.6".into()), ..delta() });
    assert!(rig.host_frames().is_empty(), "a version alone asks nothing of the host");
    rig.advance(1_000);
    let agents = last_heartbeat(&rig.messages()).agents;
    assert_eq!(agents.iter().find(|a| a.id == "delta").unwrap().version.as_deref(), Some("4.5.6"));
}
