// The page's revert folds, checked against the cases the phone's
// `display_entries` tests pin. Run by `node --test` from the ignored test in
// crates/bridge-runtime/tests/web_page.rs (`./codedeck e2e`, CI).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const page = {};
vm.runInNewContext(readFileSync(new URL("./revert.js", import.meta.url), "utf8"), page);
const { revertFolds, revertedSummary, revertConfirmText } = page;

const user = (text) => ({ entryType: "text", role: "user", text });
const agent = (text) => ({ entryType: "text", role: "agent", text });
const revert = (toSeq, files = []) => ({ entryType: "revert", toSeq, files });
/** Entries numbered from seq 1, as `[entries, seqs]`. */
const numbered = (...entries) => [entries, entries.map((_, i) => i + 1)];
// Copied into this realm: arrays made in the script's context fail a deep
// equality on their prototype alone.
const plain = (folds) => Array.from(folds, ({ from, at, prompts, files }) => ({ from, at, prompts, files: [...files] }));

test("a revert folds its prompt up to itself", () => {
  const folds = revertFolds(...numbered(user("one"), agent("a"), user("two"), agent("b"), revert(3, ["b.rs"]), user("three")));
  assert.deepEqual(plain(folds), [{ from: 3, at: 5, prompts: 1, files: ["b.rs"] }]);
  assert.equal(revertedSummary(folds[0]), "Reverted 1 prompt · 1 file restored");
});

test("a later revert that reaches further back folds the earlier one", () => {
  const folds = revertFolds(...numbered(user("one"), agent("a"), user("two"), agent("b"), revert(3), user("three"), agent("c"), revert(1)));
  assert.deepEqual(plain(folds), [{ from: 1, at: 8, prompts: 3, files: [] }]);
  assert.equal(revertedSummary(folds[0]), "Reverted 3 prompts");
  // Two reverts apart stay two folds.
  const apart = revertFolds(...numbered(user("one"), agent("a"), revert(1), user("two"), agent("b"), revert(4)));
  assert.deepEqual(plain(apart).map((f) => [f.from, f.at]), [[1, 3], [4, 6]]);
});

test("a span whose prompt is not loaded still counts it", () => {
  // Loaded from seq 3 on: the prompt at 1 and the reply at 2 are not here.
  const folds = revertFolds([agent("b"), user("two"), agent("c"), revert(1)], [3, 4, 5, 6]);
  assert.equal(plain(folds)[0].prompts, 2);
});

test("a malformed revert folds nothing", () => {
  assert.equal(revertFolds(...numbered(user("one"), revert(5), { entryType: "revert" })).length, 0);
});

test("the confirmation warns where commands' changes stay", () => {
  assert.match(revertConfirmText(false), /shell commands are not undone/);
  assert.doesNotMatch(revertConfirmText(true), /shell/);
});
