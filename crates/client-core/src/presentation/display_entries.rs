//! `display_entries` — pure transform from the flat transcript (`seq` +
//! typed [`OutputEntry`]) to grouped, render-ready rows. Clients render these
//! rows; they never interpret wire entries themselves.
//!
//! - `text` role=user → user message bubble; role=agent → agent markdown,
//!   which splits the tool activity around it into separate groups — the
//!   agent narrating what it does next reads between the steps. A
//!   sub-agent's text is not the conversation: it folds into the group.
//! - `plan` → plan markdown (stays visible).
//! - `tool_call` / `tool_result` / `thinking` → one collapsed group per run,
//!   summarized the way a person would say it ("Ran 3 commands, read a
//!   file"). A call carries its result wherever the result landed in the
//!   transcript (a permission card between the two does not split them); a
//!   result whose call is unknown stays a step of its own. A call that has
//!   its result, and a group whose calls all do, say how long they took
//!   (`timing.rs`).
//! - `diff` → folded into the call that made it (its lines and +/− counts
//!   ride the call, and the counts add up on the group); a diff no known
//!   call claims is a standalone card.
//! - A sub-agent's entries (`subagent.parentCallId` naming a known call)
//!   nest under the call that started it, as that call's own timeline,
//!   instead of mixing into the conversation's groups.
//! - `todos` → rides the call that wrote it; the latest list is also part
//!   of the session's activity (`activity.rs`).
//! - `background_task` → the call that started the task shows where it
//!   stands; a task no visible call started, and every task that ended, is
//!   a quiet line of its own.
//! - `permission_request` / `plan_approval` → a card each; consecutive
//!   `question` entries sharing a `request_id` → one question card.
//! - `resolved` marks the card with that `request_id` answered (its summary is
//!   the outcome shown) and renders nothing itself.
//! - `notice` → a lifecycle / notice line; `status` → a status line; `error` →
//!   an error row; `turn_complete` and empty status lines → hidden.
//! - `revert` → the entries from its `toSeq` up to it are no longer the
//!   conversation: they fold into one `reverted` row, built the same way and
//!   shown only when opened. A later revert that reaches back further folds
//!   an earlier one, row and all.

use std::collections::{BTreeSet, HashMap, HashSet};

use protocol::common::{
    DiffLine, DiffLineType, EntryBody, NoticeKind, OptionChoice, OutputEntry, PermissionOption,
    QuestionOption, Role, TaskKind, TaskStatus, TodoItem, ToolKind,
};
use serde::Serialize;

use super::timing::{epoch_ms, Waits};

// These rows cross to the UI as one JSON blob per session (`crates/client-ffi`'s
// `UniffiTranscriptRowsView.display_entries_json`). `tag = "kind"` gives
// Kotlin's polymorphic decoder a discriminant to match its sealed classes on,
// which is why the tool / notice kinds are named `toolKind` / `notice` here.

/// The status line an entry this app does not know reads as.
pub const UNSUPPORTED_ENTRY: &str = "Something here needs a newer version of the app to show.";

#[derive(Debug, Clone, PartialEq)]
pub struct SeqEntry {
    pub seq: u64,
    pub entry: OutputEntry,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultView {
    pub text: String,
    pub is_error: bool,
}

/// One file a call changed.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiffView {
    pub path: String,
    pub lines: Vec<DiffLine>,
    pub truncated: bool,
    pub added: u32,
    pub removed: u32,
}

impl FileDiffView {
    fn new(path: &str, lines: &[DiffLine], truncated: bool) -> Self {
        let count = |k: DiffLineType| lines.iter().filter(|l| l.kind == k).count() as u32;
        Self {
            path: path.to_string(),
            lines: lines.to_vec(),
            truncated,
            added: count(DiffLineType::Add),
            removed: count(DiffLineType::Del),
        }
    }
}

/// One step inside a collapsed tool group. A call is most of the steps, so
/// boxing it to shrink the rarer variants would cost an allocation on the
/// common one for nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "step", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ToolStep {
    Call {
        seq: u64,
        call_id: String,
        tool_name: String,
        tool_kind: ToolKind,
        title: String,
        /// The call's whole input, when it says more than `title`.
        input: Option<String>,
        /// What the call did, for a line naming it: `Ran`, `Read`, `Edited`.
        verb: String,
        /// The same while it runs: `Running`, `Reading`, `Editing`.
        active_verb: String,
        /// Label of the sub-agent that made the call, if one did.
        subagent: Option<String>,
        is_sub_agent: bool,
        result: Option<ToolResultView>,
        /// The files the call changed, in the order their diffs arrived.
        diffs: Vec<FileDiffView>,
        /// What the sub-agent this call started did, in order: an `agent`
        /// call's own timeline.
        children: Vec<ToolStep>,
        /// The checklist this call wrote, when it wrote one.
        todos: Vec<TodoItem>,
        /// Where the background task this call started stands, when it
        /// started one.
        background: Option<TaskStatus>,
        /// How long it took, from the call to its result, less any time the
        /// agent waited on the user ([`timing`](super::timing)); `None` until
        /// the result lands, when a time is unreadable, and for a call that
        /// started a background task (its result says only that the task
        /// started, so its time would pass for the task's).
        duration_ms: Option<u64>,
    },
    /// A result whose call is not in the transcript.
    Result { seq: u64, text: String, is_error: bool },
    Thinking { seq: u64, text: String, redacted: bool },
    /// Text a sub-agent wrote while it worked.
    Text { seq: u64, text: String },
}

/// How a group names one kind of call: the verb of a lone call (`Ran` +
/// its command), the verb while it runs, and the clause for one or `{n}` of
/// them in a summary ("ran 3 commands").
struct Phrase {
    verb: &'static str,
    active: &'static str,
    one: &'static str,
    many: &'static str,
}

fn phrase(kind: ToolKind) -> Phrase {
    let p = |verb, active, one, many| Phrase { verb, active, one, many };
    match kind {
        ToolKind::Read => p("Read", "Reading", "read a file", "read {n} files"),
        ToolKind::Edit => p("Edited", "Editing", "edited a file", "edited {n} files"),
        ToolKind::Delete => p("Deleted", "Deleting", "deleted a file", "deleted {n} files"),
        ToolKind::Move => p("Moved", "Moving", "moved a file", "moved {n} files"),
        ToolKind::Search => p("Searched", "Searching", "searched for a pattern", "searched for {n} patterns"),
        ToolKind::Execute => p("Ran", "Running", "ran a command", "ran {n} commands"),
        ToolKind::Think => p("Planned", "Planning", "updated the plan", "updated the plan {n} times"),
        ToolKind::Fetch => p("Fetched", "Fetching", "fetched a page", "fetched {n} pages"),
        ToolKind::SwitchMode => p("Switched mode", "Switching mode", "switched mode", "switched mode {n} times"),
        ToolKind::Agent => p("Agent", "Agent working on", "ran an agent", "ran {n} agents"),
        ToolKind::Other => p("Used", "Using", "used a tool", "used {n} tools"),
    }
}

fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// A group's headline and the totals its row shows.
struct GroupSummary {
    summary: String,
    subject: Option<String>,
    added: u32,
    removed: u32,
    failed: u32,
}

/// "Ran 3 commands, read a file": each kind of call in the order it first
/// appears; how many failed is counted apart, for the row to show as it
/// shows failure. A lone call is its verb and `subject` its title (an
/// `other` tool, whose title is raw arguments, shows its name). Thinking
/// alone is "Thought".
fn summarize(steps: &[ToolStep]) -> GroupSummary {
    let mut counts: Vec<(ToolKind, usize)> = Vec::new();
    let (mut added, mut removed, mut failed, mut results, mut thinking) = (0, 0, 0, 0, false);
    let mut lone: Option<&ToolStep> = None;
    for step in steps {
        match step {
            ToolStep::Call { tool_kind, result, diffs, .. } => {
                match counts.iter_mut().find(|(k, _)| k == tool_kind) {
                    Some((_, n)) => *n += 1,
                    None => counts.push((*tool_kind, 1)),
                }
                failed += u32::from(result.as_ref().is_some_and(|r| r.is_error));
                added += diffs.iter().map(|d| d.added).sum::<u32>();
                removed += diffs.iter().map(|d| d.removed).sum::<u32>();
                lone = Some(step);
            }
            ToolStep::Result { is_error, .. } => {
                results += 1;
                failed += u32::from(*is_error);
            }
            ToolStep::Thinking { .. } => thinking = true,
            ToolStep::Text { .. } => {}
        }
    }
    let calls: usize = counts.iter().map(|(_, n)| n).sum();
    let (summary, subject) = match (calls, lone) {
        (1, Some(ToolStep::Call { tool_kind, title, tool_name, .. })) if results == 0 => {
            let subject = if *tool_kind == ToolKind::Other { tool_name } else { title };
            (phrase(*tool_kind).verb.to_string(), Some(subject.clone()))
        }
        (0, _) if results == 0 => ((if thinking { "Thought" } else { "Worked" }).to_string(), None),
        _ => {
            let mut parts: Vec<String> = counts
                .iter()
                .map(|(kind, n)| {
                    let p = phrase(*kind);
                    if *n == 1 { p.one.to_string() } else { p.many.replace("{n}", &n.to_string()) }
                })
                .collect();
            if results > 0 {
                parts.push(if results == 1 { "got a result".into() } else { format!("got {results} results") });
            }
            (capitalized(&parts.join(", ")), None)
        }
    };
    GroupSummary { summary, subject, added, removed, failed }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionView {
    pub index: u32,
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
}

/// One rendered row. `seq` is the stable key — the seq of the first entry
/// making up this item.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum DisplayEntry {
    UserMessage {
        seq: u64,
        text: String,
    },
    AgentMessage {
        seq: u64,
        text: String,
        /// A `plan` entry: rendered framed as a plan document.
        is_plan: bool,
        /// The streamed part this message completes: while its live row is
        /// still on screen, the row is hidden in its favour.
        #[serde(skip_serializing_if = "Option::is_none")]
        part: Option<String>,
    },
    ToolGroup {
        seq: u64,
        steps: Vec<ToolStep>,
        /// "Ran 3 commands, read a file"; for a lone call, its verb ("Ran"),
        /// with `subject` what it acted on ("npm test").
        summary: String,
        subject: Option<String>,
        /// Lines the group's calls added and removed, over every file.
        added: u32,
        removed: u32,
        /// Calls whose result is an error.
        failed: u32,
        /// How long the run took, from its first step to the last result,
        /// less any time the agent waited on the user; `None` while a call
        /// in it has no result, or when a time is unreadable.
        duration_ms: Option<u64>,
    },
    Diff {
        seq: u64,
        path: String,
        lines: Vec<DiffLine>,
        truncated: bool,
    },
    Error {
        seq: u64,
        text: String,
    },
    Status {
        seq: u64,
        text: String,
    },
    Notice {
        seq: u64,
        notice: NoticeKind,
        text: String,
    },
    PlanApproval {
        seq: u64,
        request_id: String,
        options: Vec<OptionChoice>,
        /// The option the user's feedback goes with, when the agent takes
        /// feedback on its plan.
        revise: Option<String>,
        /// The outcome, once a `resolved` entry answered it.
        answered: Option<String>,
    },
    Question {
        seq: u64,
        request_id: String,
        /// Sorted by `index`; one element for a single question.
        questions: Vec<QuestionView>,
        answered: Option<String>,
    },
    /// A background task that started with no call to show it, or ended.
    Task {
        seq: u64,
        task_id: String,
        task_kind: TaskKind,
        title: String,
        status: TaskStatus,
        summary: Option<String>,
    },
    /// Entries a revert took back (`seq` up to the revert's own entry), as
    /// the rows they made; shown folded.
    Reverted {
        seq: u64,
        /// The `revert` entry's own seq.
        revert_seq: u64,
        /// The prompts it took back, nested reverts' included.
        prompts: u32,
        /// The files the agent restored.
        files: Vec<String>,
        rows: Vec<DisplayEntry>,
    },
    PermissionRequest {
        seq: u64,
        request_id: String,
        tool_name: String,
        tool_kind: ToolKind,
        title: String,
        description: Option<String>,
        locations: Vec<String>,
        options: Vec<PermissionOption>,
        /// Why the agent asks, when it says.
        reason: Option<String>,
        /// The hook that asked, when one did.
        hook: Option<String>,
        /// The plugin that hook comes from, when known.
        hook_plugin: Option<String>,
        is_sub_agent: bool,
        agent_label: Option<String>,
        answered: Option<String>,
    },
}

impl DisplayEntry {
    /// The seq of the first transcript entry this row is built from: each
    /// entry lands in at most one row, so it keys the row across rebuilds
    /// (a later result or answer changes a row's content, never its key).
    pub fn seq(&self) -> u64 {
        match self {
            DisplayEntry::UserMessage { seq, .. }
            | DisplayEntry::AgentMessage { seq, .. }
            | DisplayEntry::ToolGroup { seq, .. }
            | DisplayEntry::Diff { seq, .. }
            | DisplayEntry::Error { seq, .. }
            | DisplayEntry::Status { seq, .. }
            | DisplayEntry::Notice { seq, .. }
            | DisplayEntry::PlanApproval { seq, .. }
            | DisplayEntry::Question { seq, .. }
            | DisplayEntry::Task { seq, .. }
            | DisplayEntry::Reverted { seq, .. }
            | DisplayEntry::PermissionRequest { seq, .. } => *seq,
        }
    }
}

/// Entries the transcript never shows as a row of their own.
pub fn is_hidden_entry(entry: &OutputEntry) -> bool {
    match &entry.body {
        EntryBody::TurnComplete {} | EntryBody::Resolved { .. } => true,
        EntryBody::Status { text } => text.trim().is_empty(),
        _ => false,
    }
}

/// `request_id` → the last `resolved` entry for it: the seq it landed at, and
/// its outcome summary.
///
/// The seq is part of it because one request id can carry more than one card
/// in turn (a peer that asks twice about the same thing, or two asks that
/// belong to one call). A card is therefore only answered by a resolution
/// that landed *after* it — see `answered_at`.
pub fn collect_resolved(entries: &[SeqEntry]) -> HashMap<String, (u64, String)> {
    let mut resolved = HashMap::new();
    for item in entries {
        if let EntryBody::Resolved { request_id, summary } = &item.entry.body {
            resolved.insert(request_id.clone(), (item.seq, summary.clone()));
        }
    }
    resolved
}

/// What the card whose first entry is at `seq` resolved to, when a resolution
/// came after it. An earlier one carrying the same id answered an earlier
/// card, and must not answer this one.
fn answered_at(resolved: &HashMap<String, (u64, String)>, request_id: &str, seq: u64) -> Option<String> {
    resolved
        .get(request_id)
        .filter(|(at, _)| *at > seq)
        .map(|(_, summary)| summary.clone())
}

fn subagent_label(entry: &OutputEntry) -> Option<String> {
    entry.subagent.as_ref().and_then(|s| s.label.clone())
}

struct Builder {
    display: Vec<DisplayEntry>,
    /// Each card's resolution, by id, with the seq it landed at
    /// ([`collect_resolved`]).
    resolved: HashMap<String, (u64, String)>,
    steps: Vec<ToolStep>,
    group_seq: u64,
    questions: Vec<QuestionView>,
    question_request: Option<String>,
    question_seq: u64,
    /// The open group's first and last moment, while every step in it has
    /// both ([`step_span`]); `None` once one does not.
    group_span: Option<(u64, u64)>,
    /// The spans of the open group's calls, for [`Waits::group_busy`].
    group_calls: Vec<(u64, u64)>,
    waits: Waits,
}

impl Builder {
    fn push_step(&mut self, seq: u64, step: ToolStep, span: Option<(u64, u64)>) {
        self.flush_questions();
        if self.steps.is_empty() {
            self.group_seq = seq;
            self.group_span = span;
            self.group_calls.clear();
        } else {
            self.group_span = self.group_span.zip(span).map(|((a, b), (c, d))| (a.min(c), b.max(d)));
        }
        if let (ToolStep::Call { .. }, Some(span)) = (&step, span) {
            self.group_calls.push(span);
        }
        self.steps.push(step);
    }

    fn flush_group(&mut self) {
        if self.steps.is_empty() {
            return;
        }
        let steps = std::mem::take(&mut self.steps);
        let GroupSummary { summary, subject, added, removed, failed } = summarize(&steps);
        self.display.push(DisplayEntry::ToolGroup {
            seq: self.group_seq,
            steps,
            summary,
            subject,
            added,
            removed,
            failed,
            duration_ms: self
                .group_span
                .take()
                .and_then(|(from, to)| self.waits.group_busy(from, to, &self.group_calls)),
        });
    }

    fn flush_questions(&mut self) {
        let Some(request_id) = self.question_request.take() else {
            return;
        };
        let mut questions = std::mem::take(&mut self.questions);
        questions.sort_by_key(|q| q.index);
        self.display.push(DisplayEntry::Question {
            seq: self.question_seq,
            answered: answered_at(&self.resolved, &request_id, self.question_seq),
            request_id,
            questions,
        });
    }

    /// Everything that is not a tool step or a question ends both open runs.
    fn flush_all(&mut self) {
        self.flush_group();
        self.flush_questions();
    }
}

/// The spans the agent spent waiting on the user: from the first entry of
/// each card (a permission, a plan approval, a question) to the `resolved`
/// entry that answered it. A card that is still open has no span yet — no
/// call it holds up has a result, so none has a time either.
fn waits(source: &[SeqEntry]) -> Waits {
    let mut open: HashMap<&str, u64> = HashMap::new();
    let mut spans = Vec::new();
    for item in source {
        let at = || epoch_ms(&item.entry.timestamp);
        match &item.entry.body {
            EntryBody::PermissionRequest { request_id, .. }
            | EntryBody::PlanApproval { request_id, .. }
            | EntryBody::Question { request_id, .. } => {
                if let (false, Some(ms)) = (open.contains_key(request_id.as_str()), at()) {
                    open.insert(request_id, ms);
                }
            }
            EntryBody::Resolved { request_id, .. } => {
                if let (Some(from), Some(to)) = (open.remove(request_id.as_str()), at()) {
                    spans.push((from, to));
                }
            }
            _ => {}
        }
    }
    Waits::new(spans)
}

/// A step's first and last moment: a call's from it to its result (none
/// before the result lands), anything else the moment it was written.
fn step_span(step: &ToolStep, at: Option<u64>, ended: Option<u64>) -> Option<(u64, u64)> {
    match step {
        ToolStep::Call { .. } => at.zip(ended),
        _ => at.map(|ms| (ms, ms)),
    }
}

/// A revert's span: the entries from `from` (the prompt) up to `at` (the
/// `revert` entry itself).
struct Fold<'a> {
    from: u64,
    at: u64,
    files: &'a [String],
}

impl Fold<'_> {
    fn holds(&self, seq: u64) -> bool {
        (self.from..=self.at).contains(&seq)
    }
}

/// The reverts no later revert folds, in transcript order. Two spans either
/// nest or are apart: a bridge refuses to revert to a prompt a revert
/// already took back.
fn outer_folds(source: &[SeqEntry]) -> Vec<Fold<'_>> {
    let all: Vec<Fold> = source
        .iter()
        .filter_map(|e| match &e.entry.body {
            EntryBody::Revert { to_seq, files } if *to_seq < e.seq => Some(Fold { from: *to_seq, at: e.seq, files }),
            _ => None,
        })
        .collect();
    let outer = |f: &Fold| !all.iter().any(|g| g.at != f.at && g.from <= f.from && f.at < g.at);
    all.iter().filter(|f| outer(f)).map(|f| Fold { from: f.from, at: f.at, files: f.files }).collect()
}

/// Whether a revert took the entry at `seq` back: it is history, not the
/// conversation (a revert entry itself included).
pub fn reverted_seqs(source: &[SeqEntry]) -> impl Fn(u64) -> bool + '_ {
    let folds = outer_folds(source);
    move |seq| folds.iter().any(|f| f.holds(seq))
}

pub fn build_display_entries(source: &[SeqEntry]) -> Vec<DisplayEntry> {
    let folds = outer_folds(source);
    if folds.is_empty() {
        return build_rows(source);
    }
    let kept: Vec<SeqEntry> = source.iter().filter(|e| !folds.iter().any(|f| f.holds(e.seq))).cloned().collect();
    let mut rows = build_rows(&kept);
    for fold in folds {
        let taken: Vec<SeqEntry> = source.iter().filter(|e| fold.from <= e.seq && e.seq < fold.at).cloned().collect();
        let mut prompts = taken.iter().filter(|e| matches!(&e.entry.body, EntryBody::Text { role: Role::User, .. })).count();
        // The span starts at its prompt; a transcript loaded only from later
        // on still took that one back.
        if taken.first().is_none_or(|e| e.seq != fold.from) {
            prompts += 1;
        }
        rows.push(DisplayEntry::Reverted {
            seq: fold.from,
            revert_seq: fold.at,
            prompts: u32::try_from(prompts).unwrap_or(u32::MAX),
            files: fold.files.to_vec(),
            rows: build_display_entries(&taken),
        });
    }
    // Every row keys on a seq no other row has, so the order is the
    // transcript's.
    rows.sort_by_key(DisplayEntry::seq);
    rows
}

fn build_rows(source: &[SeqEntry]) -> Vec<DisplayEntry> {
    // Results by call id, with when each landed, and the calls that exist,
    // so a call carries its result wherever it landed and a paired result
    // never renders twice.
    let mut results: HashMap<&str, (ToolResultView, Option<u64>)> = HashMap::new();
    let mut calls: HashSet<&str> = HashSet::new();
    let mut diffs: HashMap<&str, Vec<FileDiffView>> = HashMap::new();
    for item in source {
        match &item.entry.body {
            EntryBody::ToolResult { call_id, text, is_error } => {
                results.insert(
                    call_id,
                    (
                        ToolResultView {
                            text: text.clone(),
                            is_error: *is_error,
                        },
                        epoch_ms(&item.entry.timestamp),
                    ),
                );
            }
            EntryBody::ToolCall { call_id, .. } => {
                calls.insert(call_id);
            }
            _ => {}
        }
    }
    let waits = waits(source);
    // Only diffs, checklists and tasks whose call is known ride it; a diff
    // no call claims stays a card.
    let mut todos: HashMap<&str, Vec<TodoItem>> = HashMap::new();
    let mut background: HashMap<&str, TaskStatus> = HashMap::new();
    for item in source {
        match &item.entry.body {
            EntryBody::Diff { path, lines, truncated, call_id: Some(call_id) } if calls.contains(call_id.as_str()) => {
                diffs.entry(call_id).or_default().push(FileDiffView::new(path, lines, *truncated));
            }
            EntryBody::Todos { items, call_id: Some(call_id) } if calls.contains(call_id.as_str()) => {
                todos.insert(call_id, items.clone());
            }
            EntryBody::BackgroundTask { status, call_id: Some(call_id), .. } if calls.contains(call_id.as_str()) => {
                background.insert(call_id, *status);
            }
            _ => {}
        }
    }
    // A sub-agent's steps, by the call that started it.
    let mut children: HashMap<String, Vec<ToolStep>> = HashMap::new();

    let mut b = Builder {
        display: Vec::new(),
        resolved: collect_resolved(source),
        steps: Vec::new(),
        group_seq: 0,
        questions: Vec::new(),
        question_request: None,
        question_seq: 0,
        group_span: None,
        group_calls: Vec::new(),
        waits,
    };

    for item in source.iter().filter(|e| !is_hidden_entry(&e.entry)) {
        let seq = item.seq;
        let entry = &item.entry;
        let at = epoch_ms(&entry.timestamp);
        let mut ended = None;
        let step = match &entry.body {
            EntryBody::ToolCall {
                call_id,
                tool_name,
                kind,
                title,
                input,
                ..
            } => {
                let p = phrase(*kind);
                let result = results.get(call_id.as_str());
                ended = result.and_then(|(_, ms)| *ms);
                Some(ToolStep::Call {
                    seq,
                    call_id: call_id.clone(),
                    tool_name: tool_name.clone(),
                    tool_kind: *kind,
                    title: title.clone(),
                    input: input.clone(),
                    verb: p.verb.to_string(),
                    active_verb: p.active.to_string(),
                    is_sub_agent: entry.subagent.is_some(),
                    subagent: subagent_label(entry),
                    result: result.map(|(view, _)| view.clone()),
                    diffs: diffs.remove(call_id.as_str()).unwrap_or_default(),
                    children: Vec::new(),
                    todos: todos.remove(call_id.as_str()).unwrap_or_default(),
                    background: background.get(call_id.as_str()).copied(),
                    duration_ms: at
                        .zip(ended)
                        .filter(|_| !background.contains_key(call_id.as_str()))
                        .and_then(|(from, to)| b.waits.busy(from, to)),
                })
            }
            // A paired result rides its call.
            EntryBody::ToolResult { call_id, .. } if calls.contains(call_id.as_str()) => continue,
            EntryBody::ToolResult { text, is_error, .. } => Some(ToolStep::Result {
                seq,
                text: text.clone(),
                is_error: *is_error,
            }),
            EntryBody::Thinking { text, redacted } => Some(ToolStep::Thinking {
                seq,
                text: text.clone(),
                redacted: *redacted,
            }),
            EntryBody::Text { role: Role::Agent, text, .. } if entry.subagent.is_some() => {
                Some(ToolStep::Text { seq, text: text.clone() })
            }
            _ => None,
        };
        if let Some(step) = step {
            let parent = entry.subagent.as_ref().and_then(|s| s.parent_call_id.as_deref());
            match parent.filter(|p| calls.contains(p)) {
                Some(parent) => children.entry(parent.to_string()).or_default().push(step),
                None => {
                    let span = step_span(&step, at, ended);
                    b.push_step(seq, step, span);
                }
            }
            continue;
        }
        match &entry.body {
            // Made into steps above.
            EntryBody::ToolCall { .. } | EntryBody::ToolResult { .. } | EntryBody::Thinking { .. } => {}
            EntryBody::Question {
                request_id,
                index,
                header,
                question,
                options,
                multi_select,
                ..
            } => {
                b.flush_group();
                if b.question_request.as_deref() != Some(request_id.as_str()) {
                    b.flush_questions();
                    b.question_request = Some(request_id.clone());
                    b.question_seq = seq;
                }
                b.questions.push(QuestionView {
                    index: *index,
                    header: header.clone(),
                    question: question.clone(),
                    options: options.clone(),
                    multi_select: *multi_select,
                });
            }
            EntryBody::Text { role, text, .. } => {
                b.flush_all();
                b.display.push(match role {
                    Role::User => DisplayEntry::UserMessage { seq, text: text.clone() },
                    Role::Agent => DisplayEntry::AgentMessage {
                        seq,
                        text: text.clone(),
                        is_plan: false,
                        part: entry.part.clone(),
                    },
                });
            }
            EntryBody::Plan { text } => {
                b.flush_all();
                b.display.push(DisplayEntry::AgentMessage {
                    seq,
                    text: text.clone(),
                    is_plan: true,
                    part: None,
                });
            }
            // Folded into its call above.
            EntryBody::Diff { call_id: Some(call_id), .. } if calls.contains(call_id.as_str()) => {}
            EntryBody::Diff {
                path, lines, truncated, ..
            } => {
                b.flush_all();
                b.display.push(DisplayEntry::Diff {
                    seq,
                    path: path.clone(),
                    lines: lines.clone(),
                    truncated: *truncated,
                });
            }
            EntryBody::PermissionRequest {
                request_id,
                tool_name,
                kind,
                title,
                description,
                locations,
                options,
                reason,
                hook,
                hook_plugin,
                ..
            } => {
                b.flush_all();
                b.display.push(DisplayEntry::PermissionRequest {
                    seq,
                    answered: answered_at(&b.resolved, request_id, seq),
                    request_id: request_id.clone(),
                    tool_name: tool_name.clone(),
                    tool_kind: *kind,
                    title: title.clone(),
                    description: description.clone(),
                    locations: locations.clone(),
                    options: options.clone(),
                    reason: reason.clone(),
                    hook: hook.clone(),
                    hook_plugin: hook_plugin.clone(),
                    is_sub_agent: entry.subagent.is_some(),
                    agent_label: subagent_label(entry),
                });
            }
            EntryBody::PlanApproval { request_id, options, revise } => {
                b.flush_all();
                b.display.push(DisplayEntry::PlanApproval {
                    seq,
                    answered: answered_at(&b.resolved, request_id, seq),
                    request_id: request_id.clone(),
                    options: options.clone(),
                    revise: revise.clone(),
                });
            }
            EntryBody::Notice { kind, text } => {
                b.flush_all();
                b.display.push(DisplayEntry::Notice {
                    seq,
                    notice: *kind,
                    text: text.clone(),
                });
            }
            EntryBody::Status { text } => {
                b.flush_all();
                b.display.push(DisplayEntry::Status { seq, text: text.clone() });
            }
            EntryBody::Error { text } => {
                b.flush_all();
                b.display.push(DisplayEntry::Error { seq, text: text.clone() });
            }
            // A checklist rides its call, and the latest is the activity's.
            EntryBody::Todos { .. } => {}
            // A running task a visible call started shows on that call.
            EntryBody::BackgroundTask { status: TaskStatus::Running, call_id: Some(call_id), .. }
                if calls.contains(call_id.as_str()) => {}
            EntryBody::BackgroundTask { task_id, kind, title, status, summary, .. } => {
                b.flush_all();
                b.display.push(DisplayEntry::Task {
                    seq,
                    task_id: task_id.clone(),
                    task_kind: *kind,
                    title: title.clone(),
                    status: *status,
                    summary: summary.clone(),
                });
            }
            // Something a newer bridge or agent sent: said once for a run of
            // them, so the user knows there is more than they can see here.
            EntryBody::Unsupported => {
                b.flush_all();
                let said = matches!(b.display.last(), Some(DisplayEntry::Status { text, .. }) if text == UNSUPPORTED_ENTRY);
                if !said {
                    b.display.push(DisplayEntry::Status { seq, text: UNSUPPORTED_ENTRY.to_string() });
                }
            }
            // Filtered above (a revert folds its span before rows are
            // built); listed so a new entry kind is a compile error here.
            EntryBody::Resolved { .. } | EntryBody::TurnComplete {} | EntryBody::Revert { .. } => {}
        }
    }

    b.flush_all();
    for row in &mut b.display {
        if let DisplayEntry::ToolGroup { steps, .. } = row {
            adopt(steps, &mut children);
        }
    }
    b.display
}

/// Give each call the steps of the sub-agent it started — theirs too, for a
/// sub-agent that started one of its own.
fn adopt(steps: &mut [ToolStep], children: &mut HashMap<String, Vec<ToolStep>>) {
    for step in steps {
        if let ToolStep::Call { call_id, children: mine, .. } = step {
            if let Some(mut kids) = children.remove(call_id.as_str()) {
                adopt(&mut kids, children);
                *mine = kids;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPermissionSummary {
    pub request_id: String,
    pub tool_name: String,
    pub title: String,
    pub description: Option<String>,
    pub options: Vec<PermissionOption>,
    pub reason: Option<String>,
    pub hook: Option<String>,
    pub hook_plugin: Option<String>,
    pub is_sub_agent: bool,
    pub agent_label: Option<String>,
}

/// Latest still-pending permission request (not resolved, not optimistically
/// responded). Drives the always-visible bar above the input — an inline card
/// buried under a collapsed sub-agent group is exactly how a permission
/// prompt goes unseen and deadlocks the session.
pub fn find_pending_permission(
    source: &[SeqEntry],
    responded_cards: Option<&BTreeSet<String>>,
) -> Option<PendingPermissionSummary> {
    let resolved = collect_resolved(source);
    source.iter().rev().find_map(|item| {
        let EntryBody::PermissionRequest {
            request_id,
            tool_name,
            title,
            description,
            options,
            reason,
            hook,
            hook_plugin,
            ..
        } = &item.entry.body
        else {
            return None;
        };
        // A resolution that came after this ask is its answer; one that came
        // before belongs to an earlier card carrying the same id.
        if answered_at(&resolved, request_id, item.seq).is_some()
            || responded_cards.is_some_and(|s| s.contains(request_id))
        {
            return None;
        }
        Some(PendingPermissionSummary {
            request_id: request_id.clone(),
            tool_name: tool_name.clone(),
            title: title.clone(),
            description: description.clone(),
            options: options.clone(),
            reason: reason.clone(),
            hook: hook.clone(),
            hook_plugin: hook_plugin.clone(),
            is_sub_agent: item.entry.subagent.is_some(),
            agent_label: subagent_label(&item.entry),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::common::Subagent;
    use serde_json::json;

    /// Entries from their exact wire JSON — keeps the tests honest against
    /// the protocol's own decoder.
    fn seq(entries: &[serde_json::Value]) -> Vec<SeqEntry> {
        entries
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let mut v = v.clone();
                v["timestamp"] = json!("2026-08-05T00:00:00.000Z");
                SeqEntry {
                    seq: i as u64 + 1,
                    entry: serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v} -> {e}")),
                }
            })
            .collect()
    }

    /// Entries written at the given second of 2026-08-05 12:00 UTC.
    fn timed(entries: &[(u32, serde_json::Value)]) -> Vec<SeqEntry> {
        let mut out = seq(&entries.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>());
        for (item, (second, _)) in out.iter_mut().zip(entries) {
            item.entry.timestamp = format!("2026-08-05T12:{:02}:{:02}.000Z", second / 60, second % 60);
        }
        out
    }

    fn durations(d: &DisplayEntry) -> (Option<u64>, Vec<Option<u64>>) {
        let DisplayEntry::ToolGroup { steps, duration_ms, .. } = d else { panic!("{d:?}") };
        let calls = steps
            .iter()
            .filter_map(|s| match s {
                ToolStep::Call { duration_ms, .. } => Some(*duration_ms),
                _ => None,
            })
            .collect();
        (*duration_ms, calls)
    }

    fn kinds(d: &[DisplayEntry]) -> Vec<&'static str> {
        d.iter()
            .map(|x| match x {
                DisplayEntry::UserMessage { .. } => "user",
                DisplayEntry::AgentMessage { is_plan: true, .. } => "plan",
                DisplayEntry::AgentMessage { .. } => "agent",
                DisplayEntry::ToolGroup { .. } => "tools",
                DisplayEntry::Diff { .. } => "diff",
                DisplayEntry::Error { .. } => "error",
                DisplayEntry::Status { .. } => "status",
                DisplayEntry::Notice { .. } => "notice",
                DisplayEntry::PlanApproval { .. } => "plan_approval",
                DisplayEntry::Question { .. } => "question",
                DisplayEntry::Reverted { .. } => "reverted",
                DisplayEntry::PermissionRequest { .. } => "permission",
                DisplayEntry::Task { .. } => "task",
            })
            .collect()
    }

    fn call(id: &str) -> serde_json::Value {
        json!({"entryType":"tool_call","callId":id,"toolName":"Bash","kind":"execute","title":format!("run {id}")})
    }
    fn result(id: &str, text: &str) -> serde_json::Value {
        json!({"entryType":"tool_result","callId":id,"text":text})
    }
    fn perm(id: &str) -> serde_json::Value {
        json!({"entryType":"permission_request","requestId":id,"toolName":"Bash","kind":"execute","title":"rm x",
            "options":[{"id":"allow","label":"Allow","kind":"allow_once"},{"id":"deny","label":"Deny","kind":"reject_once"}]})
    }

    fn summary_of(d: &DisplayEntry) -> (String, Option<String>) {
        let DisplayEntry::ToolGroup { summary, subject, .. } = d else { panic!("{d:?}") };
        (summary.clone(), subject.clone())
    }

    #[test]
    fn entries_from_a_newer_bridge_say_once_that_the_app_is_behind() {
        let d = build_display_entries(&seq(&[
            json!({"entryType":"text","role":"user","text":"go"}),
            json!({"entryType":"hologram","frames":3}),
            json!({"entryType":"hologram","frames":4}),
            json!({"entryType":"notice","kind":"session_paused","text":"Paused by the bridge"}),
            call("c1"),
            json!({"entryType":"hologram"}),
        ]));
        assert_eq!(kinds(&d), ["user", "status", "notice", "tools", "status"]);
        assert!(matches!(&d[1], DisplayEntry::Status { seq: 2, text } if text == UNSUPPORTED_ENTRY));
        assert!(matches!(&d[2], DisplayEntry::Notice { notice: NoticeKind::Other, text, .. } if text == "Paused by the bridge"));
    }

    #[test]
    fn the_agents_narration_splits_its_actions_into_groups() {
        let d = build_display_entries(&seq(&[
            json!({"entryType":"text","role":"user","text":"fix it"}),
            json!({"entryType":"thinking","text":"hmm"}),
            json!({"entryType":"text","role":"agent","text":"Checking."}),
            call("c1"),
            result("c1", "ok"),
            json!({"entryType":"text","role":"agent","text":"Done."}),
            json!({"entryType":"turn_complete"}),
        ]));
        assert_eq!(kinds(&d), ["user", "tools", "agent", "tools", "agent"]);
        assert_eq!(summary_of(&d[1]), ("Thought".into(), None));
        let DisplayEntry::ToolGroup { steps, seq, .. } = &d[3] else { panic!() };
        assert_eq!(*seq, 4);
        // the result rides its call
        assert_eq!(steps.len(), 1);
        assert!(matches!(&steps[0], ToolStep::Call { result: Some(r), verb, active_verb, .. }
            if r.text == "ok" && verb == "Ran" && active_verb == "Running"));
    }

    #[test]
    fn a_step_takes_from_its_call_to_its_result_and_a_group_from_its_first_step_to_its_last() {
        let d = build_display_entries(&timed(&[
            (0, json!({"entryType":"thinking","text":"hmm"})),
            (2, call("c1")),
            (3, call("c2")),
            (10, result("c2", "ok")),
            (30, result("c1", "ok")),
        ]));
        assert_eq!(durations(&d[0]), (Some(30_000), vec![Some(28_000), Some(7_000)]));
    }

    #[test]
    fn a_call_still_running_has_no_time_and_neither_has_its_group() {
        let d = build_display_entries(&timed(&[(0, call("c1")), (5, result("c1", "ok")), (6, call("c2"))]));
        assert_eq!(durations(&d[0]), (None, vec![Some(5_000), None]));
    }

    #[test]
    fn time_spent_waiting_on_the_user_is_not_the_steps() {
        let d = build_display_entries(&timed(&[
            (0, call("c1")),
            (1, perm("p1")),
            (61, json!({"entryType":"resolved","requestId":"p1","summary":"Allowed"})),
            (62, result("c1", "removed")),
            // an ask still open holds up nothing that has a time
            (63, perm("p2")),
        ]));
        assert_eq!(kinds(&d), ["tools", "permission", "permission"]);
        assert_eq!(durations(&d[0]), (Some(2_000), vec![Some(2_000)]));
    }

    #[test]
    fn a_call_running_beside_one_that_waits_keeps_its_time() {
        let d = build_display_entries(&timed(&[
            (0, call("a")),
            (1, call("b")),
            (2, perm("p1")),
            (10, result("a", "ok")),
            (62, json!({"entryType":"resolved","requestId":"p1","summary":"Allowed"})),
            (63, result("b", "ok")),
        ]));
        // the group was busy while `a` ran, idle only while nothing but the card did
        assert_eq!(durations(&d[0]), (Some(11_000), vec![Some(10_000), Some(2_000)]));
    }

    #[test]
    fn a_sub_agents_calls_have_their_own_times() {
        let sub = Subagent { label: None, parent_call_id: Some("a1".into()) };
        let mut child = call("c1");
        child["subagent"] = serde_json::to_value(&sub).unwrap();
        let mut child_result = result("c1", "ok");
        child_result["subagent"] = serde_json::to_value(&sub).unwrap();
        let agent = json!({"entryType":"tool_call","callId":"a1","toolName":"Task","kind":"agent","title":"look"});
        let d = build_display_entries(&timed(&[(0, agent), (1, child), (4, child_result), (9, result("a1", "done"))]));
        assert_eq!(durations(&d[0]), (Some(9_000), vec![Some(9_000)]));
        let DisplayEntry::ToolGroup { steps, .. } = &d[0] else { panic!() };
        let ToolStep::Call { children, .. } = &steps[0] else { panic!() };
        assert!(matches!(&children[0], ToolStep::Call { duration_ms: Some(3_000), .. }));
    }

    #[test]
    fn a_call_that_started_a_background_task_has_no_time_of_its_own() {
        let bash = json!({"entryType":"tool_call","callId":"b","toolName":"Bash","kind":"execute","title":"npm run dev"});
        let task = json!({"entryType":"background_task","taskId":"t1","kind":"shell","title":"npm run dev","status":"running","callId":"b"});
        let d = build_display_entries(&timed(&[(0, bash), (1, task), (3, result("b", "started")), (4, call("c1")), (6, result("c1", "ok"))]));
        // the group still spans the launch
        assert_eq!(durations(&d[0]), (Some(6_000), vec![None, Some(2_000)]));
    }

    #[test]
    fn an_unreadable_time_costs_only_its_own_steps() {
        let mut d = timed(&[(0, call("c1")), (1, result("c1", "ok")), (2, call("c2")), (5, result("c2", "ok"))]);
        d[0].entry.timestamp = "yesterday".into();
        let d = build_display_entries(&d);
        assert_eq!(durations(&d[0]), (None, vec![None, Some(3_000)]));
    }

    #[test]
    fn a_group_is_summarized_by_what_its_calls_did() {
        let read = |id: &str| json!({"entryType":"tool_call","callId":id,"toolName":"Read","kind":"read","title":"a.rs"});
        let d = build_display_entries(&seq(&[call("c1")]));
        assert_eq!(summary_of(&d[0]), ("Ran".into(), Some("run c1".into())));

        let d = build_display_entries(&seq(&[
            call("c1"),
            read("r1"),
            call("c2"),
            json!({"entryType":"tool_result","callId":"c2","text":"boom","isError":true}),
            call("c3"),
        ]));
        assert_eq!(summary_of(&d[0]), ("Ran 3 commands, read a file".into(), None));
        let DisplayEntry::ToolGroup { failed, .. } = &d[0] else { panic!() };
        assert_eq!(*failed, 1);

        // an `other` tool alone is named by its tool, not its raw arguments
        let d = build_display_entries(&seq(&[json!({"entryType":"tool_call","callId":"m","toolName":"mcp__gh__issue","kind":"other","title":"{\"n\":1}"})]));
        assert_eq!(summary_of(&d[0]), ("Used".into(), Some("mcp__gh__issue".into())));
    }

    #[test]
    fn a_diff_folds_into_its_call_and_counts_on_the_group() {
        let edit = json!({"entryType":"tool_call","callId":"e1","toolName":"Edit","kind":"edit","title":"a.rs"});
        let diff = |call: &str| json!({"entryType":"diff","path":"a.rs","callId":call,"lines":[
            {"type":"del","text":"x"},{"type":"add","text":"y"},{"type":"add","text":"z"},{"type":"context","text":"w"}]});
        let d = build_display_entries(&seq(&[edit, diff("e1"), result("e1", "ok"), diff("nobody")]));
        assert_eq!(kinds(&d), ["tools", "diff"]);
        let DisplayEntry::ToolGroup { steps, added, removed, .. } = &d[0] else { panic!() };
        assert_eq!((*added, *removed), (2, 1));
        let ToolStep::Call { diffs, .. } = &steps[0] else { panic!() };
        assert_eq!(diffs.len(), 1);
        assert_eq!((diffs[0].added, diffs[0].removed, diffs[0].lines.len()), (2, 1, 4));
    }

    #[test]
    fn a_sub_agents_work_nests_under_the_call_that_started_it() {
        let agent = json!({"entryType":"tool_call","callId":"a1","toolName":"Agent","kind":"agent","title":"Explore"});
        let sub = |v: serde_json::Value| {
            let mut v = v;
            v["subagent"] = json!({"label":"Explore","parentCallId":"a1"});
            v
        };
        let nested = json!({"entryType":"tool_call","callId":"a2","toolName":"Agent","kind":"agent","title":"Deeper",
            "subagent":{"parentCallId":"a1"}});
        let d = build_display_entries(&seq(&[
            agent,
            sub(json!({"entryType":"thinking","text":"hmm"})),
            sub(call("c1")),
            nested,
            json!({"entryType":"tool_call","callId":"c2","toolName":"Read","kind":"read","title":"x","subagent":{"parentCallId":"a2"}}),
            sub(result("c1", "ok")),
            // The main agent keeps working meanwhile: its call stays in the group.
            call("m1"),
            result("a1", "report"),
        ]));
        assert_eq!(kinds(&d), ["tools"]);
        let DisplayEntry::ToolGroup { steps, summary, .. } = &d[0] else { panic!() };
        assert_eq!(summary, "Ran an agent, ran a command");
        let ToolStep::Call { children, result: Some(r), .. } = &steps[0] else { panic!() };
        assert_eq!(r.text, "report");
        assert!(matches!(&children[0], ToolStep::Thinking { .. }));
        assert!(matches!(&children[1], ToolStep::Call { call_id, result: Some(_), .. } if call_id == "c1"));
        let ToolStep::Call { children: grand, .. } = &children[2] else { panic!() };
        assert!(matches!(&grand[0], ToolStep::Call { call_id, .. } if call_id == "c2"));
    }

    #[test]
    fn a_background_task_shows_on_its_call_and_its_end_is_a_line() {
        let bash = json!({"entryType":"tool_call","callId":"b","toolName":"Bash","kind":"execute","title":"npm run dev"});
        let task = |status: &str, call: Option<&str>| {
            let mut v = json!({"entryType":"background_task","taskId":"t1","kind":"shell","title":"npm run dev","status":status});
            if let Some(c) = call {
                v["callId"] = json!(c);
            }
            v
        };
        let d = build_display_entries(&seq(&[bash, task("running", Some("b")), result("b", "started"), task("stopped", Some("b")), task("running", None)]));
        assert_eq!(kinds(&d), ["tools", "task", "task"]);
        let DisplayEntry::ToolGroup { steps, .. } = &d[0] else { panic!() };
        assert!(matches!(&steps[0], ToolStep::Call { background: Some(TaskStatus::Stopped), .. }));
    }

    #[test]
    fn a_checklist_rides_the_call_that_wrote_it() {
        let d = build_display_entries(&seq(&[
            json!({"entryType":"tool_call","callId":"t","toolName":"TodoWrite","kind":"think","title":"plan"}),
            json!({"entryType":"todos","callId":"t","items":[{"text":"a","status":"pending"}]}),
            json!({"entryType":"todos","items":[{"text":"b","status":"pending"}]}),
        ]));
        assert_eq!(kinds(&d), ["tools"]);
        let DisplayEntry::ToolGroup { steps, .. } = &d[0] else { panic!() };
        assert!(matches!(&steps[0], ToolStep::Call { todos, .. } if todos.len() == 1 && todos[0].text == "a"));
    }

    #[test]
    fn a_sub_agents_text_folds_into_the_group() {
        let d = build_display_entries(&seq(&[
            call("c1"),
            json!({"entryType":"text","role":"agent","text":"looking","subagent":{}}),
            call("c2"),
        ]));
        assert_eq!(kinds(&d), ["tools"]);
        assert_eq!(summary_of(&d[0]).0, "Ran 2 commands");
    }

    #[test]
    fn a_result_after_a_permission_card_still_joins_its_call() {
        let d = build_display_entries(&seq(&[
            call("c1"),
            perm("c1"),
            json!({"entryType":"resolved","requestId":"c1","summary":"Allowed"}),
            result("c1", "removed"),
        ]));
        // the result renders with its call, not as a second group
        assert_eq!(kinds(&d), ["tools", "permission"]);
        let DisplayEntry::ToolGroup { steps, .. } = &d[0] else { panic!() };
        assert!(matches!(&steps[0], ToolStep::Call { result: Some(r), .. } if r.text == "removed"));
        let DisplayEntry::PermissionRequest { answered, options, .. } = &d[1] else { panic!() };
        assert_eq!(answered.as_deref(), Some("Allowed"));
        assert_eq!(options.len(), 2);
    }

    #[test]
    fn a_result_without_a_known_call_is_its_own_step() {
        let d = build_display_entries(&seq(&[result("ghost", "orphan")]));
        let DisplayEntry::ToolGroup { steps, summary, .. } = &d[0] else { panic!() };
        assert!(matches!(&steps[0], ToolStep::Result { text, .. } if text == "orphan"));
        assert_eq!(summary, "Got a result");
    }

    #[test]
    fn diffs_notices_status_and_errors_break_a_group_and_render_alone() {
        let d = build_display_entries(&seq(&[
            call("c1"),
            json!({"entryType":"diff","path":"a.rs","lines":[{"type":"add","text":"x"}]}),
            call("c2"),
            json!({"entryType":"notice","kind":"session_restart","text":"restarted"}),
            json!({"entryType":"status","text":"compacting"}),
            json!({"entryType":"status","text":"   "}),
            json!({"entryType":"error","text":"boom"}),
            json!({"entryType":"plan","text":"1. x"}),
        ]));
        assert_eq!(kinds(&d), ["tools", "diff", "tools", "notice", "status", "error", "plan"]);
    }

    #[test]
    fn questions_sharing_a_request_become_one_card_in_index_order() {
        let q = |i: u32| json!({"entryType":"question","requestId":"q","index":i,"count":2,"header":format!("H{i}"),"question":"?","options":[{"label":"A"}]});
        let d = build_display_entries(&seq(&[
            q(1),
            q(0),
            json!({"entryType":"question","requestId":"other","index":0,"count":1,"question":"?"}),
            json!({"entryType":"resolved","requestId":"q","summary":"Answered"}),
        ]));
        assert_eq!(kinds(&d), ["question", "question"]);
        let DisplayEntry::Question { questions, answered, request_id, .. } = &d[0] else { panic!() };
        assert_eq!(request_id, "q");
        assert_eq!(questions.iter().map(|q| q.index).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(answered.as_deref(), Some("Answered"));
        let DisplayEntry::Question { answered, .. } = &d[1] else { panic!() };
        assert_eq!(*answered, None);
    }

    /// One id can carry two cards in turn — a permission ask, then the card
    /// it was asked for. Each card is answered by its own resolution: the
    /// second must not be born answered with the first one's outcome, which
    /// is what a map keyed on the id alone does — and the user then never
    /// gets to answer it.
    #[test]
    fn a_second_card_on_the_same_id_is_not_born_answered() {
        let q = json!({"entryType":"question","requestId":"c1","index":0,"count":1,"question":"Which colour?","options":[{"label":"Red"},{"label":"Blue"}]});

        let d = build_display_entries(&seq(&[
            call("c1"),
            perm("c1"),
            json!({"entryType":"resolved","requestId":"c1","summary":"Allowed"}),
            q.clone(),
        ]));
        assert_eq!(kinds(&d), ["tools", "permission", "question"]);
        let DisplayEntry::Question { answered, .. } = d.last().unwrap() else { panic!("{d:?}") };
        assert_eq!(*answered, None, "the earlier card's answer is not this card's");

        // And once the phone answers the question, that resolution is what
        // says so — the same id, a later resolution.
        let d = build_display_entries(&seq(&[
            call("c1"),
            perm("c1"),
            json!({"entryType":"resolved","requestId":"c1","summary":"Allowed"}),
            q,
            json!({"entryType":"resolved","requestId":"c1","summary":"Red"}),
        ]));
        let DisplayEntry::Question { answered, .. } = d.last().unwrap() else { panic!("{d:?}") };
        assert_eq!(answered.as_deref(), Some("Red"));
    }

    /// The same rule for the card that waits on the user: a repeated ask on
    /// an id that was already resolved is pending again, not answered.
    #[test]
    fn a_repeated_permission_ask_is_pending_again() {
        let d = build_display_entries(&seq(&[
            call("c1"),
            perm("c1"),
            json!({"entryType":"resolved","requestId":"c1","summary":"Allowed"}),
            perm("c1"),
        ]));
        let DisplayEntry::PermissionRequest { answered, .. } = d.last().unwrap() else { panic!("{d:?}") };
        assert_eq!(*answered, None);
        let source = seq(&[
            call("c1"),
            perm("c1"),
            json!({"entryType":"resolved","requestId":"c1","summary":"Allowed"}),
            perm("c1"),
        ]);
        assert!(find_pending_permission(&source, None).is_some(), "the second ask is the one waiting");
    }

    #[test]
    fn plan_approval_carries_its_options_and_outcome() {
        let d = build_display_entries(&seq(&[
            json!({"entryType":"plan_approval","requestId":"p","options":[{"id":"approve","label":"Approve"},{"id":"revise","label":"Keep planning"}],"revise":"revise"}),
            json!({"entryType":"resolved","requestId":"p","summary":"Plan approved"}),
        ]));
        let DisplayEntry::PlanApproval { options, answered, revise, .. } = &d[0] else { panic!() };
        assert_eq!(options[0].id, "approve");
        assert_eq!(revise.as_deref(), Some("revise"));
        assert_eq!(answered.as_deref(), Some("Plan approved"));
    }

    #[test]
    fn sub_agent_calls_and_requests_are_labelled() {
        let mut entries = seq(&[call("c1"), perm("r1")]);
        for e in &mut entries {
            e.entry.subagent = Some(Subagent { label: Some("explorer".into()), parent_call_id: None });
        }
        let d = build_display_entries(&entries);
        let DisplayEntry::ToolGroup { steps, .. } = &d[0] else { panic!() };
        assert!(matches!(&steps[0], ToolStep::Call { is_sub_agent: true, subagent: Some(l), .. } if l == "explorer"));
        let DisplayEntry::PermissionRequest { is_sub_agent, agent_label, .. } = &d[1] else { panic!() };
        assert!(*is_sub_agent);
        assert_eq!(agent_label.as_deref(), Some("explorer"));
    }

    #[test]
    fn pending_permission_is_the_latest_unresolved_unresponded_request() {
        let entries = seq(&[
            perm("r1"),
            perm("r2"),
            json!({"entryType":"resolved","requestId":"r2","summary":"Denied"}),
            perm("r3"),
        ]);
        assert_eq!(find_pending_permission(&entries, None).unwrap().request_id, "r3");
        let responded: BTreeSet<String> = ["r3".to_string()].into();
        assert_eq!(find_pending_permission(&entries, Some(&responded)).unwrap().request_id, "r1");
        let all: BTreeSet<String> = ["r1".to_string(), "r3".to_string()].into();
        assert_eq!(find_pending_permission(&entries, Some(&all)), None);
        assert_eq!(find_pending_permission(&[], None), None);
    }

    #[test]
    fn rows_serialize_with_the_kind_discriminant_the_ui_decodes() {
        let d = build_display_entries(&seq(&[call("c1"), json!({"entryType":"notice","kind":"auth_error","text":"bad key"})]));
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v[0]["kind"], "toolGroup");
        assert_eq!(v[0]["steps"][0]["step"], "call");
        assert_eq!(v[0]["steps"][0]["toolKind"], "execute");
        assert_eq!(v[1]["kind"], "notice");
        assert_eq!(v[1]["notice"], "auth_error");
    }

    fn user(text: &str) -> serde_json::Value {
        json!({"entryType":"text","role":"user","text":text})
    }
    fn agent(text: &str) -> serde_json::Value {
        json!({"entryType":"text","role":"agent","text":text})
    }
    fn revert(to: u64, files: &[&str]) -> serde_json::Value {
        json!({"entryType":"revert","toSeq":to,"files":files})
    }

    #[test]
    fn a_revert_folds_what_it_took_back_into_one_row_and_the_conversation_goes_on() {
        let d = build_display_entries(&seq(&[
            user("write the parser"), // 1
            agent("done"),            // 2
            user("now add tests"),    // 3
            call("c1"),               // 4
            result("c1", "ok"),       // 5
            agent("tests added"),     // 6
            revert(3, &["tests.rs"]), // 7
            user("add property tests instead"),
        ]));
        assert_eq!(kinds(&d), ["user", "agent", "reverted", "user"]);
        let DisplayEntry::Reverted { seq, revert_seq, prompts, files, rows } = &d[2] else { panic!("{d:?}") };
        assert_eq!((*seq, *revert_seq, *prompts), (3, 7, 1));
        assert_eq!(files, &["tests.rs"]);
        assert_eq!(kinds(rows), ["user", "tools", "agent"]);
        // The call kept its result inside the fold.
        let DisplayEntry::ToolGroup { steps, .. } = &rows[1] else { panic!("{rows:?}") };
        assert!(matches!(&steps[0], ToolStep::Call { result: Some(_), .. }));
    }

    #[test]
    fn a_later_revert_that_reaches_further_back_folds_the_earlier_one() {
        let d = build_display_entries(&seq(&[
            user("one"),   // 1
            agent("a"),    // 2
            user("two"),   // 3
            agent("b"),    // 4
            revert(3, &[]), // 5
            user("three"), // 6
            agent("c"),    // 7
            revert(1, &[]), // 8
        ]));
        assert_eq!(kinds(&d), ["reverted"]);
        let DisplayEntry::Reverted { seq: from, revert_seq, prompts, rows, .. } = &d[0] else { panic!("{d:?}") };
        assert_eq!((*from, *revert_seq, *prompts), (1, 8, 3));
        assert_eq!(kinds(rows), ["user", "agent", "reverted", "user", "agent"]);

        // A span whose prompt is not loaded (the transcript starts later)
        // still counts it.
        let partial: Vec<SeqEntry> = seq(&[agent("a"), user("two"), agent("b"), revert(1, &[])])
            .into_iter()
            .map(|mut e| {
                e.seq += 1;
                e
            })
            .collect();
        let d = build_display_entries(&partial);
        assert!(matches!(&d[..], [DisplayEntry::Reverted { prompts: 2, .. }]), "{d:?}");

        // Two reverts apart stay two rows.
        let d = build_display_entries(&seq(&[user("one"), agent("a"), revert(1, &[]), user("two"), agent("b"), revert(4, &[])]));
        assert_eq!(kinds(&d), ["reverted", "reverted"]);
    }

    #[test]
    fn a_reverted_checklist_is_not_the_work_at_hand() {
        let todos = |text: &str| json!({"entryType":"todos","items":[{"text":text,"status":"pending"}]});
        let source = seq(&[user("plan it"), todos("first plan"), user("redo"), todos("second plan"), revert(3, &[])]);
        let activity = crate::presentation::activity::build_activity(&source, &build_display_entries(&source)).unwrap();
        assert_eq!(activity.todos[0].text, "first plan");
        let reverted = reverted_seqs(&source);
        assert_eq!((1..=5).map(&reverted).collect::<Vec<_>>(), [false, false, true, true, true]);
    }
}
