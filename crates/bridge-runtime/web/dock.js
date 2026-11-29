// Which card the session waits on, for the page's approval dock — the page's
// copy of the phone's `dockedCardOf` (apps/android, ui/session/ApprovalDock.kt),
// which is what it follows.
//
// While a session waits on the user, the dock takes the composer's place and
// holds the card it waits on: the newest one still open, of those it waits on.
//
// - A permission whatever the session's state says: a card out of sight
//   (inside a sub-agent's work) is how a session deadlocks, so nothing may
//   hide it.
// - A question only while the session waits on one, and only the newest
//   ask, at its first question not yet answered; an older unanswered ask is
//   a stale one.
// - A plan only while the session waits on an approval (a plan is one, like
//   a permission).
//
// Should two be open at once, the later in the transcript is docked.
//
// Loaded before app.js as a plain script; it touches nothing but its input.

"use strict";

/**
 * The card the dock holds, as `{ entry, key }`, or null. `entries` are the
 * transcript's in seq order, `state` the session's, `answered` the keys of
 * the answers this page sent and the bridge has not yet resolved: a
 * permission's or a plan's request id, a question's `<requestId>#<index>`.
 * `key` is the card's in those terms.
 */
function dockedCard(entries, state, answered) {
  // A card is answered only by a resolution that comes after it: an agent
  // may ask again under an id an earlier card was resolved with.
  const lastResolved = new Map();
  entries.forEach((e, i) => {
    if (e.entryType === "resolved") lastResolved.set(e.requestId, i);
  });
  const at = new Map(entries.map((e, i) => [e, i]));
  const open = (e, key) => !((lastResolved.get(e.requestId) ?? -1) > at.get(e)) && !answered.has(key);

  let best = null;
  const consider = (at, entry, key) => {
    if (!best || at > best.at) best = { at, entry, key };
  };

  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i];
    if (e.entryType === "permission_request" && open(e, e.requestId)) {
      consider(i, e, e.requestId);
      break;
    }
  }
  if (state === "waiting_permission") {
    for (let i = entries.length - 1; i >= 0; i--) {
      const e = entries[i];
      if (e.entryType === "plan_approval" && open(e, e.requestId)) {
        consider(i, e, e.requestId);
        break;
      }
    }
  }
  if (state === "waiting_question") {
    let newest = -1;
    for (let i = entries.length - 1; i >= 0 && newest < 0; i--) if (entries[i].entryType === "question") newest = i;
    if (newest >= 0) {
      const ask = entries[newest].requestId;
      const next = entries
        .map((e, i) => ({ e, i }))
        .filter(({ e }) => e.entryType === "question" && e.requestId === ask && open(e, `${ask}#${e.index}`))
        .sort((a, b) => a.e.index - b.e.index)[0];
      if (next) consider(newest, next.e, `${ask}#${next.e.index}`);
    }
  }
  return best && { entry: best.entry, key: best.key };
}

/**
 * The request ids whose newest card has been resolved: the answers the page
 * sent them are settled, and an id asked again later is a new card to
 * answer. An id asked again since its last resolution is not among them.
 */
function settledIds(entries) {
  const lastCard = new Map();
  const lastResolved = new Map();
  entries.forEach((e, i) => {
    if (e.entryType === "resolved") lastResolved.set(e.requestId, i);
    else if (e.requestId != null) lastCard.set(e.requestId, i);
  });
  return new Set([...lastResolved].filter(([id, i]) => i > (lastCard.get(id) ?? -1)).map(([id]) => id));
}

/** How long after a card docks its choices start to take answers: Allow
 *  takes Send's place, and a pointer already on its way must not grant. */
const DOCK_ARM_MS = 500;

/** Whether a dock shown at `dockedAt` takes an answer at `now` (ms, one clock). */
function dockArmed(dockedAt, now) {
  return now - dockedAt >= DOCK_ARM_MS;
}
