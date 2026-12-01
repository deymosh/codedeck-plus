//! The bridge engine: one state machine between the phones (over Nostr) and
//! the agent host (over a pipe).
//!
//! ```text
//!  phone ─relay─▶ Input::RelayEvent ─▶ ingest ─▶ commands (phone.rs) ─┐
//!                                                                     ├─▶ sessions, cards, sync
//!  host ──pipe──▶ Input::HostFrame ─▶ replies, requests, events (host.rs) ┘
//!                                                        │
//!             Effect::Publish ◀── transcript + heartbeat ┘──▶ Effect::Host
//! ```
//!
//! Guarantees kept from the TypeScript bridge this replaces:
//! - every transcript entry gets its seq from here, once, never renumbered;
//!   seqs continue across restarts from what the transcript store holds;
//! - every registry session is resumed when the bridge starts;
//! - the heartbeat always carries the full session list (plus tombstones for
//!   removed sessions), and a clean shutdown publishes it with every session
//!   `offline` — never an empty list;
//! - every card the phone sees is closed by exactly one `resolved` entry;
//! - secrets are never logged and never sent to a phone.

mod accounts;
mod fork;
mod revert;
mod host;
mod mcp;
mod pairing;
mod permission_rules;
mod phone;
mod queue;
pub use queue::MAX_QUEUED;
mod session_keys;
pub use session_keys::MAX_CLIENTS;
pub use web::{browser_may_send, MAX_WEB_SIGN_IN_CODES};
mod settings;
mod terminal;
pub use terminal::{TerminalAllowlist, TerminalAuditRecord, TerminalAuditWhat, TerminalConfig, PendingDevice};
mod web;

use std::collections::BTreeMap;

use protocol::capabilities::{BridgeHostKind, ALL_BRIDGE_CAPABILITIES, TERMINAL};
use protocol::common::{OutputEntry, RemoteSessionInfo, SessionState};
use protocol::crypto::Keypair;
use protocol::events::{BridgeToPhone, OutputMsg, SessionFailedMsg, SessionListMsg, TerminalInfo};

use crate::catalog::Catalog;
use crate::ingest::{since_for_connect, CommandsFilter, Ingest};
use crate::io::{store_keys, Addressee, Effect, Input, PairedPhone};
use crate::out::{Out, TimerKind};
use crate::pairing::{NackBudget, DEFAULT_PAIRING_WINDOW_MS};
use crate::ports::{Ports, Store, System, Transcripts, Workspace};
use crate::registry::{RegistryDoc, Tombstones};
use crate::session::{Phase, Runner, Session, StartKind};
use crate::settings::{load_or_default, ProviderProfile, StoredCredentials, StoredProfiles};
use crate::sync::{SyncConfig, SyncServer, SyncTimer};
use crate::time::iso;

use host::{ConversationDelete, HostCall};
use terminal::Terminals;

pub const DEFAULT_HEARTBEAT_INTERVAL_MS: u64 = 60_000;
/// How often a session's `committed` flag is checked against git (catches
/// commits made by hand in a terminal; the agent's own are caught at once).
pub const DEFAULT_GIT_POLL_INTERVAL_MS: u64 = 10_000;
/// Per-session transcript cap: several days of heavy use, far beyond what
/// the phone renders. Pruning keeps seqs, so sync stays coherent.
pub const DEFAULT_TRANSCRIPT_KEEP_LAST: usize = 5000;
pub const DEFAULT_RETENTION_INTERVAL_MS: u64 = 24 * 60 * 60 * 1000;
/// How long a card may wait on the user before it is cancelled.
pub const DEFAULT_CARD_TIMEOUT_MS: u64 = 60 * 60 * 1000;

pub struct Config {
    /// The bridge identity: decrypts commands, names the bridge in pairing.
    pub keys: Keypair,
    pub machine: String,
    pub host_kind: Option<BridgeHostKind>,
    /// Relays the bridge listens on — told to a phone when it pairs.
    pub relays: Vec<String>,
    /// Where phones can reach the bridge without a relay, advertised in the
    /// heartbeat (see `protocol::direct`).
    pub direct: Option<protocol::direct::DirectInfo>,
    /// Reported to the agent host at `initialize`.
    pub bridge_version: String,
    /// 0 disables the periodic heartbeat (tests).
    pub heartbeat_interval_ms: u64,
    /// 0 disables the git poll.
    pub git_poll_interval_ms: u64,
    /// 0 disables the periodic sweep (the start-up sweep still runs).
    pub retention_interval_ms: u64,
    /// 0 disables transcript retention entirely.
    pub transcript_keep_last: usize,
    pub card_timeout_ms: u64,
    pub pairing_window_ms: u64,
    pub sync: SyncConfig,
    /// Whether this machine runs terminals, who may have one, and how many.
    /// Off unless the owner turns it on; never switched from a phone.
    pub terminal: TerminalConfig,
}

impl Config {
    pub fn new(keys: Keypair, machine: impl Into<String>) -> Self {
        Self {
            keys,
            machine: machine.into(),
            host_kind: None,
            relays: Vec::new(),
            direct: None,
            bridge_version: String::new(),
            heartbeat_interval_ms: DEFAULT_HEARTBEAT_INTERVAL_MS,
            git_poll_interval_ms: DEFAULT_GIT_POLL_INTERVAL_MS,
            retention_interval_ms: DEFAULT_RETENTION_INTERVAL_MS,
            transcript_keep_last: DEFAULT_TRANSCRIPT_KEEP_LAST,
            card_timeout_ms: DEFAULT_CARD_TIMEOUT_MS,
            pairing_window_ms: DEFAULT_PAIRING_WINDOW_MS,
            sync: SyncConfig::default(),
            terminal: TerminalConfig::default(),
        }
    }
}

/// The agent host link: whether it is up, and the requests it owes a reply.
#[derive(Default)]
struct HostLink {
    up: bool,
    /// `initialized` arrived: the catalog is current and sessions may start.
    initialized: bool,
    next_id: u64,
    calls: BTreeMap<String, HostCall>,
    /// Conversations of deleted sessions the host has yet to delete: asked
    /// while it was down, or in flight when it went down. Sent once it is
    /// initialized again (deleting twice is harmless).
    deletes: Vec<ConversationDelete>,
}

struct PairingWindow {
    token: String,
    epoch: u64,
    timer: crate::io::TimerId,
}

pub struct Engine {
    config: Config,
    system: Box<dyn System>,
    store: Box<dyn Store>,
    transcripts: Box<dyn Transcripts>,
    workspace: Box<dyn Workspace>,
    out: Out,
    ingest: Ingest,
    paired: Vec<PairedPhone>,
    sessions: BTreeMap<String, Session>,
    tombstones: Tombstones,
    /// Highest seq per transcript — including sessions that failed to start
    /// (their transcripts stay until the retention sweep).
    seq_highs: BTreeMap<String, u64>,
    catalog: Catalog,
    host: HostLink,
    credentials: StoredCredentials,
    /// The provider's verdict on a stored credential, by (scope, id). Not
    /// persisted; absent = not checked since the value last changed.
    credential_valid: BTreeMap<(Option<String>, String), bool>,
    profiles: BTreeMap<String, ProviderProfile>,
    /// set-credentials waiting on checks: ticket → the ack to send.
    credential_acks: BTreeMap<u64, settings::CredentialAck>,
    /// set-provider-profile waiting on the token check: ticket → (phone, profile id).
    profile_acks: BTreeMap<u64, (Addressee, String)>,
    /// set-provider-profile waiting on the provider's model list: ticket →
    /// (phone, the profile to store once its models are in).
    model_fetches: BTreeMap<u64, (Addressee, ProviderProfile)>,
    /// set-provider-profile waiting on its agent taking the new list:
    /// ticket → the save, undone if the agent leaves the profile out.
    profile_saves: BTreeMap<u64, settings::ProfileSave>,
    /// Why an agent leaves a profile out of its models, by profile id, from
    /// its last answer to `set-providers`. Not persisted.
    profile_refusals: BTreeMap<String, String>,
    next_ticket: u64,
    sync: SyncServer,
    /// The shells this bridge runs for phones, and who may have one.
    terminals: Terminals,
    pairing: Option<PairingWindow>,
    pairing_epoch: u64,
    /// The sign-in codes the web page is showing.
    web_sign_ins: web::WebSignIns,
    /// The web page's browsers with a stream open: clients of the
    /// identities that let them in.
    browsers: web::Browsers,
    nacks: NackBudget,
    started: bool,
    stopped: bool,
    /// Publish the heartbeat once the current input is handled.
    list_dirty: bool,
    /// Clients that want a heartbeat of their own once the current input is
    /// handled (back from away, or asking), when no heartbeat for everyone
    /// goes out anyway.
    list_wanted: Vec<Addressee>,
    /// The client a reply goes to alone: whose command is being handled,
    /// or whose request a host answer completes. Cleared after each input.
    requester: Option<Addressee>,
    /// Sign-ins the agent host is watching, oldest first, with the client
    /// each one's end goes to.
    sign_ins: Vec<accounts::SignIn>,
    /// The last session list's `rev`.
    list_rev: u64,
    /// Store the registry once the current input is handled.
    registry_dirty: bool,
    /// Creations the phone was shown as pending before a restart, which the
    /// restart ended: answered with `session-failed` at the first heartbeat
    /// (relays resubscribed by then), and stored until they are.
    interrupted_creates: Vec<String>,
    /// Only `last_activity` changed since the registry was stored: written
    /// with the next heartbeat (or any structural change, or shutdown) rather
    /// than per output batch — each store rewrites and syncs the whole state
    /// file, credentials included, and a busy session appends many times a
    /// second. A crash loses at most one heartbeat's worth of that timestamp.
    activity_dirty: bool,
    /// Files handed to a session, by their sender's id: a resend is
    /// answered, not delivered again.
    delivered_files: phone::DeliveredFiles,
}

impl Engine {
    pub fn new(config: Config, ports: Ports) -> Self {
        let sync = SyncServer::new(config.sync);
        let terminals = Terminals::new(config.terminal.clone());
        Self {
            config,
            system: ports.system,
            store: ports.store,
            transcripts: ports.transcripts,
            workspace: ports.workspace,
            out: Out::default(),
            ingest: Ingest::new(0, Vec::new()),
            paired: Vec::new(),
            sessions: BTreeMap::new(),
            tombstones: Tombstones::default(),
            seq_highs: BTreeMap::new(),
            catalog: Catalog::default(),
            host: HostLink::default(),
            credentials: StoredCredentials::default(),
            credential_valid: BTreeMap::new(),
            profiles: BTreeMap::new(),
            credential_acks: BTreeMap::new(),
            profile_acks: BTreeMap::new(),
            model_fetches: BTreeMap::new(),
            profile_saves: BTreeMap::new(),
            profile_refusals: BTreeMap::new(),
            next_ticket: 0,
            sync,
            terminals,
            pairing: None,
            web_sign_ins: web::WebSignIns::default(),
            browsers: web::Browsers::new(),
            pairing_epoch: 0,
            nacks: NackBudget::default(),
            started: false,
            stopped: false,
            list_dirty: false,
            list_wanted: Vec::new(),
            requester: None,
            sign_ins: Vec::new(),
            list_rev: 0,
            registry_dirty: false,
            interrupted_creates: Vec::new(),
            activity_dirty: false,
            delivered_files: phone::DeliveredFiles::default(),
        }
    }

    /// Handle one input; the effects to carry out, in order.
    pub fn handle(&mut self, input: Input) -> Vec<Effect> {
        if self.stopped {
            log::debug!("[Engine] Stopped — ignoring {input:?}");
            return Vec::new();
        }
        if !self.started {
            self.start();
        }
        match input {
            Input::Start => {}
            Input::RelayEvent { event, via } => self.on_relay_event(&event, via),
            Input::HostUp => self.on_host_up(),
            Input::HostFrame(frame) => self.on_host_frame(*frame),
            Input::HostDown { reason } => self.on_host_down(&reason),
            Input::Timer(id) => self.on_timer(id),
            Input::GitHead { session_id, head } => self.on_git_head(&session_id, head),
            Input::FileSettled { session_id, input_id, outcome } => self.on_file_settled(session_id, input_id, outcome),
            Input::OpenPairing { duration_ms } => self.open_pairing(duration_ms),
            Input::ClosePairing => self.close_pairing(crate::io::PairingCloseReason::Closed, None),
            Input::WorkspaceChanged => self.list_dirty = true,
            Input::TerminalSpawned { term, shell } => self.on_terminal_spawned(term, shell),
            Input::TerminalSpawnFailed { term, note } => self.on_terminal_spawn_failed(term, note),
            Input::TerminalOutput { term, offset, data } => self.on_terminal_output(term, offset, data),
            Input::TerminalExited { term, code, reason } => self.on_terminal_exited(term, code, reason),
            Input::TerminalAllowlist(allowlist) => self.on_terminal_allowlist(allowlist),
            Input::Unpaired { identity } => self.unpair(&identity),
            Input::Shutdown => self.shutdown(),
            Input::WebSignInPending { code, expires_ms } => self.on_web_sign_in_pending(code, expires_ms),
            Input::WebSignInWithdrawn { code } => self.on_web_sign_in_withdrawn(&code),
            Input::WebBrowserOnline { id, by } => self.on_web_browser_online(id, &by),
            Input::WebBrowserOffline { id } => self.on_web_browser_offline(&id),
            Input::WebCommand { id, by, msg } => self.on_web_command(id, &by, *msg),
        }
        self.requester = None;
        self.flush();
        let mut effects = std::mem::take(&mut self.out.effects);
        self.address_publishes(&mut effects);
        // A publish every one of whose clients is away goes nowhere.
        effects.retain(|e| !matches!(e, Effect::Publish { to, .. } if to.is_empty()));
        effects
    }

    /// The command subscription to hold: paired phones as authors, starting
    /// at the ingest cursor. Asked for at every (re)connect and after
    /// [`Effect::Resubscribe`].
    pub fn commands_filter(&self) -> CommandsFilter {
        CommandsFilter {
            authors: self.phones(),
            since: since_for_connect(self.ingest.last_seen(), self.system.now_ms() / 1000),
        }
    }

    pub fn paired_phones(&self) -> &[PairedPhone] {
        &self.paired
    }

    pub fn keys(&self) -> &Keypair {
        &self.config.keys
    }

    /// Sessions with a live runner (diagnostics).
    pub fn running_sessions(&self) -> usize {
        self.sessions.values().filter(|s| s.run.is_some()).count()
    }

    /// Whether a pairing window is open.
    pub fn pairing_open(&self) -> bool {
        self.pairing.is_some()
    }

    // --- start and stop ---

    fn start(&mut self) {
        self.started = true;
        self.paired = load_or_default(self.store.get(store_keys::PAIRED_PHONES), "paired phones");
        self.presume_present();
        self.hydrate_devices();
        self.credentials = load_or_default(self.store.get(store_keys::CREDENTIALS), "credentials");
        let profiles: StoredProfiles = load_or_default(self.store.get(store_keys::PROVIDER_PROFILES), "provider profiles");
        self.profiles = profiles.profiles.into_iter().map(|p| (p.id.clone(), p)).collect();
        let last_seen = self.store.get(store_keys::LAST_SEEN).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        let processed: Vec<String> = load_or_default(self.store.get(store_keys::PROCESSED_IDS), "processed event ids");
        self.ingest = Ingest::new(last_seen, processed);
        self.list_rev = self.store.get(store_keys::LIST_REV).and_then(|v| v.trim().parse().ok()).unwrap_or(0);

        let doc = self.store.get(store_keys::REGISTRY).map(|raw| RegistryDoc::load(&raw)).unwrap_or_default();
        self.tombstones = Tombstones::new(doc.removed_sessions);
        self.interrupted_creates = doc.pending_creates;
        for rec in doc.sessions {
            // Resumed once the agent host is up.
            let run = Runner::new(Phase::Ready, StartKind::Resume, rec.title.is_some());
            self.sessions.insert(rec.session_id.clone(), Session { rec, listed: true, run: Some(run) });
        }
        match self.transcripts.load() {
            Ok(highs) => self.seq_highs = highs,
            Err(err) => log::error!("[Engine] Could not read the transcripts: {err}"),
        }
        log::info!(
            "[Engine] Started: {} paired phone(s), {} session(s) to resume",
            self.paired.len(),
            self.sessions.len()
        );

        self.run_retention();
        self.arm(self.config.heartbeat_interval_ms, TimerKind::Heartbeat);
        self.arm(self.config.git_poll_interval_ms, TimerKind::GitPoll);
        self.arm(self.config.retention_interval_ms, TimerKind::Retention);
        self.out.push(Effect::Resubscribe);
        self.list_dirty = true;
        // Without a heartbeat there is no later point to answer them at.
        if self.config.heartbeat_interval_ms == 0 {
            self.answer_interrupted_creates();
        }
    }

    /// End every session, publish the offline heartbeat, stop.
    fn shutdown(&mut self) {
        log::info!("[Engine] Shutting down");
        self.close_pairing(crate::io::PairingCloseReason::Closed, None);
        self.sync.close(&mut self.out);
        let ids: Vec<String> = self.sessions.keys().cloned().collect();
        for id in ids {
            self.close_runner(&id, "Session closed");
        }
        // The runtime takes the ptys down with it: every shell ends, and each
        // one's end is audited.
        let identities: Vec<String> = self.paired.iter().map(|p| p.pubkey_hex.clone()).collect();
        for identity in identities {
            self.close_identity_terminals(&identity, protocol::common::TerminalEndReason::Restart);
        }
        let timers: Vec<_> = self.out.timers.keys().copied().collect();
        for timer in timers {
            self.out.cancel_timer(timer);
        }
        self.persist_cursor();
        self.persist_registry();
        self.publish_list(true, None);
        self.stopped = true;
        self.out.push(Effect::Stopped);
    }

    // --- timers ---

    fn arm(&mut self, interval_ms: u64, kind: TimerKind) {
        if interval_ms > 0 {
            self.out.set_timer(interval_ms, kind);
        }
    }

    fn on_timer(&mut self, id: crate::io::TimerId) {
        let Some(kind) = self.out.take_timer(id) else { return };
        match kind {
            TimerKind::Heartbeat => {
                self.answer_interrupted_creates();
                self.prune_session_keys();
                self.forget_gone_devices();
                self.persist_cursor();
                self.registry_dirty |= self.tombstones.prune(self.now());
                self.registry_dirty |= self.activity_dirty;
                self.list_dirty = true;
                self.arm(self.config.heartbeat_interval_ms, TimerKind::Heartbeat);
            }
            TimerKind::GitPoll => {
                self.poll_git();
                self.arm(self.config.git_poll_interval_ms, TimerKind::GitPoll);
            }
            TimerKind::Retention => {
                self.run_retention();
                self.arm(self.config.retention_interval_ms, TimerKind::Retention);
            }
            TimerKind::Card { session_id, request_id } => self.card_timed_out(&session_id, &request_id),
            TimerKind::SyncAck(sync_id) => {
                self.sync.timer_fired(&mut self.out, self.transcripts.as_ref(), &sync_id, SyncTimer::Ack);
            }
            TimerKind::SyncIdle(sync_id) => {
                self.sync.timer_fired(&mut self.out, self.transcripts.as_ref(), &sync_id, SyncTimer::Idle);
            }
            TimerKind::PairingExpiry { epoch } => {
                if self.pairing.as_ref().is_some_and(|w| w.epoch == epoch) {
                    log::info!("[Engine] Pairing window expired");
                    self.close_pairing(crate::io::PairingCloseReason::Expired, None);
                }
            }
            TimerKind::TerminalGap { term } => self.on_terminal_gap(&term),
            TimerKind::TerminalIdle { term } => self.on_terminal_idle(&term),
        }
    }

    /// Delete transcripts of sessions that no longer exist, and cap the rest.
    fn run_retention(&mut self) {
        let keep_last = self.config.transcript_keep_last;
        if keep_last == 0 {
            return;
        }
        let ids: Vec<String> = self.seq_highs.keys().cloned().collect();
        for id in ids {
            if self.sessions.contains_key(&id) {
                if let Err(err) = self.transcripts.prune(&id, keep_last) {
                    log::warn!("[Engine] Retention: pruning {id} failed: {err}");
                }
            } else {
                log::info!("[Engine] Retention: removing orphaned transcript {id}");
                match self.transcripts.remove(&id) {
                    Ok(()) => {
                        self.seq_highs.remove(&id);
                    }
                    Err(err) => log::warn!("[Engine] Retention: removing {id} failed: {err}"),
                }
            }
        }
    }

    // --- git commit detection ---

    fn poll_git(&mut self) {
        let due: Vec<(String, String)> = self
            .sessions
            .values()
            .filter(|s| !s.rec.committed && s.run.as_ref().is_some_and(|r| r.base_head.is_some()))
            .map(|s| (s.rec.session_id.clone(), s.rec.cwd.clone()))
            .collect();
        for (session_id, cwd) in due {
            self.out.push(Effect::ReadGitHead { session_id, cwd });
        }
    }

    fn on_git_head(&mut self, session_id: &str, head: Option<String>) {
        let Some(head) = head else { return };
        let Some(session) = self.sessions.get_mut(session_id) else { return };
        let Some(run) = session.run.as_mut() else { return };
        if session.rec.committed {
            return;
        }
        match &run.base_head {
            None => run.base_head = Some(head),
            Some(base) if *base != head => {
                log::info!("[Engine] Git commit detected in session {session_id}");
                session.rec.committed = true;
                self.registry_dirty = true;
                self.list_dirty = true;
            }
            Some(_) => {}
        }
    }

    // --- output ---

    fn now(&self) -> u64 {
        self.system.now_ms()
    }

    fn now_iso(&self) -> String {
        iso(self.now())
    }

    fn phones(&self) -> Vec<String> {
        self.paired.iter().map(|p| p.pubkey_hex.clone()).collect()
    }

    /// `client` wants a heartbeat of its own (once, however many ask).
    fn want_list(&mut self, client: Addressee) {
        if !self.list_wanted.contains(&client) {
            self.list_wanted.push(client);
        }
    }

    fn publish_all(&mut self, message: BridgeToPhone) {
        let to = self.phones();
        self.out.publish(to, message);
    }

    /// Who a reply to `phone` goes to: the client being answered, if it is
    /// one of `phone`'s, else every present client of `phone`. A request
    /// answered later keeps this, so its answer goes to the same client.
    fn reply_to(&self, phone: &str) -> Addressee {
        match &self.requester {
            Some(requester) if requester.phone == phone => requester.clone(),
            _ => Addressee::identity(phone),
        }
    }

    /// Publish to `phone`: see [`Self::reply_to`].
    fn publish_to(&mut self, phone: &str, message: BridgeToPhone) {
        let to = self.reply_to(phone);
        self.out.publish_addressed(vec![to], message);
    }

    /// Give entries their seqs, store them and send them live. A store
    /// failure costs durability (a later sync cannot resend the entry), never
    /// the live send.
    fn append(&mut self, session_id: &str, entries: Vec<OutputEntry>) {
        if entries.is_empty() {
            return;
        }
        // Consecutive seqs, stored one by one and sent as one run.
        let first = self.seq_highs.get(session_id).copied().unwrap_or(0) + 1;
        for (i, entry) in entries.iter().enumerate() {
            let seq = first + i as u64;
            if let Err(err) = self.transcripts.append(session_id, seq, entry) {
                log::error!("[Engine] Transcript append failed for {session_id} (seq {seq}): {err}");
            }
        }
        self.seq_highs.insert(session_id.to_string(), first + entries.len() as u64 - 1);
        self.publish_all(BridgeToPhone::Output(OutputMsg { session_id: session_id.to_string(), seq: first, entries }));
        let now = self.now_iso();
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.rec.last_activity = now;
            self.activity_dirty |= session.listed;
        }
    }

    fn entry(&self, body: protocol::common::EntryBody) -> OutputEntry {
        OutputEntry::new(self.now_iso(), body)
    }

    // --- persistence and the heartbeat ---

    fn flush(&mut self) {
        if self.registry_dirty {
            self.persist_registry();
        }
        if self.stopped {
            return;
        }
        if self.list_dirty {
            self.publish_list(false, None);
            // The shared heartbeat reached the clients that asked too. Their
            // own would differ only by the older tombstones, which a client
            // coming back from away needs: sent only when there are some.
            if self.tombstones.all_recent(self.now()) {
                self.list_wanted.clear();
            }
        }
        if !self.list_wanted.is_empty() {
            let to = std::mem::take(&mut self.list_wanted);
            self.publish_list(false, Some(to));
        }
    }

    /// A restart ends a creation still in flight (no runner survives it), so
    /// each one the phone was shown as pending is answered as failed.
    fn answer_interrupted_creates(&mut self) {
        if self.interrupted_creates.is_empty() {
            return;
        }
        for session_id in std::mem::take(&mut self.interrupted_creates) {
            log::info!("[Engine] Session {session_id} was still starting when the bridge restarted");
            self.publish_all(BridgeToPhone::SessionFailed(SessionFailedMsg {
                pending_id: session_id,
                reason: "The bridge restarted before the session started. Create it again.".to_string(),
            }));
        }
        self.registry_dirty = true;
    }

    fn persist_registry(&mut self) {
        self.registry_dirty = false;
        self.activity_dirty = false;
        let pending = self.sessions.values().filter(|s| !s.listed).map(|s| s.rec.session_id.clone());
        let doc = RegistryDoc {
            sessions: self.sessions.values().filter(|s| s.listed).map(|s| s.rec.clone()).collect(),
            removed_sessions: self.tombstones.stored(),
            pending_creates: self.interrupted_creates.iter().cloned().chain(pending).collect(),
        };
        let json = serde_json::to_string(&doc).expect("the registry serializes");
        if let Err(err) = self.store.set(store_keys::REGISTRY, &json) {
            log::error!("[Engine] Could not store the session registry: {err}");
        }
    }

    fn persist_cursor(&mut self) {
        // Only ids a replay could still run are worth a byte of the state
        // file, which this rewrites on every command.
        self.ingest.forget_stale(self.now() / 1000);
        let processed = serde_json::to_string(&self.ingest.processed_ids()).expect("ids serialize");
        let last_seen = self.ingest.last_seen().to_string();
        for (key, value) in [(store_keys::LAST_SEEN, last_seen), (store_keys::PROCESSED_IDS, processed)] {
            if let Err(err) = self.store.set(key, &value) {
                log::warn!("[Engine] Could not store the ingest cursor: {err}");
            }
        }
    }

    fn remote_info(&self, session: &Session) -> RemoteSessionInfo {
        let seq_high = self.seq_highs.get(&session.rec.session_id).copied().unwrap_or(0);
        // A deleted profile still shows its id rather than vanishing.
        let label = session
            .rec
            .provider_id
            .as_ref()
            .map(|id| self.profiles.get(id).map_or_else(|| id.clone(), |p| p.label.clone()));
        let mut info = session.rec.remote_info(seq_high, session.state(self.stopped), label);
        // Waiting on the user is still the same turn; offline is none.
        if matches!(info.state, Some(SessionState::Running | SessionState::WaitingPermission | SessionState::WaitingQuestion)) {
            info.turn_started_at = session.run.as_ref().and_then(|r| r.turn_started.clone());
        }
        info
    }

    /// The session-list heartbeat: sessions, agents, credentials,
    /// capabilities, folders and tombstones. To every present client, or
    /// only to `to`.
    ///
    /// The shared heartbeat carries only the recent tombstones: a present
    /// client applied the older ones long ago, and repeating them every
    /// minute to every client is traffic for nothing. A heartbeat to `to` is
    /// one a client asked for, coming back or refreshing, so it carries every
    /// tombstone kept.
    ///
    /// A terminal belongs to the identity that opened it, and only that
    /// identity's clients may act on it, so its `terminals` list holds the
    /// receiving identity's own terminals and no other identity ever hears of
    /// them — not their ids, their shells, nor which device runs them. The
    /// list is built once without terminals and goes out unchanged to every
    /// identity that owns none (one publish, as before); each identity that
    /// owns at least one gets a copy of its own. The cost is therefore one
    /// extra heartbeat event per identity with a terminal open, and none for
    /// the others. Every copy of one heartbeat carries the same `rev`: it is
    /// the same session list.
    fn publish_list(&mut self, offline: bool, to: Option<Vec<Addressee>>) {
        self.list_dirty = false;
        if self.paired.is_empty() {
            return;
        }
        let mut sessions: Vec<RemoteSessionInfo> =
            self.sessions.values().filter(|s| s.listed).map(|s| self.remote_info(s)).collect();
        if offline {
            for s in &mut sessions {
                s.state = Some(protocol::common::SessionState::Offline);
            }
        }
        let agents = self.catalog.descriptors(|a| self.agent_credentials(a));
        let credentials = self.bridge_credentials();
        let removed = if to.is_some() { self.tombstones.ids() } else { self.tombstones.recent_ids(self.now()) };
        let rev = self.next_list_rev();
        // The terminal capability is the owner's decision, so unlike the rest
        // it is advertised only when this machine runs terminals: a phone that
        // sent a `terminal-open` to a bridge without it would wait on a
        // terminal that never opens.
        let mut capabilities: Vec<String> = ALL_BRIDGE_CAPABILITIES.iter().map(|c| c.to_string()).collect();
        if self.terminals_enabled() {
            capabilities.push(TERMINAL.to_string());
        }
        // Built once, without terminals: an identity that owns none gets this
        // one unchanged, and each identity that owns some gets a copy of its
        // own. Every copy keeps this `rev` — they are one list.
        let base = SessionListMsg {
            machine: self.config.machine.clone(),
            host: self.config.host_kind,
            sessions,
            agents,
            credentials,
            capabilities: Some(capabilities),
            folders: Some(self.workspace.folders()),
            roots: Some(self.workspace.roots()),
            removed_sessions: (!removed.is_empty()).then_some(removed),
            machine_offline: offline.then_some(true),
            direct: self.config.direct.clone(),
            terminals: None,
            rev: Some(rev),
        };
        match to {
            // One copy per identity asked, carrying that identity's own
            // terminals; several clients of one identity share it.
            Some(to) => {
                let mut by_phone: BTreeMap<String, Vec<Addressee>> = BTreeMap::new();
                for addressee in to {
                    by_phone.entry(addressee.phone.clone()).or_default().push(addressee);
                }
                for (identity, group) in by_phone {
                    let own = self.terminal_infos(&identity);
                    let mut list = base.clone();
                    list.terminals = (!own.is_empty()).then_some(own);
                    self.out.publish_addressed(group, BridgeToPhone::Sessions(list));
                }
            }
            None => {
                let mut shared = Vec::new();
                let mut owners: Vec<(String, Vec<TerminalInfo>)> = Vec::new();
                for phone in self.phones() {
                    let own = self.terminal_infos(&phone);
                    if own.is_empty() {
                        shared.push(phone);
                    } else {
                        owners.push((phone, own));
                    }
                }
                for (identity, own) in owners {
                    let mut list = base.clone();
                    list.terminals = Some(own);
                    self.out.publish(vec![identity], BridgeToPhone::Sessions(list));
                }
                // Identities owning no terminal share one publish: the cost
                // of a terminal is not paid by a phone that has none.
                self.out.publish(shared, BridgeToPhone::Sessions(base));
            }
        }
    }

    /// The next session list's `rev`: the clock in ms, or one past the last
    /// one when the clock has not moved past it (two lists in one ms, or a
    /// clock set back). Stored, so a restart keeps it increasing.
    fn next_list_rev(&mut self) -> u64 {
        self.list_rev = self.now().max(self.list_rev + 1);
        if let Err(err) = self.store.set(store_keys::LIST_REV, &self.list_rev.to_string()) {
            log::warn!("[Engine] Could not store the session list revision: {err}");
        }
        self.list_rev
    }
}
