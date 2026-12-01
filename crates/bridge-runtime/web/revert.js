// What reverts took back, for the page's transcript — the page's copy of the
// phone's fold (crates/client-core, presentation/display_entries.rs), which
// is what it follows.
//
// A `revert` entry says the entries from its `toSeq` (the prompt) up to it
// are no longer the conversation. The page folds each such span, the revert
// entry with it, into one row; a later revert that reaches back further
// folds an earlier one, row and all. Two spans either nest or are apart: the
// bridge refuses to revert to a prompt a revert already took back.
//
// Loaded before app.js as a plain script; it touches nothing but its input.

"use strict";

/**
 * The reverts no later revert folds, in transcript order, as
 * `{ from, at, files, prompts }`: the prompt's seq, the revert entry's own,
 * the files the agent restored and how many prompts the span holds (nested
 * reverts' included). `entries` are in seq order, `seqs` their seqs.
 */
function revertFolds(entries, seqs) {
  const all = [];
  entries.forEach((e, i) => {
    if (e.entryType === "revert" && Number.isInteger(e.toSeq) && e.toSeq < seqs[i]) {
      all.push({ from: e.toSeq, at: seqs[i], files: Array.isArray(e.files) ? e.files : [] });
    }
  });
  const outer = all.filter((f) => !all.some((g) => g !== f && g.from <= f.from && f.at < g.at));
  for (const f of outer) {
    f.prompts = entries.filter((e, i) => seqs[i] >= f.from && seqs[i] < f.at && e.entryType === "text" && e.role === "user").length;
    // The span starts at its prompt; a transcript loaded only from later on
    // still took that one back.
    if (!seqs.includes(f.from)) f.prompts += 1;
  }
  return outer;
}

/** "Reverted 2 prompts · 3 files restored": what a fold says. */
function revertedSummary(fold) {
  const prompts = `Reverted ${fold.prompts} prompt${fold.prompts === 1 ? "" : "s"}`;
  const files = fold.files.length;
  return files === 0 ? prompts : `${prompts} · ${files} file${files === 1 ? "" : "s"} restored`;
}

/** What a revert's confirmation says; without `revertsShell` the agent
 *  restores only its own edits, which it adds. */
function revertConfirmText(revertsShell) {
  return "Revert to before this prompt? The conversation goes back to before it, and the files the agent changed since are restored. "
    + "The prompt comes back to the composer."
    + (revertsShell ? "" : "\n\nChanges made by shell commands are not undone.");
}
