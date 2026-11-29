// The page's step times, checked against the cases the phone's
// `presentation::timing` tests pin. Run by `node --test` from the ignored
// test in crates/bridge-runtime/tests/web_page.rs (`./codedeck e2e`, CI).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

// steps.js is a plain script, as the page loads it: its functions land on
// the context it runs in.
const page = {};
vm.runInNewContext(readFileSync(new URL("./steps.js", import.meta.url), "utf8"), page);
const { epochMs, stepTimes, durationLabel } = page;

/** An ISO time `s` seconds after 2026-08-05 12:00 UTC. */
const at = (s) => new Date(Date.UTC(2026, 7, 5, 12, 0, 0) + s * 1000).toISOString();
const call = (s, callId) => ({ timestamp: at(s), entryType: "tool_call", callId, toolName: "Bash", kind: "execute", title: callId });
const result = (s, callId) => ({ timestamp: at(s), entryType: "tool_result", callId, text: "ok", isError: false });
const card = (s, requestId) => ({ timestamp: at(s), entryType: "permission_request", requestId, toolName: "Bash", kind: "execute", title: "x", options: [] });
const resolved = (s, requestId) => ({ timestamp: at(s), entryType: "resolved", requestId, summary: "Allowed" });

test("ISO times read as the epoch milliseconds they name", () => {
  assert.equal(epochMs("1970-01-01T00:00:00Z"), 0);
  assert.equal(epochMs("2026-08-05T12:30:01.250Z"), 1_785_933_001_250);
  assert.equal(epochMs("2024-02-29T00:00:00Z"), 1_709_164_800_000);
  assert.equal(epochMs("1970-01-01T00:00:01.5Z"), 1_500);
  assert.equal(epochMs("1970-01-01T00:00:01.123456Z"), 1_123);
  assert.equal(epochMs("2026-08-05t14:30:01.250+02:00"), epochMs("2026-08-05T12:30:01.250Z"));
  assert.equal(epochMs("2026-08-05T10:00:01.250-02:30"), epochMs("2026-08-05T12:30:01.250Z"));
  // an offset or a leap second can carry the last moments of 1969 past the epoch
  assert.equal(epochMs("1969-12-31T23:59:59-02:30"), 8_999_000);
  assert.equal(epochMs("1969-12-31T23:59:60Z"), 0);
});

test("anything but an ISO time has no time", () => {
  for (const bad of [
    "", "t", null, 7, "2026-08-05", "2026-08-05T12:30:01", "2026-08-05 12:30:01Z", "2026-13-05T12:30:01Z",
    "2026-08-05T24:00:00Z", "2026-08-05T12:30:01.Z", "2026-08-05T12:30:01Zjunk", "2026-08-05T12:30:01+0200",
    "2026-02-30T00:00:00Z", "2026-02-29T00:00:00Z", "2026-04-31T00:00:00Z", "2100-02-29T00:00:00Z",
    "1969-12-31T23:59:59Z", "0080-01-01T00:00:00Z", "２026-08-05T12:30:01Z",
  ]) assert.equal(epochMs(bad), null, String(bad));
});

test("a call's time runs from it to its result", () => {
  const times = stepTimes([call(0, "a"), result(26.7, "a"), call(27, "b")]);
  assert.equal(times.get("a"), 26_700);
  // still running: no time yet
  assert.equal(times.has("b"), false);
});

test("a call loses only the waits it holds whole", () => {
  const times = stepTimes([
    call(0, "held"), card(1, "r1"), call(2, "beside"), call(3, "after"), result(5, "beside"),
    // two cards open at once count once
    card(4, "r2"), resolved(41, "r1"), resolved(45, "r2"), result(46, "held"), result(47, "after"),
  ]);
  assert.equal(times.get("held"), 46_000 - 44_000);
  // finished while the cards were open: not held up by them
  assert.equal(times.get("beside"), 3_000);
  // started after r1 opened: holds r2 alone
  assert.equal(times.get("after"), 44_000 - 41_000);
});

test("a call that started a background task, or has an unreadable time, has none", () => {
  const times = stepTimes([
    call(0, "bg"), { timestamp: at(1), entryType: "background_task", taskId: "t", kind: "shell", title: "dev", status: "running", callId: "bg" },
    result(2, "bg"), { ...call(0, "odd"), timestamp: "soon" }, result(3, "odd"), call(5, "back"), result(4, "back"),
  ]);
  assert.deepEqual([...times.keys()], []);
});

test("times read as the phone writes them", () => {
  assert.equal(durationLabel(null), null);
  assert.equal(durationLabel(999), null);
  assert.equal(durationLabel(1_000), "1.0s");
  assert.equal(durationLabel(26_789), "26.7s");
  assert.equal(durationLabel(59_960), "59.9s");
  assert.equal(durationLabel(60_000), "1m");
  assert.equal(durationLabel(125_400), "2m 5s");
  assert.equal(durationLabel(3_600_000), "1h");
  assert.equal(durationLabel(3_900_000), "1h 5m");
});
