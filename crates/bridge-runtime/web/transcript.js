// The session's transcript: its rows, the cards the agent asks with, and
// the approval dock that holds the card the session waits on.
// One of the page's plain scripts; index.html says the order they run in.

"use strict";

// --- the transcript ------------------------------------------------------

let transcriptKey = null;
let redrawQueued = false;

function redrawTranscript() {
  if (redrawQueued) return;
  redrawQueued = true;
  requestAnimationFrame(() => {
    redrawQueued = false;
    drawTranscript();
  });
}

function atBottom(node) {
  return node.scrollHeight - node.scrollTop - node.clientHeight < 80;
}

function drawTranscript() {
  if (!selected) return;
  const t = transcript(selected);
  const scroller = $("transcript");
  const stick = transcriptKey !== selected || atBottom(scroller);
  const seqs = [...t.entries.keys()].sort((a, b) => a - b);
  const entries = seqs.map((s) => t.entries.get(s));
  // What a card became, and each call's result and diff, by id.
  const resolved = new Map();
  const results = new Map();
  const diffs = new Map();
  for (const e of entries) {
    if (e.entryType === "resolved") resolved.set(e.requestId, e.summary);
    if (e.entryType === "tool_result") results.set(e.callId, e);
    if (e.entryType === "diff" && e.callId) diffs.set(e.callId, e);
  }
  // How long each call took (steps.js).
  const times = stepTimes(entries);
  // An answer whose card is resolved is settled: forgotten, so an agent that
  // asks again under the same id gets a card to answer (dock.js).
  for (const id of settledIds(entries)) {
    for (const key of answered) if (key === id || key.startsWith(`${id}#`)) answered.delete(key);
  }
  // The card the session waits on, in the composer's place (dock.js).
  const state = (heartbeat?.sessions || []).find((s) => s.id === selected)?.state;
  const docked = drawDock(dockedCard(entries, state, answered), selected);
  const session = (heartbeat?.sessions || []).find((s) => s.id === selected);
  const agent = (heartbeat?.agents || []).find((a) => a.id === session?.agent);
  const firstIndex = entries.findIndex((e) => e.entryType === "text" && e.role === "user");
  const fork = {
    any: agent?.supports?.fork === true,
    busy: ["running", "waiting_permission", "waiting_question"].includes(state),
    firstPrompt: firstIndex < 0 ? null : seqs[firstIndex],
  };
  const revert = agent?.supports?.revert === true && !fork.busy && !revertPending
    ? { shell: agent.supports.revertShell === true }
    : null;
  const rows = drawRows(entries, seqs, { resolved, results, diffs, times, docked, session: selected, fork, revert });
  $("entries").replaceChildren(...rows);
  $("transcript-empty").hidden = rows.length > 0;
  drawLive();
  if (stick) scroller.scrollTop = scroller.scrollHeight;
  transcriptKey = selected;
}

/** The transcript's rows, a revert's span folded into one (revert.js) that
 *  unfolds on the rows it took back — history, offering no fork or revert. */
function drawRows(entries, seqs, ctx) {
  const folds = revertFolds(entries, seqs);
  const drawn = new Set();
  const rows = [];
  for (const [i, e] of entries.entries()) {
    const seq = seqs[i];
    const fold = folds.find((f) => seq >= f.from && seq <= f.at);
    if (fold) {
      if (drawn.has(fold)) continue;
      drawn.add(fold);
      const inside = seqs.flatMap((s, j) => (s >= fold.from && s < fold.at ? [j] : []));
      const key = `${ctx.session} ${fold.at}`;
      const files = fold.files.length ? [el("div", { class: "reverted-files" }, `Restored: ${fold.files.join(", ")}`)] : [];
      const box = el("details", { class: "reverted" },
        el("summary", {}, revertedSummary(fold)),
        // In a box of its own: a details element lays its content out in a
        // slot of its own, which no flex rule on it reaches.
        el("div", { class: "reverted-rows" },
          ...drawRows(inside.map((j) => entries[j]), inside.map((j) => seqs[j]), { ...ctx, fork: null, revert: null, docked: null }),
          ...files));
      box.open = openFolds.has(key);
      box.addEventListener("toggle", () => (box.open ? openFolds.add(key) : openFolds.delete(key)));
      rows.push(box);
      continue;
    }
    const row = entryRow(e, { ...ctx, seq });
    if (row) rows.push(e.subagent ? el("div", { class: "sub" }, el("span", { class: "sub-label" }, e.subagent.label || "sub-agent"), row) : row);
  }
  return rows;
}

function drawLive() {
  const t = selected && transcripts.get(selected);
  const scroller = $("transcript");
  const stick = atBottom(scroller);
  $("live").replaceChildren(...(t ? [...t.live.values()] : []).map((row) =>
    row.entryType === "thinking"
      ? el("div", { class: "thinking live" }, row.text)
      : el("div", { class: "msg from-agent live" }, markdown(row.text))));
  if (stick) scroller.scrollTop = scroller.scrollHeight;
}

/** Light markdown, built as elements: fences, paragraphs, `code`, **bold**. */
function markdown(text) {
  const out = document.createDocumentFragment();
  const parts = String(text).split(/^```[^\n]*\n?/m);
  parts.forEach((part, i) => {
    if (i % 2 === 1) {
      out.append(el("pre", { class: "code-block" }, el("code", {}, part.replace(/\n$/, ""))));
      return;
    }
    for (const para of part.split(/\n{2,}/)) {
      if (!para.trim()) continue;
      const p = el("p", {});
      for (const piece of para.split(/(`[^`\n]+`|\*\*[^*\n]+\*\*)/)) {
        if (/^`[^`]+`$/.test(piece)) p.append(el("code", {}, piece.slice(1, -1)));
        else if (/^\*\*[^*]+\*\*$/.test(piece)) p.append(el("strong", {}, piece.slice(2, -2)));
        else if (piece) p.append(piece);
      }
      out.append(p);
    }
  });
  return out;
}

const KIND_WORDS = {
  read: "Read", edit: "Edit", delete: "Delete", move: "Move", search: "Search", execute: "Run",
  think: "Think", fetch: "Fetch", switch_mode: "Mode", agent: "Agent", other: "Tool",
};

function diffView(d) {
  return el("pre", { class: "diff" },
    el("div", { class: "diff-path" }, d.path),
    ...(d.lines || []).map((l) => el("div", { class: `diff-${l.type}` }, (l.type === "add" ? "+" : l.type === "del" ? "-" : " ") + l.text)),
    d.truncated ? el("div", { class: "dim" }, "…") : null);
}

function entryRow(e, ctx) {
  switch (e.entryType) {
    case "text": {
      if (e.role !== "user") return el("div", { class: `msg from-${e.role}` }, markdown(e.text));
      const message = el("div", { class: "msg from-user" }, e.text);
      // Forked from: a new session with the conversation before this prompt.
      // Any prompt when the agent copies conversations, else only the first;
      // none while the turn runs, which the bridge refuses.
      const fork = ctx.fork;
      const actions = [];
      // Reverted to: this session, in place, back to before this prompt.
      if (ctx.revert) {
        const button = el("button", { type: "button", class: "fork", title: "Take the session back to before this prompt" }, "Revert to here");
        button.addEventListener("click", () => revertTo(ctx.seq, e.text, ctx.revert.shell));
        actions.push(button);
      }
      if (fork && !fork.busy && (fork.any || ctx.seq === fork.firstPrompt)) {
        const button = el("button", { type: "button", class: "fork", title: "A new session with the conversation before this prompt" }, "Fork from here");
        button.addEventListener("click", () => forkAt(ctx.seq, e.text));
        actions.push(button);
      }
      if (!actions.length) return message;
      return el("div", { class: "user-turn" }, message, el("div", { class: "turn-actions" }, ...actions));
    }
    case "thinking":
      return e.redacted ? el("div", { class: "thinking" }, "Reasoning withheld by the provider.")
        : el("details", { class: "thinking" }, el("summary", {}, "Thinking"), el("div", {}, e.text));
    case "plan":
      return el("div", { class: "block" }, el("div", { class: "block-head" }, "Plan"), markdown(e.text));
    case "tool_call": {
      const result = ctx.results.get(e.callId);
      const diff = ctx.diffs.get(e.callId);
      const tone = result ? (result.isError ? "bad" : "ok") : "busy";
      const took = durationLabel(ctx.times.get(e.callId));
      return el("details", { class: "tool" },
        el("summary", {}, el("span", { class: `state ${tone}` }, KIND_WORDS[e.kind] || e.toolName), " ", el("span", { class: "tool-title" }, e.title || e.toolName),
          took ? el("span", { class: "tool-time" }, took) : null),
        e.input ? el("pre", { class: "tool-io" }, e.input) : null,
        diff ? diffView(diff) : null,
        result?.text ? el("pre", { class: `tool-io${result.isError ? " error" : ""}` }, result.text) : null);
    }
    case "tool_result":
      return null;
    case "diff":
      return e.callId ? null : diffView(e);
    case "todos":
      return el("div", { class: "block" }, el("div", { class: "block-head" }, "To do"),
        el("ul", { class: "todos" }, ...e.items.map((i) => el("li", { class: `todo ${i.status}` }, i.status === "in_progress" && i.activeText ? i.activeText : i.text))));
    case "background_task":
      return el("div", { class: "line" }, el("span", { class: `state ${e.status === "running" ? "busy" : e.status === "failed" ? "bad" : "ok"}` }, e.status), ` ${e.title}`, e.summary ? el("span", { class: "dim" }, ` — ${e.summary}`) : null);
    case "permission_request":
      return permissionCard(e, ctx);
    case "question":
      return questionCard(e, ctx);
    case "plan_approval":
      return planCard(e, ctx);
    case "resolved":
    case "turn_complete":
      return null;
    case "notice":
      return el("div", { class: "line dim" }, e.text || e.kind);
    case "status":
      return el("div", { class: "line dim" }, e.text);
    case "error":
      return el("div", { class: "line error" }, e.text);
    default:
      return null;
  }
}

/** A card's answer, sent; the card waits for its `resolved` entry. */
const answered = new Set();

/** Whether an answer from `ctx` may go now: a card can dock under a pointer on
 *  its way to Send, whose place Allow takes, so the dock takes no answer in
 *  its first moment (dock.js). The transcript's cards have no such wait. */
function settled(ctx) {
  return ctx.dockedAt == null || dockArmed(ctx.dockedAt, performance.now());
}

async function answer(ctx, requestId, msg) {
  if (!settled(ctx)) return;
  answered.add(requestId);
  redrawTranscript();
  const result = await link.command({ sessionId: ctx.session, requestId, ...msg });
  if (!result.accepted) {
    answered.delete(requestId);
    redrawTranscript();
    notify(result.message || "The answer did not reach the bridge.");
  }
}

function cardFrame(title, ctx, requestId, ...body) {
  const summary = ctx.resolved.get(requestId);
  return el("div", { class: `card-entry${summary != null ? " done" : ""}` },
    el("div", { class: "block-head" }, title),
    ...body.filter(() => summary == null),
    summary != null ? el("div", { class: "dim" }, summary) : answered.has(requestId) ? el("div", { class: "dim" }, "Sent…") : null);
}

/** What an open card that the approval dock holds shows in its choices' place. */
const ANSWER_BELOW = () => el("div", { class: "dim small" }, "Answer below ↓");

function permissionCard(e, ctx) {
  const open = !ctx.resolved.has(e.requestId) && !answered.has(e.requestId);
  return cardFrame("Permission", ctx, e.requestId,
    el("div", {}, el("strong", {}, e.title || e.toolName)),
    e.description ? el("div", { class: "dim" }, e.description) : null,
    e.reason ? el("div", { class: "dim small" }, e.reason) : null,
    (e.locations || []).length ? el("div", { class: "mono small" }, e.locations.join("\n")) : null,
    open && ctx.docked === e.requestId ? ANSWER_BELOW()
      : open ? el("div", { class: "card-actions" }, ...(e.options || []).map((o) =>
        button(o.label, () => answer(ctx, e.requestId, { type: "permission-response", optionId: o.id }), o.kind.startsWith("allow") ? "primary small-btn" : "quiet small-btn"))) : null);
}

/** A question's choices, its own-words field and Answer: the card's and the dock's. */
function questionForm(e, ctx) {
  const key = `${e.requestId}#${e.index}`;
  const choices = (e.options || []).map((o, i) => el("label", { class: "choice" },
    el("input", { type: e.multiSelect ? "checkbox" : "radio", name: key, value: String(i) }),
    el("span", {}, o.label, o.description ? el("span", { class: "dim small" }, ` — ${o.description}`) : null)));
  const other = el("input", { type: "text", class: "other", placeholder: "Or answer in your own words" });
  const send = button("Answer", () => {
    if (other.value.trim()) return answerQuestion(ctx, e, key, { kind: "text", text: other.value.trim() });
    const selectedOptions = choices.map((c, i) => (c.querySelector("input").checked ? i : -1)).filter((i) => i >= 0);
    if (selectedOptions.length) answerQuestion(ctx, e, key, { kind: "options", selected: selectedOptions });
  }, "primary small-btn");
  other.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.isComposing) send.click();
  });
  return el("div", { class: "choices" }, ...choices, other, el("div", { class: "card-actions" }, send));
}

function questionCard(e, ctx) {
  const key = `${e.requestId}#${e.index}`;
  const open = !ctx.resolved.has(e.requestId) && !answered.has(key);
  const count = e.count > 1 ? ` ${e.index + 1} of ${e.count}` : "";
  return cardFrame(`Question${count}`, ctx, e.requestId,
    e.header ? el("div", { class: "dim small" }, e.header) : null,
    el("div", {}, el("strong", {}, e.question)),
    open && ctx.docked === e.requestId ? ANSWER_BELOW()
      : open ? questionForm(e, ctx) : answered.has(key) ? el("div", { class: "dim" }, "Sent…") : null);
}

function answerQuestion(ctx, e, key, value) {
  if (!settled(ctx)) return;
  answered.add(key);
  redrawTranscript();
  link.command({ type: "question-response", sessionId: ctx.session, requestId: e.requestId, index: e.index, answer: value }).then((r) => {
    if (!r.accepted) {
      answered.delete(key);
      redrawTranscript();
      notify(r.message || "The answer did not reach the bridge.");
    }
  });
}

/** A plan's feedback field and choices: the card's and the dock's. */
function planForm(e, ctx) {
  const feedback = e.revise ? el("textarea", { rows: "2", placeholder: "What to change (optional)" }) : null;
  return [feedback, el("div", { class: "card-actions" }, ...(e.options || []).map((o) => button(o.label, () => {
    const msg = { type: "plan-response", optionId: o.id };
    if (o.id === e.revise && feedback.value.trim()) msg.feedback = feedback.value.trim();
    answer(ctx, e.requestId, msg);
  }, o.id === e.revise ? "quiet small-btn" : "primary small-btn")))];
}

function planCard(e, ctx) {
  const open = !ctx.resolved.has(e.requestId) && !answered.has(e.requestId);
  return cardFrame("Plan approval", ctx, e.requestId,
    ...(open && ctx.docked === e.requestId ? [ANSWER_BELOW()] : open ? planForm(e, ctx) : []));
}

// --- the approval dock ---------------------------------------------------
//
// While the session waits on the user, the card it waits on (dock.js) takes
// the composer's place with its choices, and its card in the transcript only
// says what it asks. "Write instead" hands the place back to the composer
// for that one card; the next card docks again on its own. The dock is built
// once per card, so a redraw never drops a choice being made or words being
// typed in it.

/** `<session> <card key>` of the card in the dock, and of the one the user chose to write instead of answering. */
let dockKey = null;
let hiddenDock = null;
/** When the card in the dock (its `id`) first docked. */
let dockedAt = { id: null, at: 0 };

function permissionLabel(e) {
  if (e.hook) return `${e.hookPlugin || "A hook"} asks before ${e.toolName} runs`;
  if (e.subagent) return `${e.subagent.label || "Sub-agent"}: ${e.toolName} needs permission`;
  return `${e.toolName} needs permission`;
}

function dockLabel(e) {
  if (e.entryType === "permission_request") return permissionLabel(e);
  return e.entryType === "question" ? "A question is waiting" : "A plan is waiting for approval";
}

/** Shows the dock for `card` (dock.js's), or the composer; returns the request id the transcript's card defers to. */
function drawDock(card, session) {
  const id = card ? `${session} ${card.key}` : null;
  const hidden = id != null && hiddenDock === id;
  const shown = id != null && !hidden;
  $("composer").hidden = shown;
  $("dock").hidden = !shown;
  $("dock-return").hidden = !hidden;
  if (hidden) $("dock-return-label").textContent = dockLabel(card.entry);
  if (!shown) {
    dockKey = null;
    $("dock").replaceChildren();
    return null;
  }
  if (dockKey !== id) {
    dockKey = id;
    // The first moment counts from when this card first docked: one shown
    // again after a refused answer takes the retry at once.
    if (dockedAt.id !== id) dockedAt = { id, at: performance.now() };
    $("dock").replaceChildren(...dockBody(card.entry, { session, dockedAt: dockedAt.at }, id));
  }
  return card.entry.requestId;
}

function dockBody(e, ctx, id) {
  const writeInstead = button("Write instead", () => {
    hiddenDock = id;
    redrawTranscript();
  }, "quiet small-btn");
  const head = (title, write) => el("div", { class: "dock-head" }, el("strong", {}, title), write ? writeInstead : null);
  if (e.entryType === "question") {
    const place = e.count > 1 ? `Question ${e.index + 1} of ${e.count}` : null;
    return [
      head([place, e.header].filter(Boolean).join(" · ") || "Question", false),
      el("div", { class: "dock-body" }, el("div", {}, e.question), questionForm(e, ctx)),
    ];
  }
  if (e.entryType === "plan_approval") {
    return [head("Approve this plan?", true), el("div", { class: "dock-body" }, ...planForm(e, ctx))];
  }
  // A permission: its one-time choices on the right, the allowing one the
  // primary; its standing ones ("always") apart on the left and quiet, so a
  // slip never grants a rule.
  const options = e.options || [];
  const standing = options.filter((o) => o.kind.endsWith("_always"));
  const once = options.filter((o) => !o.kind.endsWith("_always"));
  const allow = once.find((o) => o.kind.startsWith("allow"));
  const ordered = [...once.filter((o) => o.kind.startsWith("reject")), ...once.filter((o) => !o.kind.startsWith("reject") && o !== allow), ...(allow ? [allow] : [])];
  const pick = (o) => () => answer(ctx, e.requestId, { type: "permission-response", optionId: o.id });
  const quiet = (o) => (o.kind.startsWith("reject") ? "quiet danger small-btn" : "quiet small-btn");
  return [
    head(permissionLabel(e), true),
    el("div", { class: "dock-body" },
      e.title && e.title !== e.toolName ? el("pre", { class: "dock-subject" }, e.title) : null,
      e.description && e.description !== e.title ? el("div", { class: "dim" }, e.description) : null,
      e.reason ? el("div", { class: "dock-reason" }, e.reason) : null,
      (e.locations || []).length ? el("div", { class: "mono small" }, e.locations.join("\n")) : null),
    el("div", { class: "dock-actions" },
      el("div", { class: "dock-standing" }, ...standing.map((o) => button(o.label, pick(o), quiet(o)))),
      el("div", { class: "dock-once" }, ...ordered.map((o) => button(o.label, pick(o), o === allow ? "primary small-btn" : quiet(o))))),
  ];
}

$("dock-show").addEventListener("click", () => {
  hiddenDock = null;
  redrawTranscript();
});
