// The signed stream to the bridge, and what the page does with what the
// bridge sends on it: heartbeats, transcripts, answers, acks.
// One of the page's plain scripts; index.html says the order they run in.

"use strict";

// --- the stream ----------------------------------------------------------

/** The signed stream: one WebSocket, every frame signed by the browser's key. */
const link = {
  ws: null,
  pair: null,
  id: null,
  challenge: null,
  seq: 0,
  ready: false,
  stopped: true,
  retry: 1000,
  waiting: new Map(),
  presenceTimer: null,
  // The frames being signed and sent, one after another.
  queue: Promise.resolve(),

  async start(pair) {
    this.pair = pair;
    this.id = await keyId(pair);
    this.stopped = false;
    if (!this.ws) this.connect();
  },

  stop() {
    this.stopped = true;
    clearInterval(this.presenceTimer);
    if (this.ws) this.ws.close();
    this.ws = null;
    this.ready = false;
    status();
  },

  connect() {
    const ws = new WebSocket(`wss://${location.host}/api/stream`);
    this.ws = ws;
    this.ready = false;
    this.seq = 0;
    status();
    ws.onmessage = (event) => this.receive(event.data);
    ws.onclose = () => {
      if (this.ws !== ws) return;
      this.ws = null;
      this.ready = false;
      clearInterval(this.presenceTimer);
      for (const [, w] of this.waiting) w.resolve({ accepted: false, message: "The connection dropped: it may not have arrived." });
      this.waiting.clear();
      status();
      if (this.stopped) return;
      // A closed stream may be a lapsed sign-in: ask before dialling again.
      setTimeout(() => refresh(), this.retry);
      this.retry = Math.min(this.retry * 2, 30000);
    };
  },

  async sign(seq, body) {
    const input = `${SIGNING_CONTEXT}\n${me.machine}\n${this.id}\n${this.challenge}\n${seq}\n${body}`;
    const sig = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, this.pair.privateKey, new TextEncoder().encode(input));
    return b64url(sig);
  },

  async receive(text) {
    let frame;
    try { frame = JSON.parse(text); } catch { return; }
    const [label, ...rest] = frame;
    if (label === "CHALLENGE") {
      this.challenge = rest[0];
      this.ws.send(JSON.stringify(["HELLO", await this.sign(0, "")]));
    } else if (label === "READY") {
      this.ready = true;
      this.retry = 1000;
      status();
      onConnected();
      clearInterval(this.presenceTimer);
      this.presenceTimer = setInterval(() => sendPresence(), PRESENCE_MS);
    } else if (label === "CLOSED") {
      const reason = rest[0];
      if (reason === "expired" || reason === "signed-out" || reason === "bad-signature") {
        this.stop();
        await dropKey();
        refresh();
      }
    } else if (label === "OK" || label === "REPLY") {
      const w = this.waiting.get(rest[0]);
      if (!w) return;
      this.waiting.delete(rest[0]);
      w.resolve(label === "OK" ? { accepted: rest[1], message: rest[2] } : rest[1]);
    } else if (label === "MSG") {
      onMessage(rest[0]);
    }
  },

  /**
   * Send a signed frame; resolves with its answer (`OK` or `REPLY`). Frames
   * are signed and sent one at a time, in `seq` order: signing is async, and
   * a frame whose `seq` does not grow closes the stream.
   */
  send(label, body) {
    const ws = this.ws;
    const turn = this.queue.then(async () => {
      if (!this.ready || this.ws !== ws) return label === "CMD" ? { accepted: false, message: "Not connected." } : { status: 0, body: {} };
      const seq = ++this.seq;
      const sig = await this.sign(seq, body);
      if (this.ws !== ws) return label === "CMD" ? { accepted: false, message: "Not connected." } : { status: 0, body: {} };
      const answer = new Promise((resolve) => this.waiting.set(seq, { resolve }));
      ws.send(JSON.stringify([label, seq, body, sig]));
      return { answer };
    });
    this.queue = turn.catch(() => {});
    return turn.then((r) => (r && r.answer ? r.answer : r));
  },

  /** A command, as the phone would send it. */
  command(msg) {
    return this.send("CMD", JSON.stringify({ v: PROTOCOL_VERSION, ...msg }));
  },

  /** A page request: `{status, body}`. */
  page(request) {
    return this.send("PAGE", JSON.stringify(request));
  },
};

function status() {
  const live = link.ready;
  $("link").className = `state ${live ? "ok" : "busy"}`;
  $("link").textContent = live ? "live" : "connecting";
}

// --- what the bridge sends ----------------------------------------------

let heartbeat = null;
let heartbeatRev = 0;
const transcripts = new Map();
let selected = null;
let browserList = null;

function transcript(sessionId) {
  let t = transcripts.get(sessionId);
  if (!t) {
    t = { entries: new Map(), live: new Map(), syncId: null, acks: [], ackTimer: null, sent: [] };
    transcripts.set(sessionId, t);
  }
  return t;
}

function onConnected() {
  // A revert whose answer the dropped connection lost is not waited for:
  // its entry, if it worked, comes with the transcript's sync.
  revertPending = null;
  // A creation whose answer the dropped connection lost is not waited for.
  if (pendingCreate) {
    pendingCreate = null;
    forkDraft = null;
    renderNewSession();
  }
  sendPresence();
  if (selected) syncSession(selected);
  if (currentTab() === "browsers") link.command({ type: "web-browsers-request" });
}

function onMessage(msg) {
  switch (msg.type) {
    case "sessions":
      if (msg.rev != null && msg.rev <= heartbeatRev) return;
      if (msg.rev != null) heartbeatRev = msg.rev;
      heartbeat = msg;
      for (const id of msg.removedSessions || []) transcripts.delete(id);
      render();
      return;
    case "output": {
      if (!transcripts.has(msg.sessionId)) return;
      const t = transcript(msg.sessionId);
      msg.entries.forEach((entry, i) => t.entries.set(msg.seq + i, entry));
      for (const entry of msg.entries) {
        if (entry.part) t.live.delete(entry.part);
        if (entry.entryType === "turn_complete") t.live.clear();
      }
      if (msg.sessionId === selected) redrawTranscript();
      return;
    }
    case "partial": {
      if (msg.sessionId !== selected) return;
      const t = transcript(msg.sessionId);
      const row = t.live.get(msg.key);
      if (msg.offset === 0) t.live.set(msg.key, { entryType: msg.entryType, text: msg.text, subagent: msg.subagent });
      else if (row && !row.broken && row.text.length === msg.offset) row.text += msg.text;
      else if (row) row.broken = true;
      drawLive();
      return;
    }
    case "sync-begin":
      transcript(msg.sessionId).syncId = msg.syncId;
      return;
    case "sync-chunk": {
      const t = transcript(msg.sessionId);
      for (const { seq, entry } of msg.entries) t.entries.set(seq, entry);
      // Acks for chunks that arrive together go out as one command — each
      // under the sync its chunks came in.
      if (t.ackSync !== msg.syncId) flushAcks(t);
      t.ackSync = msg.syncId;
      t.acks.push(msg.range);
      clearTimeout(t.ackTimer);
      t.ackTimer = setTimeout(() => flushAcks(t), 50);
      if (msg.sessionId === selected) redrawTranscript();
      return;
    }
    case "session-pending":
      // The answer to this page's own create-session (replies go to the
      // asking browser alone): the id the session will have.
      if (pendingCreate === "?") pendingCreate = msg.pendingId;
      return;
    case "session-ready":
      if (pendingCreate === msg.pendingId) {
        pendingCreate = null;
        location.hash = `#sessions/${msg.session.id}`;
        // A fork opens with its prompt back in the composer, to be edited.
        if (forkDraft != null) {
          $("toast").hidden = true;
          $("input").value = forkDraft;
          forkDraft = null;
          $("input").focus();
        }
      }
      return;
    case "session-failed":
      if (pendingCreate === msg.pendingId) {
        pendingCreate = null;
        notify(`The ${forkDraft != null ? "fork" : "session"} did not start: ${msg.reason || "the agent failed"}.`);
        forkDraft = null;
        renderNewSession();
      }
      return;
    case "revert-ack":
      if (revertPending?.sessionId !== msg.sessionId || revertPending?.seq !== msg.seq) return;
      revertPending = null;
      $("toast").hidden = true;
      if (!msg.success) notify(/^Could not/.test(msg.error || "") ? msg.error : `Could not revert: ${msg.error || "the agent refused"}`);
      if (msg.sessionId === selected) redrawTranscript();
      return;
    case "input-ack":
      fileAnswered(msg.inputId, null);
      return;
    case "input-failed":
      if (fileAnswered(msg.inputId, msg)) return;
      notify(msg.detail || (msg.reason === "no-session" ? "The bridge knows no such session." : "The session is not running."));
      return;
    case "option-confirmed": {
      const s = (heartbeat?.sessions || []).find((x) => x.id === msg.sessionId);
      if (s) s[msg.option] = msg.value;
      if (msg.sessionId === selected) renderSessionHead();
      return;
    }
    case "web-browsers":
      browserList = msg.browsers;
      if (currentTab() === "browsers") renderBrowsers();
      return;
    default:
  }
}

function flushAcks(t) {
  clearTimeout(t.ackTimer);
  const ranges = t.acks.splice(0);
  if (ranges.length) link.command({ type: "sync-ack", syncId: t.ackSync, ranges });
}

let toastTimer = null;
function notify(text) {
  $("toast").textContent = text;
  $("toast").hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { $("toast").hidden = true; }, 6000);
}

function sendPresence() {
  link.command({ type: "presence", away: document.hidden, watching: document.hidden ? null : selected });
}
document.addEventListener("visibilitychange", () => { if (link.ready) sendPresence(); });

/** The seqs a transcript holds, as `[first, last]` runs. */
function haveRanges(t) {
  const seqs = [...t.entries.keys()].sort((a, b) => a - b);
  const ranges = [];
  for (const s of seqs) {
    const last = ranges[ranges.length - 1];
    if (last && s === last[1] + 1) last[1] = s;
    else ranges.push([s, s]);
  }
  return ranges;
}

function syncSession(sessionId) {
  link.command({ type: "sync-request", sessionId, haveRanges: haveRanges(transcript(sessionId)) });
}
