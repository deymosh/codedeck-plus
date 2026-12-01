//! Commands from phones: ingest, then one handler per message type.

use agent_protocol::{BridgeMessage, PlanOutcome, QuestionReply, SelectOutcome};
use protocol::commands::{
    CreateFolderMsg, CreateSessionMsg, InputMsg, PermissionResponseMsg, PersonasRequestMsg, PhoneToBridge, PlanResponseMsg,
    PluginActionMsg, QuestionAnswer, QuestionResponseMsg, SetOptionMsg, UploadFileMsg,
};
use protocol::common::{
    TerminalVia, is_valid_provider_base_url, AgentAction, AgentStyle, EntryBody, Role, SessionOption, PROVIDER_BASE_URL_ERROR,
};
use protocol::events::{
    AgentAckMsg, BridgeToPhone, CloseSessionAckMsg, FolderAckMsg, InputAckMsg, InputFailedMsg,
    AgentStyleMsg, CommandsMsg, InputFailedReason, ModelsMsg, PersonasMsg, PluginAckMsg, SessionFailedMsg, SessionPendingMsg,
};

use super::fork::ForkStart;
use super::{ConversationDelete, Engine, HostCall};
use crate::catalog::{is_effort, is_mode};
use crate::io::{Addressee, Effect, FileOutcome, InboundEvent, Via};
use crate::registry::{project_of, SessionRecord};
use crate::session::{option_answer, permission_summary, CardKind, Phase, Runner, Session, StartKind};
/// The wire name of a command, for logs. (Commands can carry secrets, so
/// they are never logged whole.)
fn type_name(msg: &PhoneToBridge) -> &'static str {
    match msg {
        PhoneToBridge::Input(_) => "input",
        PhoneToBridge::QueuedAction(_) => "queued-action",
        PhoneToBridge::PermissionResponse(_) => "permission-response",
        PhoneToBridge::QuestionResponse(_) => "question-response",
        PhoneToBridge::PlanResponse(_) => "plan-response",
        PhoneToBridge::SetOption(_) => "set-option",
        PhoneToBridge::SyncRequest(_) => "sync-request",
        PhoneToBridge::SyncAck(_) => "sync-ack",
        PhoneToBridge::CreateSession(_) => "create-session",
        PhoneToBridge::ForkSession(_) => "fork-session",
        PhoneToBridge::RevertSession(_) => "revert-session",
        PhoneToBridge::RefreshSessions(_) => "refresh-sessions",
        PhoneToBridge::CloseSession(_) => "close-session",
        PhoneToBridge::Interrupt(_) => "interrupt",
        PhoneToBridge::StopTask(_) => "stop-task",
        PhoneToBridge::CreateFolder(_) => "create-folder",
        PhoneToBridge::UploadFile(_) => "upload-file",
        PhoneToBridge::UsageRequest(_) => "usage-request",
        PhoneToBridge::ModelsRequest(_) => "models-request",
        PhoneToBridge::AgentStyleRequest(_) => "agent-style-request",
        PhoneToBridge::CommandsRequest(_) => "commands-request",
        PhoneToBridge::PersonasRequest(_) => "personas-request",
        PhoneToBridge::PluginsRequest(_) => "plugins-request",
        PhoneToBridge::PluginAction(_) => "plugin-action",
        PhoneToBridge::AgentAction(_) => "agent-action",
        PhoneToBridge::McpRequest(_) => "mcp-request",
        PhoneToBridge::McpAction(_) => "mcp-action",
        PhoneToBridge::SessionMcpRequest(_) => "session-mcp-request",
        PhoneToBridge::SessionMcpToggle(_) => "session-mcp-toggle",
        PhoneToBridge::PermissionRulesRequest(_) => "permission-rules-request",
        PhoneToBridge::PermissionRulesRemove(_) => "permission-rules-remove",
        PhoneToBridge::AccountsRequest(_) => "accounts-request",
        PhoneToBridge::AccountAction(_) => "account-action",
        PhoneToBridge::SetCredentials(_) => "set-credentials",
        PhoneToBridge::PairRequest(_) => "pair-request",
        PhoneToBridge::SetProviderProfile(_) => "set-provider-profile",
        PhoneToBridge::ProviderProfilesRequest(_) => "provider-profiles-request",
        PhoneToBridge::SessionKey(_) => "session-key",
        PhoneToBridge::Presence(_) => "presence",
        PhoneToBridge::TerminalOpen(_) => "terminal-open",
        PhoneToBridge::TerminalInput(_) => "terminal-input",
        PhoneToBridge::TerminalResize(_) => "terminal-resize",
        PhoneToBridge::TerminalReplay(_) => "terminal-replay",
        PhoneToBridge::TerminalTakeover(_) => "terminal-takeover",
        PhoneToBridge::TerminalClose(_) => "terminal-close",
        PhoneToBridge::WebSignIn(_) => "web-sign-in",
        PhoneToBridge::WebBrowsersRequest(_) => "web-browsers-request",
        PhoneToBridge::WebBrowserSignOut(_) => "web-browser-sign-out",
    }
}

fn short(pubkey: &str) -> &str {
    pubkey.get(..8).unwrap_or(pubkey)
}

impl Engine {
    pub(super) fn on_relay_event(&mut self, event: &InboundEvent, via: Via) {
        let now_secs = self.now() / 1000;
        match via {
            Via::Pairing => {
                if let Some(req) = self.ingest.accept_pairing(event, &self.config.keys, now_secs) {
                    self.on_pair_request(req, &event.pubkey);
                }
            }
            // Every way a command can reach the bridge: over a relay, or over
            // the bridge's own link (directly, or with Tor in front of it).
            Via::Relay | Via::Direct | Via::Onion => {
                if !self.paired.iter().any(|p| p.pubkey_hex == event.pubkey) {
                    log::info!("[Engine] Ignoring event from unknown pubkey: {}...", short(&event.pubkey));
                    return;
                }
                let keys = self.payload_keys(&event.pubkey, now_secs);
                // A phone's keystrokes ride the live kind. Their per-terminal
                // `seq` is what keeps a replayed one from typing twice, so
                // they must not take a slot in the command dedup set: a burst
                // of typing would push command ids out of it and reopen the
                // replay window that remembering them closes.
                let accepted = if event.kind == protocol::kinds::LIVE_KIND {
                    self.ingest.accept_live(event, &self.config.keys, &keys, now_secs)
                } else {
                    let accepted = self.ingest.accept(event, &self.config.keys, &keys, now_secs);
                    // The id is durable before the command runs. The cursor is
                    // otherwise written only on the heartbeat, and a crash in
                    // between leaves the relay's `since` replay free to run the
                    // same command a second time (a duplicate session, input
                    // sent twice).
                    if accepted.is_some() {
                        self.persist_cursor();
                    }
                    accepted
                };
                let Some((msg, key)) = accepted else { return };
                // The live kind carries terminal input from a phone and
                // nothing else.
                if event.kind == protocol::kinds::LIVE_KIND && !matches!(msg, PhoneToBridge::TerminalInput(_)) {
                    log::info!("[Engine] Ignoring a live event that is not terminal input");
                    return;
                }
                log::info!("[Engine] Received {} from {}...", type_name(&msg), short(&event.pubkey));
                let client = Addressee { phone: event.pubkey.clone(), key: key.clone() };
                // Any command says its client is running; a `presence` also
                // says whether it still wants the shared updates, which
                // session it watches and which terminal it shows.
                if self.note_presence(&event.pubkey, &key, &msg) {
                    self.want_list(client.clone());
                }
                self.requester = Some(client);
                match msg {
                    PhoneToBridge::SessionKey(m) => {
                        self.grant_session_key(&event.pubkey, m.session_key, &key);
                    }
                    PhoneToBridge::Presence(_) => {}
                    msg => self.dispatch(msg, &event.pubkey, super::terminal::via_of(via)),
                }
                self.requester = None;
            }
        }
    }

    /// Run one command of `phone` (an identity, hex). `via` is the way it
    /// came, which only the terminal keeps, for its audit.
    pub(super) fn dispatch(&mut self, msg: PhoneToBridge, phone: &str, via: TerminalVia) {
        match msg {
            PhoneToBridge::Input(m) => self.on_input(m),
            PhoneToBridge::QueuedAction(m) => self.on_queued_action(m),
            PhoneToBridge::PermissionResponse(m) => self.on_permission_response(m),
            PhoneToBridge::QuestionResponse(m) => self.on_question_response(m),
            PhoneToBridge::PlanResponse(m) => self.on_plan_response(m),
            PhoneToBridge::SetOption(m) => self.on_set_option(m),
            PhoneToBridge::SyncRequest(m) => {
                let sync_id = self.system.new_id();
                let seq_high = self.seq_highs.get(&m.session_id).copied().unwrap_or(0);
                // The chunks go to the client that asked, alone.
                let to = self.requester.clone().unwrap_or_else(|| Addressee::identity(phone));
                self.sync.request(
                    &mut self.out,
                    self.transcripts.as_ref(),
                    sync_id,
                    &m.session_id,
                    &to,
                    &m.have_ranges,
                    seq_high,
                );
            }
            PhoneToBridge::SyncAck(m) => self.sync.ack(&mut self.out, &m.sync_id, &m.ranges),
            PhoneToBridge::CreateSession(m) => self.on_create_session(m),
            PhoneToBridge::ForkSession(m) => self.on_fork_session(m),
            PhoneToBridge::RevertSession(m) => self.on_revert_session(m, phone),
            // Only the asking client: the others' lists did not go stale.
            PhoneToBridge::RefreshSessions(_) => {
                if let Some(client) = self.requester.clone() {
                    self.want_list(client);
                }
            }
            PhoneToBridge::CloseSession(m) => self.on_close_session(&m.session_id),
            PhoneToBridge::Interrupt(m) => self.interrupt(&m.session_id),
            PhoneToBridge::StopTask(m) => self.stop_task(&m.session_id, &m.task_id),
            PhoneToBridge::CreateFolder(m) => self.on_create_folder(m),
            PhoneToBridge::UploadFile(m) => self.on_upload_file(m),
            PhoneToBridge::UsageRequest(m) => self.on_usage_request(&m.session_id),
            PhoneToBridge::ModelsRequest(m) => self.on_models_request(m.agent),
            PhoneToBridge::AgentStyleRequest(m) => self.on_agent_style_request(m.agent, phone),
            PhoneToBridge::CommandsRequest(m) => self.on_commands_request(m.session_id),
            PhoneToBridge::PersonasRequest(m) => self.on_personas_request(m),
            PhoneToBridge::PluginsRequest(m) => self.on_plugins_request(m.agent, m.available),
            PhoneToBridge::PluginAction(m) => self.on_plugin_action(m),
            PhoneToBridge::AgentAction(m) => self.on_agent_action(m.agent, m.action),
            PhoneToBridge::McpRequest(m) => self.on_mcp_request(m.agent),
            PhoneToBridge::McpAction(m) => self.on_mcp_action(m),
            PhoneToBridge::SessionMcpRequest(m) => self.on_session_mcp_request(m.session_id),
            PhoneToBridge::SessionMcpToggle(m) => self.on_session_mcp_toggle(m),
            PhoneToBridge::PermissionRulesRequest(m) => self.on_permission_rules_request(m.agent, phone),
            PhoneToBridge::PermissionRulesRemove(m) => self.on_permission_rules_remove(m.agent, m.ids, phone),
            PhoneToBridge::AccountsRequest(m) => self.on_accounts_request(m.agent, m.all, phone),
            PhoneToBridge::AccountAction(m) => self.on_account_action(m.agent, m.account, m.action, phone),
            PhoneToBridge::SetCredentials(m) => self.on_set_credentials(m, phone),
            PhoneToBridge::PairRequest(m) => self.on_pair_request(m, phone),
            // Handled on arrival.
            PhoneToBridge::SessionKey(_) | PhoneToBridge::Presence(_) => {}
            PhoneToBridge::SetProviderProfile(m) => self.on_set_provider_profile(m, phone),
            PhoneToBridge::ProviderProfilesRequest(_) => {
                let msg = self.provider_profiles_msg();
                self.publish_to(phone, msg);
            }
            // Terminals: the engine decides, the runtime runs their shells
            // (see the `terminal` module).
            PhoneToBridge::TerminalOpen(m) => self.on_terminal_open(m, via),
            PhoneToBridge::TerminalInput(m) => self.on_terminal_input(m, via),
            PhoneToBridge::TerminalResize(m) => self.on_terminal_resize(m, via),
            PhoneToBridge::TerminalReplay(m) => self.on_terminal_replay(m, via),
            PhoneToBridge::TerminalTakeover(m) => self.on_terminal_takeover(m, via),
            PhoneToBridge::TerminalClose(m) => self.on_terminal_close(m, via),
            PhoneToBridge::WebSignIn(m) => self.on_web_sign_in(&m.code, phone),
            PhoneToBridge::WebBrowsersRequest(_) => self.on_web_browsers_request(),
            PhoneToBridge::WebBrowserSignOut(m) => self.on_web_browser_sign_out(m.id),
        }
    }

    fn on_input(&mut self, m: InputMsg) {
        if m.queue {
            return self.queue_input(m);
        }
        if self.send_input(&m.session_id, m.text) {
            self.input_delivered(m.session_id, m.input_id);
            return;
        }
        log::info!("[Engine] No live session for input to {}", m.session_id);
        self.input_not_running(m.session_id, m.input_id);
    }

    /// `input-ack`, when the sender gave an id to answer.
    pub(super) fn input_delivered(&mut self, session_id: String, input_id: Option<String>) {
        if let Some(input_id) = input_id {
            self.publish_all(BridgeToPhone::InputAck(InputAckMsg { session_id, input_id }));
        }
    }

    /// `input-failed` for a session that cannot take input: `no-session` for
    /// one never heard of, `error` for one known but not running.
    pub(super) fn input_not_running(&mut self, session_id: String, input_id: Option<String>) {
        let reason = if self.sessions.contains_key(&session_id) { InputFailedReason::Error } else { InputFailedReason::NoSession };
        self.publish_all(BridgeToPhone::InputFailed(InputFailedMsg { session_id, reason, input_id, detail: None }));
    }

    fn on_permission_response(&mut self, m: PermissionResponseMsg) {
        let card = self.run_ref(&m.session_id).and_then(|r| r.cards.get(&m.request_id));
        let option = match card.map(|c| &c.kind) {
            Some(CardKind::Permission { options }) => options.iter().find(|o| o.id == m.option_id).cloned(),
            _ => {
                log::info!("[Engine] permission-response for {} in {} matched nothing pending", m.request_id, m.session_id);
                return;
            }
        };
        let Some(option) = option else {
            log::info!("[Engine] Option '{}' is not offered for {}", m.option_id, m.request_id);
            return;
        };
        let answer = BridgeMessage::PermissionOutcome(SelectOutcome::Selected { option_id: option.id });
        self.close_card(&m.session_id, &m.request_id, answer, permission_summary(option.kind));
    }

    fn on_plan_response(&mut self, m: PlanResponseMsg) {
        let card = self.run_ref(&m.session_id).and_then(|r| r.cards.get(&m.request_id));
        let (option, revise) = match card.map(|c| &c.kind) {
            Some(CardKind::Plan { options, revise }) => (options.iter().find(|o| o.id == m.option_id).cloned(), revise.clone()),
            _ => {
                log::info!("[Engine] plan-response for {} in {} matched nothing pending", m.request_id, m.session_id);
                return;
            }
        };
        let Some(option) = option else {
            log::info!("[Engine] Plan option '{}' is not offered for {}", m.option_id, m.request_id);
            return;
        };
        // Feedback goes with the option that sends the plan back, and with
        // nothing else: an approval is not a request for changes.
        let feedback = m
            .feedback
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty() && revise.as_deref() == Some(option.id.as_str()));
        // An approving option's mode change comes back from the agent as
        // session info.
        let answer = BridgeMessage::PlanOutcome(PlanOutcome::Selected { option_id: option.id, feedback: feedback.clone() });
        self.close_card(&m.session_id, &m.request_id, answer, &option.label);
        // The feedback is the user's own words to the agent, so the transcript
        // keeps them the way it keeps a typed message.
        if let Some(text) = feedback {
            let entry = self.entry(EntryBody::Text { role: Role::User, text });
            self.append(&m.session_id, vec![entry]);
        }
    }

    fn on_question_response(&mut self, m: QuestionResponseMsg) {
        let card = self.run_ref(&m.session_id).and_then(|r| r.cards.get(&m.request_id));
        let answer = match (card.map(|c| &c.kind), m.answer) {
            (Some(CardKind::Question { .. }), QuestionAnswer::Text { text }) => Some(QuestionReply::Text { text }),
            (Some(CardKind::Question { questions, .. }), QuestionAnswer::Options { selected }) => {
                questions.get(m.index as usize).and_then(|q| option_answer(q, &selected))
            }
            _ => None,
        };
        let answered = answer.is_some_and(|a| self.answer_question(&m.session_id, &m.request_id, m.index, a));
        if !answered {
            log::info!(
                "[Engine] question-response for {}#{} in {} matched nothing pending",
                m.request_id,
                m.index,
                m.session_id
            );
        }
    }

    /// Change a session's mode, effort or model. The value must be one its
    /// agent advertises; a refused change publishes nothing, so the phone
    /// keeps showing what it knew.
    fn on_set_option(&mut self, m: SetOptionMsg) {
        let Some(session) = self.sessions.get(&m.session_id) else { return };
        if !session.run.as_ref().is_some_and(|r| r.started) {
            log::info!("[Engine] set-option for {}, which is not running", m.session_id);
            return;
        }
        let Some(agent) = self.catalog.get(&session.rec.agent) else { return };
        let refused = match m.option {
            SessionOption::Mode => (!is_mode(agent, &m.value)).then(|| format!("not a {} mode", agent.id)),
            SessionOption::Effort => (!is_effort(agent, &m.value)).then(|| format!("not a {} effort level", agent.id)),
            // An agent that has no personas has nothing to switch between.
            SessionOption::Persona => (!agent.supports.personas).then(|| format!("{} has no personas", agent.id)),
            // A session bound to a provider profile may only use that
            // profile's models: any other id would be sent to the provider.
            SessionOption::Model => session.rec.provider_id.as_ref().and_then(|pid| match self.profiles.get(pid) {
                None => Some(format!("provider profile '{pid}' was deleted")),
                Some(p) if !p.models.iter().any(|x| x.id == m.value) => Some(format!("not a model of provider profile '{pid}'")),
                Some(_) => None,
            }),
        };
        if let Some(why) = refused {
            log::info!("[Engine] {:?} '{}' refused for {}: {why}", m.option, m.value, m.session_id);
            return;
        }
        self.call(
            HostCall::SetOption { session_id: m.session_id.clone(), option: m.option, value: m.value.clone() },
            BridgeMessage::SetOption { session_id: m.session_id, option: m.option, value: m.value },
        );
    }

    /// A session from the phone: `session-pending` at once, then
    /// `session-ready` or `session-failed` — never a session that silently
    /// never appears.
    fn on_create_session(&mut self, m: CreateSessionMsg) {
        let session_id = self.system.new_id();
        self.create_session(session_id, m, None);
    }

    /// Create `session_id` from `m`; a fork also brings the conversation it
    /// starts on, and the transcript before that point.
    pub(super) fn create_session(&mut self, session_id: String, m: CreateSessionMsg, fork: Option<ForkStart>) {
        let create_cwd = m.create_cwd == Some(true);
        let cwd = self.workspace.resolve_cwd(m.cwd.as_deref(), create_cwd);
        if create_cwd {
            self.list_dirty = true;
        }
        log::info!(
            "[Engine] Create {} session {session_id} in {cwd} (model {:?}, mode {:?}, effort {:?}, provider {:?})",
            m.agent,
            m.model,
            m.mode,
            m.effort,
            m.provider_id
        );
        let now = self.now_iso();
        self.publish_all(BridgeToPhone::SessionPending(SessionPendingMsg {
            pending_id: session_id.clone(),
            machine: self.config.machine.clone(),
            created_at: now.clone(),
        }));

        let agent = match self.catalog.usable(&m.agent) {
            Ok(agent) => agent.clone(),
            Err(reason) => return self.refuse_session(&session_id, reason),
        };
        let profile = m.provider_id.as_ref().map(|id| (id, self.profiles.get(id)));
        if let Some((id, profile)) = profile {
            // Checked here too, not only at start, so the phone gets the plain
            // reason on the card it is looking at.
            let refusal = if !agent.supports.providers {
                Some(format!(
                    "{} does not support custom provider profiles — it always uses its own configured providers.",
                    agent.display_name
                ))
            } else {
                match profile {
                    None => Some(format!("Unknown provider profile '{id}' — it may have been deleted on this machine.")),
                    Some(p) if p.agent != agent.id => {
                        Some(format!("Provider profile '{}' is not one of {}'s.", p.label, agent.display_name))
                    }
                    Some(p) if !is_valid_provider_base_url(&p.base_url) => Some(format!(
                        "Provider profile '{}' has an insecure base URL ({}) — {PROVIDER_BASE_URL_ERROR}. Its API token would travel in cleartext. Edit the profile in Settings and save it again.",
                        p.label, p.base_url
                    )),
                    Some(p) if p.auth_token.is_none() => {
                        Some(format!("Provider profile '{}' has no API token stored — set one in Settings first.", p.label))
                    }
                    Some(_) => None,
                }
            };
            if let Some(reason) = refusal {
                return self.refuse_session(&session_id, reason);
            }
        }
        // A provider-bound session defaults to the profile's model: the
        // agent's own default is not one the provider serves.
        let model = m.model.clone().or_else(|| {
            m.provider_id.as_ref().and_then(|id| self.profiles.get(id)).and_then(|p| p.fallback_model()).map(str::to_string)
        });
        // An unknown mode or effort falls back to the agent's default rather
        // than failing the session.
        let mode = m.mode.filter(|x| {
            let known = is_mode(&agent, x);
            if !known {
                log::info!("[Engine] Create session {session_id}: ignoring unknown mode '{x}'");
            }
            known
        });
        let effort = m.effort.filter(|x| {
            let known = is_effort(&agent, x);
            if !known {
                log::info!("[Engine] Create session {session_id}: ignoring unknown effort '{x}'");
            }
            known
        });
        // A persona is only sent to an agent that has them; the session is
        // not recorded as running one until the agent reports which. An
        // agent that lacks the requested persona leaves the session on its
        // default and says so.
        let persona = m.persona.filter(|p| {
            let known = agent.supports.personas;
            if !known {
                log::info!("[Engine] Create session {session_id}: ignoring persona '{p}' — {} has no personas", agent.id);
            }
            known
        });
        let mut rec = SessionRecord {
            session_id: session_id.clone(),
            agent: agent.id.clone(),
            project: project_of(&cwd),
            cwd,
            native_session_id: None,
            previous_native_session_id: None,
            model,
            provider_id: m.provider_id,
            // Recorded as the agent's defaults, so the session is never listed
            // with no mode or effort at all.
            effort: effort.or_else(|| agent.default_effort.clone()),
            mode: mode.or_else(|| agent.default_mode.clone()),
            persona: None,
            title: None,
            created_at: now.clone(),
            last_activity: now,
            committed: false,
            context_window: None,
            context_percentage: None,
            queued: Vec::new(),
        };
        let mut point = None;
        if let Some(fork) = fork {
            rec.title = fork.title;
            if let Some(project) = fork.project {
                rec.project = project;
            }
            point = fork.point;
            self.seed_transcript(&session_id, fork.entries);
        }
        // A forked conversation asked for its topic already.
        let mut run = Runner::new(Phase::Pending, StartKind::Create, rec.title.is_some());
        run.pending_persona = persona;
        run.fork = point;
        self.sessions.insert(session_id.clone(), Session { rec, listed: false, run: Some(run) });
        // Stored as pending, so a restart before the agent answers still
        // answers the phone.
        self.registry_dirty = true;
        self.spawn(&session_id);
    }

    pub(super) fn refuse_session(&mut self, session_id: &str, reason: String) {
        log::info!("[Engine] Create session {session_id} refused: {reason}");
        self.publish_all(BridgeToPhone::SessionFailed(SessionFailedMsg { pending_id: session_id.to_string(), reason }));
    }

    fn on_close_session(&mut self, session_id: &str) {
        let existed = self.sessions.contains_key(session_id);
        self.close_runner(session_id, "Session closed");
        // Every conversation a record points to was started by the bridge (a
        // session can only be created fresh), so the agent's copy goes too —
        // including one dropped as missing, which may exist after all.
        if let Some(Session { rec, .. }) = self.sessions.remove(session_id) {
            for conversation_id in [rec.native_session_id, rec.previous_native_session_id].into_iter().flatten() {
                self.delete_conversation(ConversationDelete {
                    session_id: session_id.to_string(),
                    agent: rec.agent.clone(),
                    cwd: rec.cwd.clone(),
                    conversation_id,
                });
            }
        }
        let now = self.now();
        self.tombstones.add(session_id, now);
        self.registry_dirty = true;
        if let Err(err) = self.transcripts.remove(session_id) {
            log::warn!("[Engine] Removing the transcript of {session_id} failed: {err}");
        }
        self.seq_highs.remove(session_id);
        self.publish_all(BridgeToPhone::CloseSessionAck(CloseSessionAckMsg {
            session_id: session_id.to_string(),
            success: existed,
        }));
        self.list_dirty = true;
    }

    fn on_create_folder(&mut self, m: CreateFolderMsg) {
        let result = self.workspace.create_folder(m.root.as_deref(), &m.path);
        let (success, path, error) = match result {
            Ok(path) => {
                self.list_dirty = true;
                (true, Some(path), None)
            }
            Err(err) => {
                log::info!("[Engine] create-folder '{}' refused: {err}", m.path);
                (false, None, Some(err))
            }
        };
        self.publish_all(BridgeToPhone::FolderAck(FolderAckMsg { request_id: m.request_id, success, path, error }));
    }

    fn on_upload_file(&mut self, m: UploadFileMsg) {
        let (session_id, input_id) = match &m {
            UploadFileMsg::Blossom(b) => (&b.session_id, &b.input_id),
            UploadFileMsg::Chunk(c) => (&c.session_id, &c.input_id),
        };
        // A resend of a file already in the session: answered at its first
        // piece, with nothing downloaded or written again.
        if let Some(id) = input_id {
            let now = self.now();
            if self.delivered_files.contains(session_id, id, now) {
                self.input_delivered(session_id.clone(), input_id.clone());
                return;
            }
        }
        if self.run_ref(session_id).is_none() {
            log::info!("[Engine] A file for {session_id}, which is not running — dropped");
            // Answered only when the sender can match the answer: without an
            // id, every refused chunk would be one more failure to show.
            if input_id.is_some() {
                self.input_not_running(session_id.clone(), input_id.clone());
            }
            return;
        }
        self.out.push(Effect::HandleFileUpload(m));
    }

    /// The runtime is done with a file: it goes to the session (once — a
    /// resend is only acknowledged), and the sender hears how it ended.
    /// As with a refused chunk, a failure is answered only to a sender that
    /// gave an id.
    pub(super) fn on_file_settled(&mut self, session_id: String, input_id: Option<String>, outcome: FileOutcome) {
        match outcome {
            // Two sends of one file that overlapped: the first one in counts.
            FileOutcome::Ready(_) if input_id.as_deref().is_some_and(|id| self.delivered_files.contains(&session_id, id, self.now())) => {
                self.input_delivered(session_id, input_id);
            }
            FileOutcome::Ready(text) => {
                if self.send_input(&session_id, text) {
                    // Only now: a file saved for a session that stopped
                    // meanwhile was not delivered, and its resend must be.
                    if let Some(id) = &input_id {
                        let now = self.now();
                        self.delivered_files.add(&session_id, id, now);
                    }
                    self.input_delivered(session_id, input_id);
                } else {
                    log::warn!("[Engine] A file for {session_id} could not be delivered: no live session");
                    if input_id.is_some() {
                        self.input_not_running(session_id, input_id);
                    }
                }
            }
            FileOutcome::AlreadyDelivered => self.input_delivered(session_id, input_id),
            FileOutcome::Failed(detail) => {
                log::warn!("[Engine] A file for {session_id} was not received: {detail}");
                if input_id.is_some() {
                    self.publish_all(BridgeToPhone::InputFailed(InputFailedMsg {
                        session_id,
                        reason: InputFailedReason::File,
                        input_id,
                        detail: Some(detail),
                    }));
                }
            }
        }
    }

    fn on_usage_request(&mut self, session_id: &str) {
        let Some(session) = self.sessions.get(session_id) else { return };
        if !self.is_running(session_id) {
            return;
        }
        // Subscription usage is priced and windowed for the agent's own
        // provider; for a custom provider those numbers would be wrong, so
        // nothing is sent.
        if session.rec.provider_id.is_some() {
            log::info!("[Engine] usage-request for provider-bound session {session_id} withheld");
            return;
        }
        if !self.catalog.get(&session.rec.agent).is_some_and(|a| a.supports.usage) {
            return;
        }
        self.call(
            HostCall::GetUsage { session_id: session_id.to_string() },
            BridgeMessage::GetUsage { session_id: session_id.to_string() },
        );
    }

    fn on_models_request(&mut self, agent: String) {
        let error = match self.catalog.usable(&agent) {
            Err(reason) => Some(reason),
            Ok(_) => {
                let sent = self.call(HostCall::ListModels { agent: agent.clone() }, BridgeMessage::ListModels { agent: agent.clone() });
                sent.is_none().then(|| "The agent host is not running — try again in a moment.".to_string())
            }
        };
        if let Some(error) = error {
            log::info!("[Engine] models-request: {error}");
            self.publish_all(BridgeToPhone::Models(ModelsMsg { agent, models: vec![], default_model: None, error: Some(error) }));
        }
    }

    /// `agent`'s style, to the client that asked only: the others have
    /// theirs, or ask when they need it. An agent without a style, or not
    /// known here, is answered with none.
    fn on_agent_style_request(&mut self, agent: String, phone: &str) {
        let style = self.catalog.get(&agent).and_then(|a| a.style.clone());
        let style_hash = style.as_ref().map(AgentStyle::hash);
        self.publish_to(phone, BridgeToPhone::AgentStyle(AgentStyleMsg { agent, style_hash, style }));
    }

    /// Why `agent`'s plugins cannot be managed here, if they cannot.
    fn plugins_unusable(&self, agent: &str) -> Option<String> {
        match self.catalog.usable(agent) {
            Err(reason) => Some(reason),
            Ok(a) if !a.supports.plugins => Some(format!("{} has no plugins to manage.", a.display_name)),
            Ok(_) => None,
        }
    }

    fn on_plugins_request(&mut self, agent: String, available: bool) {
        let error = self.plugins_unusable(&agent).or_else(|| {
            let call = HostCall::ListPlugins { agent: agent.clone() };
            let sent = self.call(call, BridgeMessage::ListPlugins { agent: agent.clone(), available });
            sent.is_none().then(|| "The agent host is not running — try again in a moment.".to_string())
        });
        if let Some(error) = error {
            log::info!("[Engine] plugins-request: {error}");
            self.publish_all(BridgeToPhone::Plugins(Self::plugins_error(agent, error)));
        }
    }

    /// The target goes to the agent as a command-line argument, never through
    /// a shell; one that is empty, starts with `-` (it would read as an
    /// option) or holds control characters is refused here.
    fn on_plugin_action(&mut self, m: PluginActionMsg) {
        let PluginActionMsg { agent, action, target, .. } = m;
        let target = target.trim().to_string();
        let malformed = target.is_empty() || target.starts_with('-') || target.len() > 1024 || target.chars().any(char::is_control);
        let error = if malformed {
            Some("That is not a plugin or marketplace name.".to_string())
        } else {
            self.plugins_unusable(&agent).or_else(|| {
                let call = HostCall::PluginAction { agent: agent.clone(), action, target: target.clone() };
                let sent = self.call(call, BridgeMessage::PluginAction { agent: agent.clone(), action, target: target.clone() });
                sent.is_none().then(|| "The agent host is not running — try again in a moment.".to_string())
            })
        };
        if let Some(error) = error {
            log::info!("[Engine] plugin-action {action:?} {target}: {error}");
            self.publish_all(BridgeToPhone::PluginAck(PluginAckMsg { agent, action, target, success: false, error: Some(error), message: None }));
        }
    }

    /// Install or remove an agent. The host knows what it can do — whether
    /// the agent is already there, whether CodeDeck can remove it — and says
    /// why not; the outcome shows in the agent's `install`.
    fn on_agent_action(&mut self, agent: String, action: AgentAction) {
        let error = match self.catalog.known(&agent) {
            Err(error) => Some(error),
            Ok(_) => {
                let message = match action {
                    AgentAction::Install => BridgeMessage::InstallAgent { agent: agent.clone() },
                    AgentAction::Remove => BridgeMessage::RemoveAgent { agent: agent.clone() },
                };
                let sent = self.call(HostCall::AgentAction { agent: agent.clone(), action }, message);
                sent.is_none().then(|| "The agent host is not running — try again in a moment.".to_string())
            }
        };
        if let Some(error) = error {
            log::info!("[Engine] agent-action {action:?} {agent}: {error}");
            self.publish_all(BridgeToPhone::AgentAck(AgentAckMsg { agent, action, success: false, error: Some(error) }));
        }
    }

    /// Asked of the agent every time: its commands change while a session
    /// runs (plugins installed, skills found in a subdirectory).
    fn on_commands_request(&mut self, session_id: String) {
        let agent = self.sessions.get(&session_id).map(|s| s.rec.agent.clone());
        let error = match agent {
            None => Some("The bridge has no such session.".to_string()),
            Some(agent) if !self.catalog.get(&agent).is_some_and(|a| a.supports.commands) => {
                Some("This agent has no slash commands to list.".to_string())
            }
            Some(_) if !self.is_running(&session_id) => {
                Some("The session is not running — its commands are listed once it is.".to_string())
            }
            Some(_) => {
                let call = HostCall::ListCommands { session_id: session_id.clone() };
                let sent = self.call(call, BridgeMessage::ListCommands { session_id: session_id.clone() });
                sent.is_none().then(|| "The agent host is not running — try again in a moment.".to_string())
            }
        };
        if let Some(error) = error {
            log::info!("[Engine] commands-request for {session_id}: {error}");
            self.publish_all(BridgeToPhone::Commands(CommandsMsg { session_id, commands: vec![], error: Some(error) }));
        }
    }

    /// An agent's personas (agents with `supports.personas`): those a
    /// session can switch to, or — with no session — those of the whole
    /// machine. Every reason it cannot be answered is a `personas` with an
    /// empty list and the reason, never silence: a client that hears nothing
    /// cannot tell it from a lost message.
    fn on_personas_request(&mut self, m: PersonasRequestMsg) {
        // Read first: the catalog borrow must end before the host is called.
        let unusable = match self.catalog.usable(&m.agent) {
            Err(reason) => Some(reason),
            Ok(agent) if !agent.supports.personas => Some(format!("{} has no personas.", agent.display_name)),
            Ok(_) => None,
        };
        let error = match unusable {
            Some(reason) => Some(reason),
            None => match self.personas_session_error(&m) {
                Some(reason) => Some(reason),
                None => {
                    let call = HostCall::ListPersonas { agent: m.agent.clone(), session_id: m.session_id.clone() };
                    let message = BridgeMessage::ListPersonas { agent: m.agent.clone(), session_id: m.session_id.clone() };
                    self.call(call, message)
                        .is_none()
                        .then(|| "The agent host is not running — try again in a moment.".to_string())
                }
            },
        };
        if let Some(error) = error {
            log::info!("[Engine] personas-request for {}: {error}", m.agent);
            self.publish_all(BridgeToPhone::Personas(PersonasMsg {
                agent: m.agent,
                session_id: m.session_id,
                personas: vec![],
                error: Some(error),
            }));
        }
    }

    /// Why the session a `personas-request` named cannot answer, if one was
    /// named: it must exist, be of that agent, and be running.
    fn personas_session_error(&self, m: &PersonasRequestMsg) -> Option<String> {
        let session_id = m.session_id.as_deref()?;
        let Some(session) = self.sessions.get(session_id) else {
            return Some("The bridge has no such session.".to_string());
        };
        if session.rec.agent != m.agent {
            return Some(format!("That session does not run on {}.", m.agent));
        }
        if !self.is_running(session_id) {
            return Some("The session is not running — its personas are listed once it is.".to_string());
        }
        None
    }
}

/// How long, and how many, delivered files the resend guard remembers: a
/// day covers a file left staged on a phone overnight; the cap bounds the
/// memory a busy bridge spends on it. Not persisted — after a restart a
/// resend is delivered again.
const DELIVERED_FILES_MS: u64 = 24 * 60 * 60 * 1000;
const DELIVERED_FILES_CAP: usize = 1000;

/// Files handed to a session, by session and sender's id, oldest first.
#[derive(Default)]
pub(super) struct DeliveredFiles(std::collections::VecDeque<(String, u64)>);

impl DeliveredFiles {
    fn key(session_id: &str, input_id: &str) -> String {
        format!("{session_id}\n{input_id}")
    }

    fn contains(&self, session_id: &str, input_id: &str, now: u64) -> bool {
        let key = Self::key(session_id, input_id);
        self.0.iter().any(|(k, at)| *k == key && now.saturating_sub(*at) < DELIVERED_FILES_MS)
    }

    fn add(&mut self, session_id: &str, input_id: &str, now: u64) {
        while self.0.front().is_some_and(|(_, at)| now.saturating_sub(*at) >= DELIVERED_FILES_MS) || self.0.len() >= DELIVERED_FILES_CAP {
            self.0.pop_front();
        }
        self.0.push_back((Self::key(session_id, input_id), now));
    }
}
