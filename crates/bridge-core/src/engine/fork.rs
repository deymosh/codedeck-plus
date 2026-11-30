//! `fork-session`: a new session that continues an existing one's
//! conversation up to one of its prompts.
//!
//! The bridge owns the transcript, so the copy of what the phone sees is
//! made here, from the source's entries before the prompt; the agent's own
//! copy of the conversation is the driver's (`StartSession.fork`). Forking
//! at the session's first prompt needs nothing of the agent: there is no
//! conversation before it, so the new session simply starts fresh.

use agent_protocol::{ForkPoint, TurnState};
use protocol::commands::{CreateSessionMsg, ForkSessionMsg};
use protocol::common::{EntryBody, OutputEntry, Role};
use protocol::events::{BridgeToPhone, SessionPendingMsg};

use super::Engine;

/// What a fork brings to the session it creates.
pub(crate) struct ForkStart {
    /// The agent's conversation to copy; `None` = a fresh start.
    pub point: Option<ForkPoint>,
    pub title: Option<String>,
    /// The source's project name: a copy is not asked for its topic again,
    /// so it keeps the one the conversation already has.
    pub project: Option<String>,
    /// The source's transcript before the prompt, renumbered from 1.
    pub entries: Vec<OutputEntry>,
}

const FORK_SUFFIX: &str = " (fork)";

impl Engine {
    pub(super) fn on_fork_session(&mut self, m: ForkSessionMsg) {
        let session_id = self.system.new_id();
        match self.fork_plan(&m) {
            Ok((create, fork)) => {
                log::info!("[Engine] Fork {} at seq {} into {session_id}", m.session_id, m.seq);
                self.create_session(session_id, create, Some(fork));
            }
            Err(reason) => {
                // The same two steps a refused create gives, so the phone's
                // placeholder shows the reason.
                let now = self.now_iso();
                self.publish_all(BridgeToPhone::SessionPending(SessionPendingMsg {
                    pending_id: session_id.clone(),
                    machine: self.config.machine.clone(),
                    created_at: now,
                }));
                log::info!("[Engine] Fork of {} at seq {} refused: {reason}", m.session_id, m.seq);
                self.refuse_session(&session_id, reason);
            }
        }
    }

    fn fork_plan(&self, m: &ForkSessionMsg) -> Result<(CreateSessionMsg, ForkStart), String> {
        let source = self.sessions.get(&m.session_id).ok_or("That session is no longer on this machine.")?;
        if source.run.as_ref().is_some_and(|r| r.turn == TurnState::Running) {
            return Err("The session is still working — stop it or wait for the turn to end, then fork.".into());
        }
        let rec = &source.rec;
        let before = self
            .transcripts
            .read(&m.session_id, (1, m.seq))
            .map_err(|err| format!("The session's transcript could not be read: {err}"))?;
        let Some((target, prefix)) = before.split_last().filter(|(last, _)| last.seq == m.seq) else {
            return Err("That message is no longer in the session's transcript.".into());
        };
        let EntryBody::Text { role: Role::User, text } = &target.entry.body else {
            return Err("Only a message you sent can be forked from.".into());
        };
        // A transcript cut by retention may have lost earlier prompts: only
        // one that still starts at seq 1 can show the prompt is the first.
        let complete = prefix.first().map_or(target.seq, |e| e.seq) == 1;
        let first =
            complete && !prefix.iter().any(|e| matches!(&e.entry.body, EntryBody::Text { role: Role::User, .. }));
        let create = CreateSessionMsg {
            agent: rec.agent.clone(),
            mode: rec.mode.clone(),
            effort: rec.effort.clone(),
            model: rec.model.clone(),
            persona: rec.persona.clone(),
            cwd: Some(rec.cwd.clone()),
            create_cwd: None,
            provider_id: rec.provider_id.clone(),
        };
        if first {
            return Ok((create, ForkStart { point: None, title: None, project: None, entries: Vec::new() }));
        }
        let agent = self.catalog.get(&rec.agent).ok_or("The session's agent is no longer on this machine.")?;
        if !agent.supports.fork {
            return Err(format!("{} can only be forked from its first message.", agent.display_name));
        }
        let from = rec
            .native_session_id
            .clone()
            .ok_or("The agent never said which conversation this session is, so there is nothing to copy.")?;
        let occurrence = prefix
            .iter()
            .filter(|e| matches!(&e.entry.body, EntryBody::Text { role: Role::User, text: t } if t == text))
            .count();
        let title = rec.title.as_ref().map(|t| if t.ends_with(FORK_SUFFIX) { t.clone() } else { format!("{t}{FORK_SUFFIX}") });
        let point = ForkPoint { from, text: text.clone(), occurrence: u32::try_from(occurrence).unwrap_or(u32::MAX) };
        let entries = prefix.iter().map(|e| e.entry.clone()).collect();
        Ok((create, ForkStart { point: Some(point), title, project: Some(rec.project.clone()), entries }))
    }

    /// Write a new session's first entries, seq 1 on, without sending them:
    /// the phone fetches them when it opens the session, as any transcript.
    pub(super) fn seed_transcript(&mut self, session_id: &str, entries: Vec<OutputEntry>) {
        for (i, entry) in entries.iter().enumerate() {
            let seq = i as u64 + 1;
            if let Err(err) = self.transcripts.append(session_id, seq, entry) {
                log::error!("[Engine] Transcript append failed for {session_id} (seq {seq}): {err}");
            }
        }
        if !entries.is_empty() {
            self.seq_highs.insert(session_id.to_string(), entries.len() as u64);
        }
    }
}
