//! `revert-session`: take a session back, in place, to before one of its
//! prompts.
//!
//! The agent does the work — it restores the files its edits changed and
//! cuts its own conversation (`BridgeMessage::RevertSession`). The bridge's
//! transcript stays append-only, so range sync never has to forget a seq:
//! once the agent answered, a `revert` entry naming the prompt's seq is
//! appended, and every client folds the entries from there up to it into
//! one row.

use agent_protocol::{BridgeMessage, HostMessage, TurnState};
use protocol::commands::RevertSessionMsg;
use protocol::common::{EntryBody, Role};
use protocol::events::{BridgeToPhone, RevertAckMsg, SyncEntry};

use super::host::HostCall;
use super::Engine;
use crate::io::Addressee;
use crate::session::Phase;

/// What the agent is asked, for the reply to finish.
#[derive(Debug)]
pub(crate) struct RevertCall {
    pub session_id: String,
    pub seq: u64,
    pub to: Addressee,
}

impl Engine {
    pub(super) fn on_revert_session(&mut self, m: RevertSessionMsg, phone: &str) {
        let to = self.reply_to(phone);
        let (text, occurrence) = match self.revert_target(&m) {
            Ok(target) => target,
            Err(reason) => {
                log::info!("[Engine] Revert of {} to seq {} refused: {reason}", m.session_id, m.seq);
                return self.revert_ack(to, m.session_id, m.seq, Err(reason));
            }
        };
        log::info!("[Engine] Reverting {} to before seq {}", m.session_id, m.seq);
        let call = RevertCall { session_id: m.session_id.clone(), seq: m.seq, to: to.clone() };
        let message = BridgeMessage::RevertSession { session_id: m.session_id.clone(), text, occurrence };
        if self.call(HostCall::Revert(call), message).is_none() {
            return self.revert_ack(to, m.session_id, m.seq, Err("The agent host is not running.".into()));
        }
        if let Some(run) = self.run_mut(&m.session_id) {
            run.reverting = true;
        }
    }

    /// The prompt `m` names, as the agent is asked for it: its text and how
    /// many identical prompts come before it.
    fn revert_target(&self, m: &RevertSessionMsg) -> Result<(String, u32), String> {
        let session = self.sessions.get(&m.session_id).ok_or("That session is no longer on this machine.")?;
        let agent = self.catalog.get(&session.rec.agent).ok_or("The session's agent is no longer on this machine.")?;
        if !agent.supports.revert {
            return Err(format!("{} cannot revert a session.", agent.display_name));
        }
        let run = session
            .run
            .as_ref()
            .filter(|r| r.started && r.phase == Phase::Ready)
            .ok_or("The session is not running — open it again, then revert.")?;
        if run.reverting {
            return Err("The session is already being reverted.".into());
        }
        if run.turn == TurnState::Running || !run.cards.is_empty() {
            return Err("The session is still working — stop it or wait for the turn to end, then revert.".into());
        }
        let entries = self
            .transcripts
            .read(&m.session_id, (1, u64::MAX))
            .map_err(|err| format!("The session's transcript could not be read: {err}"))?;
        let at = entries.iter().position(|e| e.seq == m.seq).ok_or("That message is no longer in the session's transcript.")?;
        let EntryBody::Text { role: Role::User, text } = &entries[at].entry.body else {
            return Err("Only a message you sent can be reverted to.".into());
        };
        // A later revert that reaches back to or before this prompt has
        // taken it back already: it is not the conversation any more.
        let taken_back =
            entries[at..].iter().any(|e| matches!(e.entry.body, EntryBody::Revert { to_seq, .. } if to_seq <= m.seq));
        if taken_back {
            return Err("That message was already reverted.".into());
        }
        // Prompts an earlier revert took back are not in the agent's
        // conversation, so they do not count among identical ones.
        let gone = reverted_ranges(&entries);
        let occurrence = entries[..at]
            .iter()
            .filter(|e| !gone.iter().any(|(from, to)| (*from..*to).contains(&e.seq)))
            .filter(|e| matches!(&e.entry.body, EntryBody::Text { role: Role::User, text: t } if t == text))
            .count();
        Ok((text.clone(), u32::try_from(occurrence).unwrap_or(u32::MAX)))
    }

    pub(super) fn on_revert_reply(&mut self, call: RevertCall, result: Result<HostMessage, String>) {
        let RevertCall { session_id, seq, to } = call;
        if let Some(run) = self.run_mut(&session_id) {
            run.reverting = false;
        }
        let files = match result {
            Ok(HostMessage::Reverted { files }) => files,
            Ok(_) => return self.revert_ack(to, session_id, seq, Err("The agent answered with the wrong reply.".into())),
            Err(err) => {
                log::info!("[Engine] The agent could not revert {session_id} to before seq {seq}: {err}");
                return self.revert_ack(to, session_id, seq, Err(err));
            }
        };
        log::info!("[Engine] Reverted {session_id} to before seq {seq} ({} files restored)", files.len());
        if self.sessions.contains_key(&session_id) {
            let entry = self.entry(EntryBody::Revert { to_seq: seq, files });
            self.append(&session_id, vec![entry]);
            self.list_dirty = true;
        }
        self.revert_ack(to, session_id, seq, Ok(()));
    }

    fn revert_ack(&mut self, to: Addressee, session_id: String, seq: u64, result: Result<(), String>) {
        let msg = RevertAckMsg { session_id, seq, success: result.is_ok(), error: result.err() };
        self.out.publish_addressed(vec![to], BridgeToPhone::RevertAck(msg));
    }
}

/// The seq ranges earlier reverts took back, `[to_seq, revert)` each.
fn reverted_ranges(entries: &[SyncEntry]) -> Vec<(u64, u64)> {
    entries
        .iter()
        .filter_map(|e| match e.entry.body {
            EntryBody::Revert { to_seq, .. } => Some((to_seq, e.seq)),
            _ => None,
        })
        .collect()
}
