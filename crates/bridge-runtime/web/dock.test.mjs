// The page's approval dock: which card it holds, checked against the cases
// the phone's DockedCardTest pins. Run by `node --test` from the ignored
// test in crates/bridge-runtime/tests/web_page.rs (`./codedeck e2e`, CI).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

// dock.js is a plain script, as the page loads it: its functions land on
// the context it runs in.
const page = {};
vm.runInNewContext(readFileSync(new URL("./dock.js", import.meta.url), "utf8"), page);
const { dockedCard, dockArmed, settledIds } = page;

const permission = (requestId) => ({ entryType: "permission_request", requestId, toolName: "Bash", title: "ls", options: [] });
const plan = (requestId) => ({ entryType: "plan_approval", requestId, options: [{ id: "go", label: "Go" }] });
const question = (requestId, index, count) => ({ entryType: "question", requestId, index, count, question: `Q${index}?`, options: [] });
const resolved = (requestId) => ({ entryType: "resolved", requestId, summary: "done" });
const none = new Set();

test("nothing open, nothing docked", () => {
  assert.equal(dockedCard([], "waiting_permission", none), null);
  assert.equal(dockedCard([permission("r1"), resolved("r1")], "waiting_permission", none), null);
  assert.equal(dockedCard([permission("r1")], "running", new Set(["r1"])), null);
});

test("an open permission docks whatever the state says", () => {
  assert.equal(dockedCard([permission("r1")], "running", none).key, "r1");
  // An older open one after a newer one closed is still waiting.
  assert.equal(dockedCard([permission("r1"), permission("r2"), resolved("r2")], "waiting_permission", none).key, "r1");
});

test("a question docks only while the session waits on one, at the ask's next question", () => {
  const ask = [question("q", 0, 3), question("q", 1, 3), question("q", 2, 3)];
  assert.equal(dockedCard(ask, "idle", none), null);
  assert.equal(dockedCard(ask, "waiting_question", none).key, "q#0");
  assert.equal(dockedCard(ask, "waiting_question", new Set(["q#0"])).key, "q#1");
  assert.equal(dockedCard(ask, "waiting_question", new Set(["q#0", "q#1", "q#2"])), null);
  // Only the newest ask: an older unanswered one is stale.
  assert.equal(dockedCard([question("old", 0, 1), question("new", 0, 1), resolved("new")], "waiting_question", none), null);
});

test("a plan docks while the session waits on an approval, until it is answered", () => {
  assert.equal(dockedCard([plan("p1")], "idle", none), null);
  assert.equal(dockedCard([plan("p1")], "waiting_permission", none).key, "p1");
  assert.equal(dockedCard([plan("p1")], "waiting_permission", new Set(["p1"])), null);
  assert.equal(dockedCard([plan("p1"), resolved("p1")], "waiting_permission", none), null);
});

test("an id asked again after its earlier card was resolved docks again", () => {
  // Only a resolution after a card answers it, as on the phone (`answered_at`).
  assert.equal(dockedCard([permission("r1"), resolved("r1"), permission("r1")], "waiting_permission", none).key, "r1");
  assert.equal(dockedCard([plan("p1"), resolved("p1"), plan("p1")], "waiting_permission", none).key, "p1");
});

test("an answer is settled once a resolution comes after its card", () => {
  assert.deepEqual([...settledIds([permission("r1"), resolved("r1"), question("q", 0, 1)])], ["r1"]);
  // Asked again since: the newest card is open, the answer sent to it is not settled.
  assert.deepEqual([...settledIds([permission("r1"), resolved("r1"), permission("r1")])], []);
});

test("an answer in the first moment after a card docks is not taken", () => {
  assert.equal(dockArmed(1000, 1499), false);
  assert.equal(dockArmed(1000, 1500), true);
});

test("of two open cards, the later docks", () => {
  assert.equal(dockedCard([plan("p1"), permission("r1")], "waiting_permission", none).key, "r1");
  assert.equal(dockedCard([permission("r1"), plan("p1")], "waiting_permission", none).key, "p1");
});
