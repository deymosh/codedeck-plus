// The sessions tab's list and head, and the composer: new sessions, fork,
// revert, queue and steer, sending what is typed.
// One of the page's plain scripts; index.html says the order they run in.

"use strict";

// --- sessions ------------------------------------------------------------

let pendingCreate = null;
/** The prompt a fork this page asked for opens with, until it is ready. */
let forkDraft = null;

/** Ask for a new session holding the open session's conversation before
 *  the prompt at `seq`; it opens, once ready, with `text` in the composer. */
async function forkAt(seq, text) {
  if (pendingCreate) return notify("A session is already starting.");
  const answer = await link.command({ type: "fork-session", sessionId: selected, seq });
  if (!answer.accepted) return notify(answer.message || "The bridge did not take it.");
  pendingCreate = "?";
  forkDraft = text;
  notify("Forking — the new session opens when it is ready.");
}

/** The revert this page asked for and the bridge has not answered. */
let revertPending = null;
/** The reverts unfolded on the page, by `<session> <revert seq>`: the
 *  transcript is drawn anew on every change, the reader's choice is not. */
const openFolds = new Set();

/** Take the open session back to before the prompt at `seq`, once the user
 *  confirms; the prompt comes back to the composer to be sent again. */
async function revertTo(seq, text, revertsShell) {
  if (revertPending) return notify("A revert is already on its way.");
  if (!window.confirm(revertConfirmText(revertsShell))) return;
  const sessionId = selected;
  const answer = await link.command({ type: "revert-session", sessionId, seq });
  if (!answer.accepted) return notify(answer.message || "The bridge did not take it.");
  revertPending = { sessionId, seq };
  $("input").value = text;
  $("input").focus();
  notify("Reverting…");
  redrawTranscript();
}

function sortedSessions() {
  return [...(heartbeat?.sessions || [])].sort((a, b) => Date.parse(b.lastActivity) - Date.parse(a.lastActivity));
}

function sessionsPane() {
  const sessions = sortedSessions();
  $("session-list").replaceChildren(...sessions.map((s) => el("a", { class: `session-item${s.id === selected ? " on" : ""}`, href: `#sessions/${encodeURIComponent(s.id)}` },
    el("span", { class: "session-title" }, s.title || s.slug),
    el("span", { class: "session-meta" }, stateOf(s), el("span", { class: "dim small" }, `${agentName(s.agent)} · ${s.project || s.cwd}`)),
  )));
  $("no-sessions").hidden = sessions.length > 0;
  const session = sessions.find((s) => s.id === selected);
  $("session-view").hidden = !session;
  $("new-session").hidden = !!session;
  if (session) {
    renderSessionHead();
    redrawTranscript();
  } else {
    renderNewSession();
  }
}

function renderNewSession() {
  const agents = (heartbeat?.agents || []).filter((a) => (a.install?.state || "ready") !== "failed");
  const agentSelect = $("new-agent");
  if (agentSelect.options.length !== agents.length) {
    agentSelect.replaceChildren(...agents.map((a) => el("option", { value: a.id }, a.displayName)));
  }
  const folders = heartbeat?.folders || [];
  const folderSelect = $("new-folder");
  const wanted = ["", ...folders];
  if (JSON.stringify([...folderSelect.options].map((o) => o.value)) !== JSON.stringify(wanted)) {
    folderSelect.replaceChildren(el("option", { value: "" }, "The workspace itself"), ...folders.map((f) => el("option", { value: f }, f)));
  }
  $("new-start").disabled = !!pendingCreate || !agents.length;
  $("new-start").textContent = pendingCreate ? "Starting…" : "Start";
}

$("new-session").addEventListener("submit", async (event) => {
  event.preventDefault();
  const msg = { type: "create-session", agent: $("new-agent").value };
  if ($("new-folder").value) msg.cwd = $("new-folder").value;
  const answer = await link.command(msg);
  if (!answer.accepted) return notify(answer.message || "The bridge did not take it.");
  // The bridge names the session after the pending id it answers with.
  pendingCreate = "?";
  renderNewSession();
});

/** The session's header: its name, state and options. */
function renderSessionHead() {
  const session = (heartbeat?.sessions || []).find((s) => s.id === selected);
  if (!session) return;
  const agent = (heartbeat.agents || []).find((a) => a.id === session.agent);
  $("session-name").textContent = session.title || session.slug;
  const meta = [agentName(session.agent), session.model, session.project || session.cwd].filter(Boolean).join(" · ");
  $("session-meta").replaceChildren(stateOf(session), el("span", { class: "dim small" }, meta));
  const modes = agent?.modes || [];
  const mode = $("session-mode");
  mode.hidden = modes.length === 0;
  mode.replaceChildren(...modes.map((m) => el("option", { value: m.id, selected: m.id === (session.mode || agent.defaultMode) }, m.label)));
  const busy = session.state && session.state !== "idle" && session.state !== "offline";
  $("interrupt").hidden = !busy || agent?.supports?.interrupt === false;
  // A turn the next message would meet: Send reaches it (an agent that takes
  // messages mid-turn), Queue holds the message until it ends. An agent that
  // cannot take it reads it only after the turn anyway, so Send queues it.
  turnBusy = session.state === "running" || session.state === "waiting_permission";
  // Unknown until the catalog arrives: a send then goes as it always did.
  canSteer = !agent || agent.supports?.steer === true;
  drawQueueButton();
  drawQueued(session);
}

/** Queue beside Send: while a turn the message would meet runs, for an agent
 *  that takes messages mid-turn — and not with a file attached, which goes
 *  now with its words. */
function drawQueueButton() {
  $("queue").hidden = !(turnBusy && canSteer) || !!attached;
}

let turnBusy = false;
let canSteer = false;

/** What the bridge holds for the session's next turns: each message's start,
 *  with Send now and Remove. "Queued" while a turn will release them; "Held"
 *  when none runs (a stop or a restart left them for the user). */
function drawQueued(session) {
  const queued = session.queued || [];
  $("queued").hidden = queued.length === 0;
  const act = (inputId, action) => link.command({ type: "queued-action", sessionId: session.id, inputId, action });
  $("queued").replaceChildren(
    el("div", { class: "queued-head" }, turnBusy ? "Queued · next after this turn" : "Held · goes after your next message"),
    ...queued.map((q) => el("div", { class: "queued-row" },
      el("span", { class: "queued-text", title: q.preview }, q.preview.replace(/\n/g, " ")),
      button("Send now", () => act(q.id, "send-now"), "quiet"),
      button("Remove", () => act(q.id, "remove"), "quiet"))),
  );
}

$("session-mode").addEventListener("change", async () => {
  const answer = await link.command({ type: "set-option", sessionId: selected, option: "mode", value: $("session-mode").value });
  if (!answer.accepted) notify(answer.message || "The bridge did not take it.");
});
$("interrupt").addEventListener("click", () => link.command({ type: "interrupt", sessionId: selected }));
$("close-session").addEventListener("click", async () => {
  if (!confirm("End this session? Its agent stops; the transcript stays on the bridge until it is pruned.")) return;
  await link.command({ type: "close-session", sessionId: selected });
  location.hash = "#sessions";
});

$("composer").addEventListener("submit", (event) => {
  event.preventDefault();
  sendTyped(turnBusy && !canSteer);
});
$("queue").addEventListener("click", () => sendTyped(true));

/** Send what is typed; `queue` holds it until the running turn ends. */
async function sendTyped(queue) {
  if (sending || !selected) return;
  const text = $("input").value;
  if (attached) return sendFile(selected, attached, text);
  if (!text.trim()) return;
  const inputId = crypto.randomUUID();
  $("input").value = "";
  const msg = { type: "input", sessionId: selected, text, inputId };
  if (queue) msg.queue = true;
  const answer = await link.command(msg);
  if (!answer.accepted) {
    $("input").value = text;
    notify(answer.message || "It did not reach the bridge.");
  }
}
