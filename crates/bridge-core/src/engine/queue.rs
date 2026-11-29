//! Messages queued behind the running turn (`input` with `queue`).
//!
//! The bridge holds them, not the agent: every agent gets the same queue,
//! which the phone can see (`queued` in the session list) and change
//! (`queued-action`) whatever the agent can do. They live on the session's
//! record, so a restart keeps what was acknowledged.
//!
//! - A queued message is held while a turn runs, a card waits on the user,
//!   or earlier ones are still held; otherwise it goes at once.
//! - When a turn ends, the next one goes — one per turn, in order.
//! - A turn that did not end the way the user queued them behind (a stop,
//!   or a restart of the bridge or the session) leaves them held until the
//!   user's next message has gone and its turn ended, or until
//!   `queued-action` sends one. Stopping never starts work by itself.

use agent_protocol::TurnState;
use protocol::commands::{InputMsg, QueuedAction, QueuedActionMsg};
use protocol::events::{BridgeToPhone, InputFailedMsg, InputFailedReason};

use super::Engine;
use crate::registry::QueuedMessage;

/// The most messages one session holds; a client is told when one more is
/// refused, so nothing it sent vanishes unseen.
pub const MAX_QUEUED: usize = 50;

impl Engine {
    /// `input` with `queue`: held, or sent at once when nothing is ahead of
    /// it. Answered like any input — `input-ack` once held or sent.
    pub(super) fn queue_input(&mut self, m: InputMsg) {
        let InputMsg { session_id, text, input_id, .. } = m;
        let Some(session) = self.sessions.get(&session_id) else {
            return self.input_not_running(session_id, input_id);
        };
        let Some(run) = session.run.as_ref() else {
            return self.input_not_running(session_id, input_id);
        };
        let busy = run.turn == TurnState::Running || !run.cards.is_empty();
        if !busy && session.rec.queued.is_empty() {
            if self.send_input(&session_id, text) {
                return self.input_delivered(session_id, input_id);
            }
            return self.input_not_running(session_id, input_id);
        }
        let id = input_id.clone().unwrap_or_else(|| self.system.new_id());
        let Some(session) = self.sessions.get_mut(&session_id) else { return };
        // A resend of a message still held (its sender saw no ack) is held once.
        if !session.rec.queued.iter().any(|q| q.id == id) {
            if session.rec.queued.len() >= MAX_QUEUED {
                log::info!("[Engine] Session {session_id} already holds {MAX_QUEUED} queued messages — one more refused");
                let detail = Some(format!("The session already holds {MAX_QUEUED} queued messages"));
                let reason = InputFailedReason::Error;
                return self.publish_all(BridgeToPhone::InputFailed(InputFailedMsg { session_id, reason, input_id, detail }));
            }
            session.rec.queued.push(QueuedMessage { id, text });
            self.registry_dirty |= session.listed;
            self.list_dirty = true;
        }
        self.input_delivered(session_id, input_id);
    }

    pub(super) fn on_queued_action(&mut self, m: QueuedActionMsg) {
        let Some(session) = self.sessions.get_mut(&m.session_id) else { return };
        let Some(at) = session.rec.queued.iter().position(|q| q.id == m.input_id) else {
            log::info!("[Engine] queued-action for {} in {} matched nothing held", m.input_id, m.session_id);
            return;
        };
        if m.action == QueuedAction::SendNow {
            let Some(run) = session.run.as_ref().filter(|r| r.started) else {
                log::info!("[Engine] Session {} is not running — its queued {} stays held", m.session_id, m.input_id);
                return;
            };
            // Any message while a question waits is taken as its answer; a
            // message queued for later is not one.
            if run.active_question().is_some() {
                log::info!("[Engine] Session {} waits on a question — its queued {} stays held", m.session_id, m.input_id);
                return;
            }
        }
        let held = session.rec.queued.remove(at);
        self.registry_dirty |= session.listed;
        self.list_dirty = true;
        if m.action == QueuedAction::SendNow {
            self.send_input(&m.session_id, held.text);
        }
    }

    /// A turn ended, or the last card of an idle one closed: the next held
    /// message goes, unless the queue waits for the user.
    pub(super) fn release_queued(&mut self, session_id: &str) {
        let Some(session) = self.sessions.get_mut(session_id) else { return };
        let Some(run) = session.run.as_ref() else { return };
        if run.queue_held || run.turn != TurnState::Idle || !run.cards.is_empty() || session.rec.queued.is_empty() {
            return;
        }
        let next = session.rec.queued.remove(0);
        self.registry_dirty |= session.listed;
        self.list_dirty = true;
        log::info!("[Engine] Session {session_id}'s turn ended — sending its next queued message");
        self.send_input(session_id, next.text);
    }
}
