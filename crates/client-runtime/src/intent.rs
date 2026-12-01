//! Intent — the closed set of user actions. `apply`
//! folds one into the `CoreStores` and returns an [`IntentResult`]: commands to
//! sign+publish, stores to persist, and the transport-affecting effects
//! (`resubscribe`, a new relay list, a Tor toggle).
//!
//! Covers the session-interaction commands, the pure store actions, the outbox
//! send/retry lifecycle, the optimistic delete + undo, the pairing flow (and
//! its inverse, forgetting a paired machine), and the session image upload
//! (Blossom-first, relay-chunk fallback).

use client_core::delete_controller::DeleteEffect;
use client_core::stores::fetches::Fetch;
use client_core::stores::machines::AgentDefaults;
use client_core::stores::outbox::OutboxState;
use client_core::stores::pairing::{
    parse_manual_pair, parse_pairing_url, pairing_reducer, PairingEvent, PAIR_ACK_TIMEOUT_MS,
};
use client_core::stores::terminals::{InputStep, InputTransport};
use client_core::stores::ui::{UiEffect, UndoToast};
use protocol::commands::{
    AccountActionMsg, AccountsRequestMsg, AgentActionMsg, BareMsg, CreateFolderMsg, CreateSessionMsg, ForkSessionMsg, InputMsg, RevertSessionMsg, McpActionMsg, McpRequestMsg, ModelsRequestMsg, PermissionResponseMsg, PermissionRulesRemoveMsg, PermissionRulesRequestMsg, PersonasRequestMsg,
    PhoneToBridge, PlanResponseMsg, QueuedAction, QueuedActionMsg, PluginActionMsg, PluginsRequestMsg, ProviderProfileWrite, QuestionAnswer,
    QuestionResponseMsg, SessionIdMsg, SessionMcpToggleMsg, SetCredentialsMsg, SetOptionMsg, SetProviderProfileMsg,
    StopTaskMsg, TerminalIdMsg, TerminalResizeMsg, WebBrowserSignOutMsg, WebSignInMsg,
};
use protocol::common::{AccountAction, AgentAction, CredentialValues, McpAction, McpServerSpec, PluginAction, SessionOption};
use protocol::events::McpAckMsg;
use serde::{Deserialize, Serialize};

use crate::dispatch::{apply_pairing_effects, PairDeadline, Send, StoreId};
use crate::runtime::TerminalFlush;
use crate::signer::PhoneKeys;
use crate::stores::CoreStores;

/// The `ui.responded_cards` key for question `index` of the ask `request_id`
/// — per question, so a multi-question card can advance question by question.
pub fn question_card_key(request_id: &str, index: u32) -> String {
    format!("{request_id}:q{index}")
}

/// Arm / clear the delete-controller's 4 s undo timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoTimer {
    Arm { ms: u64 },
    Clear,
}

/// A send whose publish outcome must settle an outbox item.
#[derive(Debug, Clone, PartialEq)]
pub struct OutboxSend {
    pub id: String,
    pub machine: String,
    pub msg: PhoneToBridge,
}

/// A session image the loop uploads then attaches to `session_id`'s input.
/// Bytes + mime, never a platform type — the UI decodes whatever
/// picker/camera/resize API it has into this shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SessionFileSend {
    pub machine: String,
    pub session_id: String,
    pub text: String,
    pub data: Vec<u8>,
    pub filename: String,
    pub mime_type: String,
    /// The caller's id for this file, answered by `CoreEvent::FileSettled`.
    /// Kept across retries of the same file: the bridge then acknowledges
    /// one that did arrive instead of delivering it twice.
    pub input_id: String,
}

/// Ambient inputs `apply` needs.
#[derive(Debug, Clone, Copy)]
pub struct IntentCtx {
    pub now: u64,
    /// App visibility — `SelectSession` only clears unread while visible.
    pub visible: bool,
    /// Where the machine terminal input is for is reached right now. Only the
    /// terminal intents read it: the pause before bytes go, and the relay
    /// rate cap, differ between the direct link and the relays.
    pub terminal_transport: InputTransport,
}

#[derive(Debug, Default, PartialEq)]
pub struct IntentResult {
    pub sends: Vec<Send>,
    pub persist: Vec<StoreId>,
    /// The relay subscription authors filter changed — resubscribe.
    pub resubscribe: bool,
    /// Tor toggled — the loop re-inits the transport proxy.
    pub tor_changed: Option<bool>,
    /// CDX-026c: surfaces so the loop can cancel a surface's notifications.
    pub ui_effects: Vec<UiEffect>,
    /// A `send` whose publish outcome settles an outbox item (`SendInput` /
    /// `RetryOutboxItem`).
    pub outbox_send: Option<OutboxSend>,
    /// Arm / clear the CDX-040 pair-ack deadline.
    pub pair_deadline: Option<PairDeadline>,
    /// The pair flow ended: `Some(true)` paired, `Some(false)` nack / timeout.
    pub pairing_settled: Option<bool>,
    /// Arm / clear the delete-controller undo timer.
    pub undo_timer: Option<UndoTimer>,
    /// The loop uploads a session image (Blossom-first, chunk fallback) then
    /// publishes the `upload-image` command.
    pub session_file_send: Option<SessionFileSend>,
    /// `pending_sessions` changed — not persisted, so this is the only signal
    /// a `PendingSessionsView` consumer gets that a re-fetch is worth doing.
    pub pending_sessions_changed: bool,
    /// `stores.ui` changed in a way worth a `UiView` re-fetch — mirrors
    /// `RouteResult::ui_changed`.
    pub ui_changed: bool,
    /// `(machine, session_id)` pairs whose transcript rows the loop must
    /// drop from the `TranscriptStore` — mirrors `RouteResult::transcript_removed`
    /// (there: remote tombstones; here: `RemoveMachine` forgetting every
    /// session the machine had).
    pub transcript_removed: Vec<(String, String)>,
    /// Typed terminal input is waiting: arm (or clear) the flush timer for
    /// this absolute ms deadline.
    pub terminal_flush: Option<TerminalFlush>,
}

impl IntentResult {
    fn send(&mut self, machine: &str, msg: PhoneToBridge) {
        self.sends.push(Send {
            machine: machine.to_string(),
            msg,
        });
    }
    fn persist(&mut self, id: StoreId) {
        if !self.persist.contains(&id) {
            self.persist.push(id);
        }
    }

    /// A terminal input step: the events it produced, and when to come back
    /// for the bytes it could not send. A step with no machine means nothing
    /// is attached, so the timer is left alone.
    fn terminal_step(&mut self, machine: &str, step: InputStep) {
        if step.machine.is_none() {
            return;
        }
        for msg in step.sends {
            self.send(machine, PhoneToBridge::TerminalInput(msg));
        }
        self.terminal_flush = Some(match step.flush_at_ms {
            Some(at_ms) => TerminalFlush::Arm { at_ms },
            None => TerminalFlush::Clear,
        });
    }
}

/// The user action. Serializable so a binding can pass it across the FFI.
/// Serde shape: externally tagged (`{"SendInput": {...}}` / `{"UndoDelete":
/// null}`), `camelCase` field names within each variant. The Android app never
/// sees this JSON (it crosses `client_ffi::UniffiIntent` instead), but a
/// binding needing a stable JSON shape can start from this rather than
/// hand-rolling its own encoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Intent {
    // --- the outbox path ---
    /// Send session input. `input_id` is the runtime's generated id — it keys
    /// the outbox item and the `input-ack` correlation.
    SendInput {
        machine: String,
        session_id: String,
        text: String,
        input_id: String,
        /// Hold it until the running turn ends (`input`'s `queue`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        queue: bool,
    },
    /// Re-send a `Failed` outbox item (same id + text, `attempts` bumped).
    RetryOutboxItem {
        machine: String,
        id: String,
    },
    /// Attach an image to `session_id`'s next input (CDX-029). The loop
    /// uploads it to Blossom, falling back to relay chunks, then publishes the
    /// `upload-image` command — no outbox item, no local echo (the transcript
    /// shows it once the bridge injects it, like any other output).
    SendSessionFile(SessionFileSend),

    // --- optimistic delete (4 s undo) ---
    DeleteSession {
        machine: String,
        session_id: String,
        /// Undo-toast label; falls back to the session title / slug.
        label: Option<String>,
    },
    UndoDelete,

    // --- pairing (CDX-013 / 040 / 041 / 028) ---
    /// Send a `pair-request` for a scanned/pasted `codedeck://pair` URL.
    BeginPairing {
        url: String,
        label: String,
    },
    /// Manual fallback: the bridge's npub and token, and the relays it is
    /// on (comma or space separated) — the phone has none of its own.
    BeginManualPairing {
        npub: String,
        token: String,
        relays: String,
        label: String,
    },
    /// CDX-013: stage a deep-link URL for explicit confirmation.
    StagePairing {
        url: String,
    },
    ConfirmStagedPairing {
        label: String,
    },
    DismissStagedPairing,
    ResetPairing,

    /// Forget a paired machine: drops it (and its sessions) from local state
    /// and the subscription authors filter. Purely local — there is no wire
    /// message for this (the bridge has no concept of being "unpaired"; it
    /// simply stops hearing from a phone that stopped listening to it).
    RemoveMachine {
        pubkey_hex: String,
    },
    /// Replace the direct endpoints the user added for a machine (tried
    /// after the ones its bridge advertises). Purely local. Ignored if any
    /// is neither `wss://…` nor `ws://….onion`.
    SetDirectEndpoints {
        machine: String,
        endpoints: Vec<String>,
    },
    /// Replace the relays a machine is reached over. Purely local; ignored
    /// for an empty list or a URL that is not a relay.
    SetMachineRelays {
        machine: String,
        relays: Vec<String>,
    },
    /// The agent a machine's new sessions start on (`None`: its first).
    SetDefaultAgent {
        machine: String,
        agent: Option<String>,
    },
    /// What a new session of `agent` on `machine` starts with (agent ids;
    /// empty = the agent's own default).
    SetAgentDefaults {
        machine: String,
        agent: String,
        mode: String,
        effort: String,
        model: String,
        persona: String,
    },

    // --- session commands ---
    /// Answer a permission request with one of its advertised options.
    RespondPermission {
        machine: String,
        session_id: String,
        request_id: String,
        option_id: String,
    },
    /// Answer question `index` of the ask `request_id`.
    AnswerQuestion {
        machine: String,
        session_id: String,
        request_id: String,
        #[specta(type = specta_typescript::Number)]
        index: u32,
        answer: QuestionAnswer,
    },
    /// Answer a plan approval with one of its advertised options; `feedback`
    /// is what the user wants changed, with the card's `revise` option.
    RespondPlan {
        machine: String,
        session_id: String,
        request_id: String,
        option_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feedback: Option<String>,
    },
    /// Change a session's mode / effort / model.
    SetOption {
        machine: String,
        session_id: String,
        option: SessionOption,
        value: String,
    },
    Interrupt {
        machine: String,
        session_id: String,
    },
    /// Send now, or remove, a message the bridge holds for the session.
    QueuedAction {
        machine: String,
        session_id: String,
        input_id: String,
        action: QueuedAction,
    },
    /// Stop one of the session's background tasks.
    StopTask {
        machine: String,
        session_id: String,
        task_id: String,
    },
    CloseSession {
        machine: String,
        session_id: String,
    },
    /// A new session from `session_id`'s conversation before the prompt at
    /// `seq`; answered as `CreateSession` is.
    ForkSession {
        machine: String,
        session_id: String,
        seq: u64,
    },
    /// Take `session_id` back to before the prompt at `seq`, in place; the
    /// session shows it busy until `revert-ack`.
    RevertSession {
        machine: String,
        session_id: String,
        seq: u64,
    },
    /// The user read why a revert failed.
    DismissRevertError {
        machine: String,
        session_id: String,
    },
    CreateSession {
        machine: String,
        agent: String,
        cwd: Option<String>,
        create_cwd: Option<bool>,
        mode: Option<String>,
        effort: Option<String>,
        model: Option<String>,
        /// The persona to run as; one the session's directory lacks leaves
        /// the agent's default (and the session says so).
        persona: Option<String>,
        provider_id: Option<String>,
    },
    RefreshSessions {
        machine: String,
    },
    /// Ask for an agent's model list — sent only when the one held is not
    /// fresh (see `client_core::stores::fetches`).
    RequestModels {
        machine: String,
        agent: String,
    },
    RequestUsage {
        machine: String,
        session_id: String,
    },
    /// Ask for the slash commands a session understands right now.
    RequestCommands {
        machine: String,
        session_id: String,
    },
    /// Ask for `agent`'s personas: those `session_id` can switch to, or
    /// without one those a new session can start as anywhere on the machine.
    RequestPersonas {
        machine: String,
        agent: String,
        session_id: Option<String>,
    },
    /// Ask for an agent's plugins on a machine; with `available`, also what
    /// its marketplaces offer.
    RequestPlugins {
        machine: String,
        agent: String,
        available: bool,
    },
    /// Change an agent's plugins; the target is busy until the bridge
    /// acknowledges it.
    PluginAction {
        machine: String,
        agent: String,
        action: PluginAction,
        target: String,
    },
    /// Install or remove an agent on a machine; it is busy until the bridge
    /// acknowledges it.
    AgentAction {
        machine: String,
        agent: String,
        action: AgentAction,
    },
    /// Ask for an agent's MCP servers on a machine.
    RequestMcp {
        machine: String,
        agent: String,
    },
    /// Change an agent's MCP servers: `Add` takes `servers` (checked here
    /// with the protocol's rules; one that fails refuses the change without
    /// sending it), the others `names`. What it names is busy until the
    /// bridge acknowledges it. Env and header values are secrets: never
    /// logged.
    McpAction {
        machine: String,
        agent: String,
        action: McpAction,
        servers: Vec<McpServerSpec>,
        names: Vec<String>,
    },
    /// Ask for the permission rules an agent saved on a machine.
    RequestPermissionRules {
        machine: String,
        agent: String,
    },
    /// Revoke saved permission rules by id; they are busy until the bridge
    /// answers with the new list.
    RemovePermissionRules {
        machine: String,
        agent: String,
        ids: Vec<String>,
    },
    /// Ask for an agent's accounts on a machine: the connected ones, or with
    /// `all` every one it can connect.
    RequestAccounts {
        machine: String,
        agent: String,
        all: bool,
    },
    /// Change one account. A key or a pasted address is a secret: sent,
    /// never kept or logged.
    AccountAction {
        machine: String,
        agent: String,
        account: String,
        action: AccountAction,
    },
    /// Stop showing the agent's last sign-in.
    DismissSignIn {
        machine: String,
        agent: String,
    },
    /// Ask for a running session's MCP servers.
    RequestSessionMcp {
        machine: String,
        session_id: String,
    },
    /// Switch one MCP server on or off in a running session.
    ToggleSessionMcp {
        machine: String,
        session_id: String,
        name: String,
        enabled: bool,
    },
    /// Store credentials on the bridge host (CDX-011) for `agent`, or for the
    /// bridge itself when `None`: a string sets an id, `null` clears it, an
    /// id not listed is kept. Secrets: never logged.
    SetCredentials {
        machine: String,
        agent: Option<String>,
        values: CredentialValues,
    },
    /// Upsert (`profile: Some`) or delete (`profile: None`) one custom
    /// provider profile stored bridge-side (CDX-062).
    SetProviderProfile {
        machine: String,
        profile_id: String,
        profile: Option<ProviderProfileWrite>,
    },
    /// Ask for the provider profiles — sent only when this connection has
    /// not had them yet (the bridge pushes every change).
    RequestProviderProfiles {
        machine: String,
    },
    /// Sign in the browser showing `code` on this machine's web page: the
    /// signature on the command is what lets it in, so the code alone is
    /// worthless to anyone else. Answered with
    /// `BridgeToPhone::WebSignInResult`, taken only when it answers the code
    /// the ui store recorded for this attempt.
    WebSignIn {
        machine: String,
        code: String,
    },
    /// The sign-in screen closed: forget this machine's code, so a late
    /// answer cannot move an entry nothing is showing any more.
    ClearWebSignIn {
        machine: String,
    },
    /// Ask this machine's web page which browsers are signed in to it
    /// (`web-browsers-request`). Sent when the screen that lists them opens,
    /// never on a timer: the page changes only when a browser signs in or out.
    /// The answer, `BridgeToPhone::WebBrowsers`, replaces the ui store's list
    /// for the machine.
    RequestWebBrowsers {
        machine: String,
    },
    /// End one signed-in browser by the page id the list showed
    /// (`web-browser-sign-out`). The row goes from the store at once — a
    /// browser the user ended should not linger on screen — and the bridge's
    /// answer replaces the list again, with the truth.
    SignOutWebBrowser {
        machine: String,
        id: String,
    },
    /// Create a new project folder under a workspace root (and `git init` it,
    /// bridge-side). Answered with `CoreEvent::FolderAck`, matched by
    /// `request_id` — the caller mints it (a UUID is fine; the bridge only
    /// ever echoes it back).
    CreateFolder {
        machine: String,
        path: String,
        root: Option<String>,
        request_id: String,
    },

    // --- pure store actions ---
    SelectSession {
        machine: String,
        session_id: Option<String>,
    },
    SetTorEnabled(bool),
    SetStayConnected(bool),
    SetBlossomServer(String),
    SetNotificationsEnabled(bool),
    SetUiScale(f64),
    SetShowUsageBadge(bool),
    SetShowCommitBadge(bool),

    // --- config backup (the loop's, see `runtime::backup`) ---
    /// Turn the backup on with this relay (or move it there): what is on it
    /// is merged with what this device has, and the result saved.
    SetBackupRelay(String),
    /// Save the backup now.
    BackupNow,
    /// Turn the backup off; `delete` also asks the relay to delete it.
    DisableBackup { delete: bool },

    AddQuickPrompt {
        id: String,
        label: String,
        text: String,
    },
    UpdateQuickPrompt {
        id: String,
        label: String,
        text: String,
    },
    RemoveQuickPrompt {
        id: String,
    },
    /// User dismisses a failed pending-session card.
    DismissPendingSession {
        pending_id: String,
    },
    /// Records which plan-approval option the user tapped (its option id) so
    /// the card can label itself before the bridge resolves it — sent
    /// ALONGSIDE the actual answer (`RespondPlan`), not instead of it.
    SetPlanApprovalChoice {
        card_id: String,
        key: String,
    },

    // --- terminals (see `docs/TERMINAL.md`) ---
    /// Open a real shell on `machine` (one advertising the `terminal`
    /// capability). `session` starts it in that session's directory; the
    /// phone never names a path. The bridge answers `terminal-opened` (or
    /// refuses with `terminal-exited`).
    OpenTerminal {
        machine: String,
        session: Option<String>,
        cols: u16,
        rows: u16,
    },
    /// Put a terminal the heartbeat lists on screen, read-only, replaying its
    /// output from the start of what the bridge still holds.
    AttachTerminal {
        machine: String,
        term: String,
    },
    /// Leave the terminal on screen: presence stops watching it, so the
    /// bridge sends no more output. The shell itself keeps running.
    DetachTerminal {
        machine: String,
    },
    /// Type into the terminal on screen. `alternate_screen` is what the
    /// emulator says it is showing: on the normal screen printable bytes wait
    /// for a key a program acts on, on the alternate screen they go after the
    /// short window. Paced and sequenced by the store, not sent per keystroke.
    TerminalInput {
        machine: String,
        term: String,
        bytes: Vec<u8>,
        alternate_screen: bool,
    },
    /// Paste: the whole thing goes as one event.
    TerminalPaste {
        machine: String,
        term: String,
        bytes: Vec<u8>,
    },
    /// The emulator's window changed. Only the writer's size counts.
    ResizeTerminal {
        machine: String,
        term: String,
        cols: u16,
        rows: u16,
    },
    /// Become the terminal's writer. Audited on the bridge; every present
    /// client is told.
    TakeOverTerminal {
        machine: String,
        term: String,
    },
    /// Hang up: the shell is asked to end, and killed if it does not.
    CloseTerminal {
        machine: String,
        term: String,
    },
}

pub fn apply(
    stores: &mut CoreStores,
    intent: Intent,
    keys: &PhoneKeys,
    ctx: IntentCtx,
) -> IntentResult {
    let mut r = IntentResult::default();
    match intent {
        Intent::SendInput {
            machine,
            session_id,
            text,
            input_id,
            queue,
        } => {
            let mut item =
                OutboxState::new_input(&input_id, &machine, &session_id, &text, ctx.now);
            item.queued = queue;
            stores.outbox.begin_publish(item);
            r.persist(StoreId::Outbox);
            // Replying to a session means the user saw it — clear its dot; and
            // an untitled session takes its first user message as a stopgap
            // title until the bridge authors a topical one.
            stores.ui.clear_session_unread(&machine, &session_id);
            r.ui_changed = true;
            stores
                .machines
                .note_first_user_message(&machine, &session_id, &text);
            r.persist(StoreId::Machines);
            r.outbox_send = Some(OutboxSend {
                id: input_id.clone(),
                machine,
                msg: PhoneToBridge::Input(InputMsg {
                    session_id,
                    text,
                    input_id: Some(input_id),
                    queue,
                }),
            });
        }
        Intent::RetryOutboxItem { machine, id } => {
            // `mark_retry` re-queues the item itself (Pending, attempts+1) and
            // returns it — only for a `Failed` item, else `None`.
            if let Some(item) = stores.outbox.mark_retry(&id, ctx.now) {
                r.persist(StoreId::Outbox);
                r.outbox_send = Some(OutboxSend {
                    id,
                    machine,
                    msg: PhoneToBridge::Input(InputMsg {
                        session_id: item.session_id,
                        text: item.text,
                        input_id: Some(item.id),
                        queue: item.queued,
                    }),
                });
            }
        }

        Intent::SendSessionFile(send) => {
            r.session_file_send = Some(send);
        }

        Intent::DeleteSession {
            machine,
            session_id,
            label,
        } => {
            let snapshot = stores.machines.session(&machine, &session_id).cloned();
            let effects = stores.delete_controller.request_delete(
                &machine,
                &session_id,
                snapshot,
                label.as_deref(),
                ctx.now,
            );
            apply_delete_effects(stores, effects, ctx.now, &mut r);
        }
        Intent::UndoDelete => {
            let effects = stores.delete_controller.undo();
            apply_delete_effects(stores, effects, ctx.now, &mut r);
        }

        Intent::BeginPairing { url, label } => match parse_pairing_url(&url) {
            Ok(parts) => begin_pairing(stores, keys, ctx.now, PairingEvent::BeginPair { parts, label }, &mut r),
            Err(_) => stores.pairing.error = Some("invalid pairing URL".to_string()),
        },
        Intent::BeginManualPairing { npub, token, relays, label } => match parse_manual_pair(&npub, &token, &relays) {
            Ok(parts) => begin_pairing(stores, keys, ctx.now, PairingEvent::BeginPair { parts, label }, &mut r),
            Err(reason) => stores.pairing.error = Some(reason),
        },
        Intent::StagePairing { url } => match parse_pairing_url(&url) {
            Ok(parts) => begin_pairing(stores, keys, ctx.now, PairingEvent::StagePair(parts), &mut r),
            Err(_) => stores.pairing.error = Some("invalid pairing URL".to_string()),
        },
        Intent::ConfirmStagedPairing { label } => {
            begin_pairing(stores, keys, ctx.now, PairingEvent::ConfirmStaged { label }, &mut r)
        }
        Intent::DismissStagedPairing => {
            begin_pairing(stores, keys, ctx.now, PairingEvent::DismissStaged, &mut r)
        }
        Intent::ResetPairing => begin_pairing(stores, keys, ctx.now, PairingEvent::Reset, &mut r),
        Intent::RemoveMachine { pubkey_hex } => {
            let session_ids: Vec<String> = stores
                .machines
                .machine(&pubkey_hex)
                .map(|m| m.sessions.keys().cloned().collect())
                .unwrap_or_default();
            if stores.machines.remove_machine(&pubkey_hex) {
                r.persist(StoreId::Machines);
                r.resubscribe = true;
                for session_id in session_ids {
                    // Everything kept about each session goes, the in-memory
                    // transcript coverage included (a stale local_high would
                    // make `TranscriptRowsView::load` believe rows still exist
                    // until the next sync cycle re-derives it), and what was
                    // notified for it.
                    stores.forget_session(&pubkey_hex, &session_id);
                    r.ui_effects.push(UiEffect::SessionDeleted { machine: pubkey_hex.clone(), session_id: session_id.clone() });
                    r.transcript_removed.push((pubkey_hex.clone(), session_id));
                }
                // Unsent messages for sessions it no longer listed, too.
                stores.outbox.forget_machine(&pubkey_hex);
                // Its terminals went with it: a bridge that is gone lists
                // none, and a terminal still on screen would be one nothing
                // can answer for.
                stores.terminals.forget_machine(&pubkey_hex);
                r.persist(StoreId::Outbox);
                r.ui_changed = true;
                if stores.ui.selected_machine.as_deref() == Some(pubkey_hex.as_str()) {
                    stores.ui.select_machine(None);
                }
            }
        }
        Intent::SetDirectEndpoints { machine, endpoints } => {
            if stores.machines.set_direct_endpoints(&machine, endpoints) {
                r.persist(StoreId::Machines);
            }
        }
        Intent::SetMachineRelays { machine, relays } => {
            if stores.machines.set_relays(&machine, relays) {
                r.persist(StoreId::Machines);
            }
        }
        Intent::SetDefaultAgent { machine, agent } => {
            if stores.machines.set_default_agent(&machine, agent) {
                r.persist(StoreId::Machines);
            }
        }
        Intent::SetAgentDefaults { machine, agent, mode, effort, model, persona } => {
            if stores.machines.set_agent_defaults(&machine, &agent, AgentDefaults { mode, effort, model, persona }) {
                r.persist(StoreId::Machines);
            }
        }
        Intent::RespondPermission {
            machine,
            session_id,
            request_id,
            option_id,
        } => {
            // Optimistic: mark the card responded now (the durable proof is the
            // `resolved` entry that eventually lands).
            stores
                .ui
                .mark_card_responded(&machine, &session_id, &request_id);
            r.ui_changed = true;
            r.send(
                &machine,
                PhoneToBridge::PermissionResponse(PermissionResponseMsg {
                    session_id,
                    request_id,
                    option_id,
                }),
            );
        }
        Intent::AnswerQuestion {
            machine,
            session_id,
            request_id,
            index,
            answer,
        } => {
            // One responded key per question, so a multi-question card moves
            // to its next question before the bridge resolves the whole ask.
            stores
                .ui
                .mark_card_responded(&machine, &session_id, &question_card_key(&request_id, index));
            r.ui_changed = true;
            r.send(
                &machine,
                PhoneToBridge::QuestionResponse(QuestionResponseMsg {
                    session_id,
                    request_id,
                    index,
                    answer,
                }),
            );
        }
        Intent::RespondPlan {
            machine,
            session_id,
            request_id,
            option_id,
            feedback,
        } => {
            stores
                .ui
                .mark_card_responded(&machine, &session_id, &request_id);
            r.ui_changed = true;
            r.send(
                &machine,
                PhoneToBridge::PlanResponse(PlanResponseMsg {
                    session_id,
                    request_id,
                    option_id,
                    feedback: feedback.filter(|text| !text.trim().is_empty()),
                }),
            );
        }
        Intent::SetOption {
            machine,
            session_id,
            option,
            value,
        } => r.send(
            &machine,
            PhoneToBridge::SetOption(SetOptionMsg {
                session_id,
                option,
                value,
            }),
        ),
        Intent::Interrupt {
            machine,
            session_id,
        } => r.send(
            &machine,
            PhoneToBridge::Interrupt(SessionIdMsg {
                session_id,
            }),
        ),
        Intent::QueuedAction {
            machine,
            session_id,
            input_id,
            action,
        } => r.send(
            &machine,
            PhoneToBridge::QueuedAction(QueuedActionMsg {
                session_id,
                input_id,
                action,
            }),
        ),
        Intent::StopTask {
            machine,
            session_id,
            task_id,
        } => r.send(
            &machine,
            PhoneToBridge::StopTask(StopTaskMsg {
                session_id,
                task_id,
            }),
        ),
        Intent::CloseSession {
            machine,
            session_id,
        } => r.send(
            &machine,
            PhoneToBridge::CloseSession(SessionIdMsg {
                session_id,
            }),
        ),
        Intent::ForkSession { machine, session_id, seq } => {
            r.send(&machine, PhoneToBridge::ForkSession(ForkSessionMsg { session_id, seq }))
        }
        Intent::RevertSession { machine, session_id, seq } => {
            stores.machines.revert_sent(&machine, &session_id, seq, ctx.now);
            r.persist(StoreId::Machines);
            r.send(&machine, PhoneToBridge::RevertSession(RevertSessionMsg { session_id, seq }))
        }
        Intent::DismissRevertError { machine, session_id } => {
            stores.machines.dismiss_revert_error(&machine, &session_id);
            r.persist(StoreId::Machines);
        }
        Intent::CreateSession {
            machine,
            agent,
            cwd,
            create_cwd,
            mode,
            effort,
            model,
            persona,
            provider_id,
        } => r.send(
            &machine,
            PhoneToBridge::CreateSession(CreateSessionMsg {
                agent,
                mode,
                effort,
                model,
                persona,
                cwd,
                create_cwd,
                provider_id,
            }),
        ),
        Intent::RefreshSessions { machine } => {
            r.send(&machine, PhoneToBridge::RefreshSessions(BareMsg {}))
        }
        Intent::RequestModels { machine, agent } => {
            if stores.machines.fetches.should_request(&machine, Fetch::Models(agent.clone()), ctx.now) {
                r.send(
                    &machine,
                    PhoneToBridge::ModelsRequest(ModelsRequestMsg {
                        agent,
                    }),
                )
            }
        }
        Intent::RequestUsage {
            machine,
            session_id,
        } => r.send(
            &machine,
            PhoneToBridge::UsageRequest(SessionIdMsg {
                session_id,
            }),
        ),
        Intent::RequestCommands {
            machine,
            session_id,
        } => r.send(
            &machine,
            PhoneToBridge::CommandsRequest(SessionIdMsg {
                session_id,
            }),
        ),
        Intent::RequestPersonas { machine, agent, session_id } => {
            r.send(&machine, PhoneToBridge::PersonasRequest(PersonasRequestMsg { agent, session_id }))
        }
        Intent::RequestPlugins { machine, agent, available } => r.send(
            &machine,
            PhoneToBridge::PluginsRequest(PluginsRequestMsg { agent, available }),
        ),
        Intent::PluginAction { machine, agent, action, target } => {
            let target = target.trim().to_string();
            if !target.is_empty() {
                stores.machines.plugin_action_sent(&machine, &agent, action, &target, ctx.now);
                r.persist(StoreId::Machines);
                r.send(&machine, PhoneToBridge::PluginAction(PluginActionMsg { agent, action, target }));
            }
        }
        Intent::AgentAction { machine, agent, action } => {
            stores.machines.agent_action_sent(&machine, &agent, action, ctx.now);
            r.persist(StoreId::Machines);
            r.send(&machine, PhoneToBridge::AgentAction(AgentActionMsg { agent, action }));
        }
        Intent::RequestMcp { machine, agent } => {
            r.send(&machine, PhoneToBridge::McpRequest(McpRequestMsg { agent }))
        }
        Intent::McpAction { machine, agent, action, servers, names } => {
            let names = match action {
                McpAction::Add => servers.iter().map(|s| s.name.clone()).collect(),
                _ => names,
            };
            let refused = servers.iter().find_map(|s| s.problem());
            if let Some(error) = refused {
                let ack = McpAckMsg { agent, action, names, success: false, error: Some(error) };
                stores.machines.apply_mcp_ack(&machine, &ack);
            } else if !names.is_empty() {
                stores.machines.mcp_action_sent(&machine, &agent, action, &names, ctx.now);
                r.send(&machine, PhoneToBridge::McpAction(McpActionMsg { agent, action, servers, names }));
            }
            r.persist(StoreId::Machines);
        }
        Intent::RequestPermissionRules { machine, agent } => {
            r.send(&machine, PhoneToBridge::PermissionRulesRequest(PermissionRulesRequestMsg { agent }))
        }
        Intent::RemovePermissionRules { machine, agent, ids } => {
            if !ids.is_empty() {
                stores.machines.permission_rules_remove_sent(&machine, &agent, &ids, ctx.now);
                r.persist(StoreId::Machines);
                r.send(&machine, PhoneToBridge::PermissionRulesRemove(PermissionRulesRemoveMsg { agent, ids }));
            }
        }
        Intent::RequestAccounts { machine, agent, all } => {
            r.send(&machine, PhoneToBridge::AccountsRequest(AccountsRequestMsg { agent, all }))
        }
        Intent::AccountAction { machine, agent, account, action } => {
            let sign_in = matches!(action, AccountAction::SignIn { .. });
            stores.machines.account_action_sent(&machine, &agent, &account, sign_in, ctx.now);
            r.persist(StoreId::Machines);
            r.send(&machine, PhoneToBridge::AccountAction(AccountActionMsg { agent, account, action }));
        }
        Intent::DismissSignIn { machine, agent } => {
            stores.machines.dismiss_sign_in(&machine, &agent);
            r.persist(StoreId::Machines);
        }
        Intent::RequestSessionMcp { machine, session_id } => r.send(
            &machine,
            PhoneToBridge::SessionMcpRequest(SessionIdMsg { session_id }),
        ),
        Intent::ToggleSessionMcp { machine, session_id, name, enabled } => {
            stores.machines.session_mcp_toggle_sent(&machine, &session_id, &name, ctx.now);
            r.persist(StoreId::Machines);
            r.send(
                &machine,
                PhoneToBridge::SessionMcpToggle(SessionMcpToggleMsg { session_id, name, enabled }),
            );
        }
        Intent::SetCredentials {
            machine,
            agent,
            values,
        } => {
            stores
                .ui
                .note_credentials_sent(&machine, agent.as_deref(), ctx.now);
            r.ui_changed = true;
            r.send(
                &machine,
                PhoneToBridge::SetCredentials(SetCredentialsMsg {
                    agent,
                    values,
                }),
            );
        }
        Intent::SetProviderProfile {
            machine,
            profile_id,
            profile,
        } => r.send(
            &machine,
            PhoneToBridge::SetProviderProfile(SetProviderProfileMsg {
                profile_id,
                profile,
            }),
        ),
        Intent::RequestProviderProfiles { machine } => {
            if stores.machines.fetches.should_request(&machine, Fetch::ProviderProfiles, ctx.now) {
                r.send(&machine, PhoneToBridge::ProviderProfilesRequest(BareMsg {}))
            }
        }
        Intent::WebSignIn { machine, code } => {
            stores.ui.note_web_sign_in_sent(&machine, &code);
            r.ui_changed = true;
            r.send(&machine, PhoneToBridge::WebSignIn(WebSignInMsg { code }));
        }
        Intent::ClearWebSignIn { machine } => {
            if stores.ui.clear_web_sign_in(&machine) {
                r.ui_changed = true;
            }
        }
        Intent::RequestWebBrowsers { machine } => {
            r.send(&machine, PhoneToBridge::WebBrowsersRequest(BareMsg {}));
        }
        Intent::SignOutWebBrowser { machine, id } => {
            // Optimistic: the row goes now, and the bridge's answer — the
            // fresh list — replaces it with what actually happened.
            if stores.ui.remove_web_browser(&machine, &id) {
                r.ui_changed = true;
            }
            r.send(&machine, PhoneToBridge::WebBrowserSignOut(WebBrowserSignOutMsg { id }));
        }
        Intent::CreateFolder {
            machine,
            path,
            root,
            request_id,
        } => r.send(
            &machine,
            PhoneToBridge::CreateFolder(CreateFolderMsg {
                path,
                root,
                request_id,
            }),
        ),

        // --- pure store ---
        Intent::SelectSession {
            machine,
            session_id,
        } => {
            r.ui_effects =
                stores
                    .ui
                    .select_session(&machine, session_id.as_deref(), ctx.visible);
            r.ui_changed = true;
            if let Some(cmd) = session_id.as_deref().and_then(|s| stores.style_request(&machine, s, ctx.now)) {
                r.send(&machine, cmd);
            }
        }
        Intent::SetTorEnabled(on) => {
            stores.settings.set_tor_proxy_enabled(on);
            r.tor_changed = Some(on);
            r.persist(StoreId::Settings);
        }
        Intent::SetStayConnected(on) => {
            stores.settings.set_stay_connected(on);
            r.persist(StoreId::Settings);
        }
        Intent::SetBlossomServer(url) => {
            if stores.settings.set_blossom_server(&url) {
                r.persist(StoreId::Settings);
            }
        }
        Intent::SetNotificationsEnabled(on) => {
            stores.settings.set_notifications_enabled(on);
            r.persist(StoreId::Settings);
        }
        Intent::SetUiScale(scale) => {
            stores.settings.set_ui_scale(scale);
            r.persist(StoreId::Settings);
        }
        Intent::SetShowUsageBadge(on) => {
            stores.settings.set_show_usage_badge(on);
            r.persist(StoreId::Settings);
        }
        Intent::SetShowCommitBadge(on) => {
            stores.settings.set_show_commit_badge(on);
            r.persist(StoreId::Settings);
        }
        // Taken by the loop before the stores see an intent.
        Intent::SetBackupRelay(_)
        | Intent::BackupNow
        | Intent::DisableBackup { .. } => {}
        Intent::AddQuickPrompt { id, label, text } => {
            if stores.quick_prompts.add_prompt(&id, &label, &text) {
                r.persist(StoreId::QuickPrompts);
            }
        }
        Intent::UpdateQuickPrompt { id, label, text } => {
            if stores.quick_prompts.update_prompt(&id, &label, &text) {
                r.persist(StoreId::QuickPrompts);
            }
        }
        Intent::RemoveQuickPrompt { id } => {
            if stores.quick_prompts.remove_prompt(&id) {
                r.persist(StoreId::QuickPrompts);
            }
        }
        Intent::DismissPendingSession { pending_id } => {
            if stores.pending_sessions.contains(&pending_id) {
                stores.pending_sessions.dismiss(&pending_id);
                r.pending_sessions_changed = true;
            }
        }
        Intent::SetPlanApprovalChoice { card_id, key } => {
            stores.ui.set_plan_approval_choice(&card_id, &key);
            r.ui_changed = true;
        }

        // --- terminals ---
        Intent::OpenTerminal { machine, session, cols, rows } => {
            // A bridge that does not advertise terminals never opens one, and
            // the phone shows Terminal only against one that does: sending
            // the command would wait on an answer that never comes.
            let advertises = stores
                .machines
                .machine(&machine)
                .is_some_and(|m| m.capabilities.iter().any(|c| c == protocol::capabilities::TERMINAL));
            if !advertises {
                return r;
            }
            let cmd = stores.terminals.begin_open(&machine, session, cols, rows);
            r.send(&machine, PhoneToBridge::TerminalOpen(cmd));
            r.ui_changed = true;
        }
        Intent::AttachTerminal { machine, term } => {
            let cmd = stores.terminals.begin_attach(&machine, &term);
            r.send(&machine, PhoneToBridge::TerminalReplay(cmd));
            r.ui_changed = true;
        }
        Intent::DetachTerminal { machine } => {
            // Whatever was typed but unsent goes first: the terminal outlives
            // this phone's screen.
            for msg in stores.terminals.detach(ctx.now) {
                r.send(&machine, PhoneToBridge::TerminalInput(msg));
            }
            r.terminal_flush = Some(TerminalFlush::Clear);
            r.ui_changed = true;
        }
        Intent::TerminalInput { machine, term, bytes, alternate_screen } => {
            let waiting = stores.terminals.waiting_input();
            let step = stores
                .terminals
                .input(&machine, &term, &bytes, alternate_screen, ctx.terminal_transport, ctx.now);
            r.terminal_step(&machine, step);
            // The app draws the bytes held back as the predicted echo; without
            // a redraw a key shows only once the shell echoes it, a pause and
            // a round trip later.
            r.ui_changed |= stores.terminals.waiting_input() != waiting;
        }
        Intent::TerminalPaste { machine, term, bytes } => {
            let waiting = stores.terminals.waiting_input();
            let step = stores
                .terminals
                .paste(&machine, &term, &bytes, ctx.terminal_transport, ctx.now);
            r.terminal_step(&machine, step);
            r.ui_changed |= stores.terminals.waiting_input() != waiting;
        }
        Intent::ResizeTerminal { machine, term, cols, rows } => {
            r.send(&machine, PhoneToBridge::TerminalResize(TerminalResizeMsg { term, cols, rows }));
        }
        Intent::TakeOverTerminal { machine, term } => {
            r.send(&machine, PhoneToBridge::TerminalTakeover(TerminalIdMsg { term }));
        }
        Intent::CloseTerminal { machine, term } => {
            r.send(&machine, PhoneToBridge::TerminalClose(TerminalIdMsg { term }));
        }
    }
    r
}

/// Run a pairing event through the reducer + [`apply_pairing_effects`], folding
/// the transport-affecting effects into the [`IntentResult`].
fn begin_pairing(
    stores: &mut CoreStores,
    keys: &PhoneKeys,
    now: u64,
    event: PairingEvent,
    r: &mut IntentResult,
) {
    let result = pairing_reducer(&stores.pairing, event, PAIR_ACK_TIMEOUT_MS);
    let out = apply_pairing_effects(stores, keys, now, result);
    r.sends.extend(out.sends);
    for id in out.persist {
        r.persist(id);
    }
    r.resubscribe |= out.resubscribe;
    if out.pair_deadline.is_some() {
        r.pair_deadline = out.pair_deadline;
    }
    if out.pairing_settled.is_some() {
        r.pairing_settled = out.pairing_settled;
    }
}

/// Interpret the delete-controller's effects: the store mutations happen here,
/// the undo timer and the `close-session` send are surfaced on the result.
pub(crate) fn apply_delete_effects(stores: &mut CoreStores, effects: Vec<DeleteEffect>, now: u64, r: &mut IntentResult) {
    for effect in effects {
        match effect {
            DeleteEffect::DismissSession { machine, session_id, now } => {
                stores.machines.dismiss_session(&machine, &session_id, now);
                r.persist(StoreId::Machines);
            }
            DeleteEffect::RemoveSession { machine, session_id } => {
                stores.machines.user_remove_session(&machine, &session_id);
                r.persist(StoreId::Machines);
            }
            DeleteEffect::ClearSessionUnread { machine, session_id } => {
                stores.ui.clear_session_unread(&machine, &session_id);
                r.ui_changed = true;
            }
            DeleteEffect::DeselectSession { machine, session_id } => {
                if stores.ui.selected_machine.as_deref() == Some(machine.as_str())
                    && stores.ui.selected_session.as_deref() == Some(session_id.as_str())
                {
                    stores.ui.select_machine(Some(&machine));
                    r.ui_changed = true;
                }
            }
            DeleteEffect::ArmUndoTimer { ms } => r.undo_timer = Some(UndoTimer::Arm { ms }),
            DeleteEffect::ClearUndoTimer => r.undo_timer = Some(UndoTimer::Clear),
            DeleteEffect::ShowUndoToast {
                machine,
                session_id,
                label,
            } => {
                stores.ui.set_undo_toast(Some(UndoToast {
                    machine,
                    session_id,
                    label,
                }));
                r.ui_changed = true;
            }
            DeleteEffect::HideUndoToast => {
                stores.ui.set_undo_toast(None);
                r.ui_changed = true;
            }
            DeleteEffect::SendCloseSession { machine, session_id } => {
                r.ui_effects.push(UiEffect::SessionDeleted {
                    machine: machine.clone(),
                    session_id: session_id.clone(),
                });
                // What was kept for it goes now; its transcript rows go
                // with the bridge's ack, or when it stops listing it.
                if stores.forget_session(&machine, &session_id).outbox {
                    r.persist(StoreId::Outbox);
                }
                r.ui_changed = true;
                stores.machines.note_close_sent(&session_id, now);
                r.sends.push(Send {
                    machine,
                    msg: PhoneToBridge::CloseSession(SessionIdMsg {
                        session_id,
                    }),
                })
            }
            DeleteEffect::RestoreSnapshot { machine, snapshot } => {
                stores.machines.restore_session(&machine, *snapshot);
                r.persist(StoreId::Machines);
            }
        }
    }
}

#[cfg(test)]
mod tests;
