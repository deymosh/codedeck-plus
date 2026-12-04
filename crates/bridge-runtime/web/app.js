// The bridge's web page: a client that drives the bridge's sessions, signed
// in by a paired phone. Plain DOM, no dependencies: everything it loads is
// served by the bridge itself (its CSP allows nothing else). Text from the
// bridge — transcripts above all, which hold whatever a tool read — is always
// set as text, never as HTML.
//
// The browser holds a key of its own: a WebCrypto ECDSA P-256 key made at
// sign-in, whose private half cannot be exported. Every frame it sends on
// its stream is signed with it (protocol::web is the spec), so the cookie
// alone is worth nothing to whoever copies it.
//
// The page is several plain scripts sharing one global scope; index.html
// loads them in order, and this one runs last: it draws the frame from the
// latest heartbeat and starts the page.
"use strict";

// --- the frame -----------------------------------------------------------

function relative(iso) {
  const at = typeof iso === "number" ? iso : Date.parse(iso);
  if (!Number.isFinite(at)) return "";
  const s = Math.round((Date.now() - at) / 1000);
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return new Date(at).toLocaleDateString();
}

// A session's state as the heartbeat names it, as a word and a colour.
const STATES = {
  idle: ["idle", "ok"],
  running: ["running", "busy"],
  waiting_permission: ["waiting for a permission", "busy"],
  waiting_question: ["waiting for an answer", "busy"],
  offline: ["offline", ""],
};

function stateOf(session) {
  const [label, tone] = STATES[session.state || "idle"] ?? [session.state, ""];
  return el("span", { class: `state ${tone}` }, label);
}

function installOf(agent) {
  const install = agent.install || {};
  switch (install.state) {
    case "ready": return el("span", { class: "state ok" }, "ready");
    case "installing": return el("span", { class: "state busy" }, "installing");
    case "failed": return el("span", { class: "state bad", title: install.reason || "" }, "install failed");
    case "not_installed": return el("span", { class: "state" }, "not installed");
    default: return el("span", { class: "state" }, install.state || "unknown");
  }
}

function credentialOf(c) {
  const tone = c.present ? (c.valid === false ? "bad" : "ok") : "";
  const what = c.present ? (c.valid === false ? "invalid" : c.fromEnv ? "set (environment)" : "set") : "not set";
  return el("span", { class: `state ${tone}` }, `${c.label}: ${what}`);
}

function facts(target, rows) {
  target.replaceChildren(...rows.flatMap(([k, v]) => [el("dt", {}, k), el("dd", {}, v)]));
}

/** The open tab, and for `sessions` the session in it. */
function route() {
  const [tab, id] = location.hash.slice(1).split("/");
  let session = null;
  try { session = id ? decodeURIComponent(id) : null; } catch { session = null; }
  return { tab: tabs.includes(tab) ? tab : "sessions", id: session };
}
const currentTab = () => route().tab;
const agentName = (id) => (heartbeat?.agents || []).find((a) => a.id === id)?.displayName || id;

/** The frame and the open tab, from the latest heartbeat. */
function render() {
  if ($("dashboard").hidden) return;
  const hb = heartbeat || {};
  $("machine").textContent = hb.machine || "";
  document.title = `${hb.machine || "Bridge"} · CodeDeck+`;
  const { tab, id } = route();
  for (const tabLink of document.querySelectorAll("[data-tab]")) tabLink.classList.toggle("on", tabLink.dataset.tab === tab);
  for (const pane of document.querySelectorAll("[data-pane]")) pane.hidden = pane.dataset.pane !== tab;
  $("dashboard").classList.toggle("wide", tab === "sessions");
  if (me?.by) {
    const lapse = me.lapses ? ` Stays signed in until ${new Date(me.lapses).toLocaleDateString()} while used.` : "";
    $("signed-in-as").textContent = `Signed in by ${me.by.slice(0, 16)}… ${relative(me.since)}.${lapse}`;
  }
  const watching = tab === "sessions" ? id : null;
  if (watching !== selected) {
    selected = watching;
    // A file chosen for one session is never sent to the next one opened.
    if (!sending && attached) {
      attached = null;
      drawAttachment();
    }
    if (link.ready) sendPresence();
    if (selected) {
      transcript(selected);
      if (link.ready) syncSession(selected);
    }
    transcriptKey = null;
  }
  if (!heartbeat) return;
  if (tab === "sessions") sessionsPane();
  else if (tab === "usage") usage(hb);
  else if (tab === "browsers") renderBrowsers();
  else if (tab === "devices") devices();
  else if (tab === "settings") settings();
  else overview(hb);
}

window.addEventListener("hashchange", () => {
  settingsShown = false;
  devicesShown = false;
  browsersAsked = false;
  render();
});

$("start").addEventListener("click", start);
$("sign-out").addEventListener("click", () => signOut());
refresh();
