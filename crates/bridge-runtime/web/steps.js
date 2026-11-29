// How long the agent's tool calls took, from the times on transcript
// entries — the page's copy of the phone's `presentation::timing`
// (crates/client-core), which is what it follows.
//
// Every entry carries the moment the agent host wrote it, as an ISO-8601 UTC
// string. A call's time is from its entry to its result's; a time the agent
// spent waiting on the user — a card open until its `resolved` entry — is not
// the call's and is taken out, so a command that ran in a moment after a
// minute's wait for approval reads as the moment. No entry ties a card to the
// call it holds up, so a wait counts against a call only when the call holds
// it whole: a call held up by a card is written before the card opens and
// gets its result after it is answered, while one running beside it finished
// while the card was open, or started after it opened.
//
// Loaded before app.js as a plain script; it touches nothing but its input.

"use strict";

const ISO_TIME = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d+))?(?:Z|([+-])(\d{2}):(\d{2}))$/;

/**
 * Milliseconds since the epoch of an ISO-8601 time such as
 * `2026-08-05T12:30:00.123Z` (any number of fraction digits, `Z` or a
 * `±HH:MM` offset); null for anything else — a day the month lacks, `24:00`
 * — so a peer's odd timestamp only costs that step its time.
 */
function epochMs(iso) {
  const m = typeof iso === "string" && ISO_TIME.exec(iso.toUpperCase());
  if (!m) return null;
  const [year, month, day, hour, minute, second] = m.slice(1, 7).map(Number);
  const monthDays = month >= 1 && month <= 12 ? new Date(Date.UTC(year, month, 0)).getUTCDate() : 0;
  // Date.UTC reads a year under 100 as 19xx. Only the last day of 1969 can
  // reach the epoch (through an offset or a leap second); earlier is never.
  if (year < 1969 || day < 1 || day > monthDays || hour > 23 || minute > 59 || second > 60) return null;
  const [oh, om] = [Number(m[9] || 0), Number(m[10] || 0)];
  if (oh > 23 || om > 59) return null;
  const offset = (m[8] === "-" ? -1 : 1) * (oh * 60 + om);
  // Past milliseconds, fraction digits say nothing a step's time shows.
  const millis = Number((m[7] || "").slice(0, 3).padEnd(3, "0"));
  const ms = Date.UTC(year, month - 1, day, hour, minute - offset, second, millis);
  return ms >= 0 ? ms : null;
}

/** `[from, to)` spans, sorted and joined where they touch or overlap. */
function mergedSpans(spans) {
  const sorted = spans.filter(([a, b]) => b > a).sort((x, y) => x[0] - y[0] || x[1] - y[1]);
  const out = [];
  for (const [a, b] of sorted) {
    const last = out[out.length - 1];
    if (last && a <= last[1]) last[1] = Math.max(last[1], b);
    else out.push([a, b]);
  }
  return out;
}

const CARD_TYPES = new Set(["permission_request", "plan_approval", "question"]);

/**
 * Each call's time in milliseconds, by call id, for the calls that have one:
 * a call still waiting on its result, one that started a background task (its
 * result says only that the task started, so its time would pass for the
 * task's) and one with an unreadable time have none.
 */
function stepTimes(entries) {
  const open = new Map();
  const waits = [];
  const ended = new Map();
  const background = new Set();
  for (const e of entries) {
    if (CARD_TYPES.has(e.entryType)) {
      const at = epochMs(e.timestamp);
      // A question of several parts is one card, opened by its first part.
      if (at != null && !open.has(e.requestId)) open.set(e.requestId, at);
    } else if (e.entryType === "resolved") {
      const from = open.get(e.requestId);
      const to = epochMs(e.timestamp);
      open.delete(e.requestId);
      if (from != null && to != null && to > from) waits.push([from, to]);
    } else if (e.entryType === "tool_result") {
      ended.set(e.callId, epochMs(e.timestamp));
    } else if (e.entryType === "background_task" && e.callId) {
      background.add(e.callId);
    }
  }
  const times = new Map();
  for (const e of entries) {
    if (e.entryType !== "tool_call" || background.has(e.callId)) continue;
    const from = epochMs(e.timestamp);
    const to = ended.get(e.callId);
    if (from == null || to == null || to < from) continue;
    const held = mergedSpans(waits.filter(([a, b]) => a >= from && b <= to));
    times.set(e.callId, to - from - held.reduce((sum, [a, b]) => sum + b - a, 0));
  }
  return times;
}

/**
 * A step's time as the phone writes it: nothing under a second, tenths of a
 * second under a minute (cut, not rounded: 59.96 s must not read "60.0s"),
 * then minutes and seconds, then hours and minutes.
 */
function durationLabel(ms) {
  if (ms == null || ms < 1000) return null;
  const secs = Math.floor(ms / 1000);
  if (secs < 60) return `${secs}.${Math.floor((ms % 1000) / 100)}s`;
  if (secs < 3600) return secs % 60 === 0 ? `${secs / 60}m` : `${Math.floor(secs / 60)}m ${secs % 60}s`;
  const minutes = Math.floor(secs / 60) % 60;
  return minutes === 0 ? `${Math.floor(secs / 3600)}h` : `${Math.floor(secs / 3600)}h ${minutes}m`;
}
