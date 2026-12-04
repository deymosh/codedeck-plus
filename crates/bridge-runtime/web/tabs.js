// The tabs besides sessions: overview, usage, browsers, devices, settings.
// One of the page's plain scripts; index.html says the order they run in.

"use strict";

// --- the other tabs ------------------------------------------------------

function overview(hb) {
  facts($("bridge-facts"), [
    ["Machine", hb.machine || "—"],
    ["Runs as", hb.host || "—"],
    ["Identity", el("span", { class: "mono" }, me?.machine || "—")],
    ["Capabilities", el("span", { class: "chips" }, ...(hb.capabilities || []).map((c) => el("span", { class: "chip" }, c)))],
    ["Workspace", (hb.roots || []).join(", ") || "—"],
    ...((hb.credentials || []).length ? [["Credentials", el("span", { class: "chips" }, ...hb.credentials.map(credentialOf))]] : []),
  ]);

  const direct = hb.direct;
  facts($("direct-facts"), direct ? [
    ["Phones dial", el("span", { class: "mono" }, (direct.endpoints || []).join("\n") || "no address advertised")],
    ["Certificate", el("span", { class: "mono" }, (direct.certSha256 || "—").replace(/(..)(?!$)/g, "$1:"))],
  ] : [["Status", "off"]]);

  $("agents").replaceChildren(...(hb.agents || []).map((agent) => el("div", { class: "agent" },
    el("div", { class: "agent-head" }, el("span", { class: "agent-name" }, agent.displayName), installOf(agent)),
    el("div", { class: "creds" }, ...(agent.credentials || []).map(credentialOf)),
  )));
}

/** How many of `values` there are of each, most first. */
function tally(values) {
  const counts = new Map();
  for (const v of values) if (v) counts.set(v, (counts.get(v) || 0) + 1);
  return [...counts].sort((a, b) => b[1] - a[1]);
}

function usage(hb) {
  const sessions = hb.sessions || [];
  const byAgent = tally(sessions.map((s) => s.agent));
  $("usage-empty").hidden = byAgent.length > 0;
  $("usage-agents").replaceChildren(...byAgent.map(([agent, count]) => {
    const own = sessions.filter((s) => s.agent === agent);
    const running = own.filter((s) => s.state === "running").length;
    const waiting = own.filter((s) => s.state === "waiting_permission" || s.state === "waiting_question").length;
    const lines = own.reduce((sum, s) => sum + (s.lineCount || 0), 0);
    const models = tally(own.map((s) => s.model));
    return el("div", { class: "agent" },
      el("div", { class: "agent-head" }, el("span", { class: "agent-name" }, agentName(agent)), el("span", { class: "dim small" }, `${count} session${count === 1 ? "" : "s"}`)),
      el("dl", { class: "facts small" },
        el("dt", {}, "Now"), el("dd", {}, running || waiting ? [running && `${running} running`, waiting && `${waiting} waiting`].filter(Boolean).join(" · ") : "idle"),
        el("dt", {}, "Transcripts"), el("dd", {}, `${lines.toLocaleString()} lines`),
        ...(models.length ? [el("dt", {}, "Models"), el("dd", {}, el("span", { class: "chips" }, ...models.map(([m, n]) => el("span", { class: "chip" }, n > 1 ? `${m} ×${n}` : m))))] : []),
      ),
    );
  }));

  const measured = sessions.filter((s) => typeof s.contextPercentage === "number")
    .sort((a, b) => b.contextPercentage - a.contextPercentage);
  $("usage-context-empty").hidden = measured.length > 0;
  $("usage-context").replaceChildren(...measured.map((s) => {
    const pct = Math.max(0, Math.min(100, s.contextPercentage));
    const tone = pct >= 90 ? "bad" : pct >= 70 ? "busy" : "";
    const size = s.contextWindow ? ` of ${Math.round(s.contextWindow / 1000)}k` : "";
    // Through the CSSOM: the page's CSP refuses a style attribute.
    const fill = el("div", { class: `meter-fill ${tone}` });
    fill.style.width = `${pct}%`;
    return el("div", { class: "meter" },
      el("div", { class: "meter-head" },
        el("span", { class: "meter-title", title: s.title || s.slug }, s.title || s.slug),
        el("span", { class: "dim small" }, `${agentName(s.agent)} · ${Math.round(pct)}%${size}`)),
      el("div", { class: "meter-track" }, fill),
    );
  }));
}

/** "Firefox on Windows" from a User-Agent, or the string itself. */
function browserName(agent) {
  if (!agent) return "A browser";
  const name = /Edg\//.test(agent) ? "Edge" : /OPR\//.test(agent) ? "Opera" : /Firefox\//.test(agent) ? "Firefox"
    : /Chrome\//.test(agent) ? "Chrome" : /Safari\//.test(agent) ? "Safari" : null;
  const os = /Android/.test(agent) ? "Android" : /iPhone|iPad/.test(agent) ? "iOS" : /Windows/.test(agent) ? "Windows"
    : /Mac OS X/.test(agent) ? "macOS" : /Linux/.test(agent) ? "Linux" : null;
  return name ? (os ? `${name} on ${os}` : name) : agent;
}

let browsersAsked = false;

function renderBrowsers() {
  if (browserList === null || !browsersAsked) {
    browsersAsked = true;
    if (link.ready) link.command({ type: "web-browsers-request" });
    if (browserList === null) return;
  }
  $("browsers").replaceChildren(...browserList.map((b) => {
    const current = b.id === me?.id;
    const out = button("Sign out", async () => {
      if (!confirm(current ? "Sign this browser out?" : `Sign out ${browserName(b.agent)} at ${b.peer}?`)) return;
      if (current) return signOut();
      const answer = await link.command({ type: "web-browser-sign-out", id: b.id });
      $("browsers-error").hidden = answer.accepted;
      $("browsers-error").textContent = "The bridge did not sign it out.";
    }, "quiet danger");
    return el("div", { class: "row" },
      el("div", { class: "row-main" },
        el("div", { class: "row-title" }, browserName(b.agent), current ? el("span", { class: "chip" }, "this browser") : null),
        el("div", { class: "dim small" }, `${b.peer} · signed in ${relative(b.sinceMs)} · seen ${relative(b.lastSeenMs)} · until ${new Date(b.expiresMs).toLocaleDateString()} · by ${b.by.slice(0, 16)}…`)),
      out);
  }));
}

let devicesShown = false;

async function devices() {
  if (devicesShown) return;
  devicesShown = true;
  const { status, body } = await link.page({ type: "devices" });
  if (status !== 200) {
    devicesShown = false;
    return;
  }
  const list = body.devices || [];
  $("no-devices").hidden = list.length > 0;
  const now = Date.now();
  $("devices").replaceChildren(...list.map((d) => {
    const present = d.clients.filter((c) => c.presentUntilMs > now).length;
    const clients = d.clients.length;
    const lapse = Math.max(0, ...d.clients.map((c) => c.expiresAt * 1000));
    return el("div", { class: "row" },
      el("div", { class: "row-main" },
        el("div", { class: "row-title" }, d.label || "A phone", present ? el("span", { class: "state ok" }, "here now") : null),
        el("div", { class: "dim small mono" }, d.npub),
        el("div", { class: "dim small" },
          `Paired ${relative(d.pairedAt)} · ${clients} ${clients === 1 ? "copy of the app" : "copies of the app"}`
          + (lapse ? ` · keys valid until ${new Date(lapse).toLocaleDateString()}` : ""))));
  }));
}

// What each setting is called on the page, and how it is edited.
const SETTINGS = {
  machineName: { label: "Machine name", kind: "text" },
  relays: { label: "Relays", kind: "list", hint: "One per line: wss://, or ws:// only to an .onion address." },
  "direct.endpoints": { label: "Direct link addresses", kind: "list", hint: "Where phones dial the bridge, in order. One per line." },
  transcriptKeepLast: { label: "Transcripts kept", kind: "number", hint: "The newest this many; empty keeps them all." },
};
const FIXED_LABELS = {
  workspaceRoots: "Workspace", torProxyUrl: "Tor proxy", nodePath: "Node", agentHostPath: "Agent host",
  testMode: "Test mode", "direct.listen": "Direct link listens on", "direct.onionListen": "Onion listener",
};
// The form is built once per visit to the tab, so a heartbeat does not wipe
// what is being typed.
let settingsShown = false;

function shownValue(v) {
  if (v === null || v === undefined || v === "") return "—";
  if (Array.isArray(v)) return v.length ? v.join("\n") : "—";
  return String(v);
}

async function settings() {
  if (settingsShown) return;
  settingsShown = true;
  const { status, body } = await link.page({ type: "config" });
  if (status !== 200) {
    settingsShown = false;
    return;
  }
  const fields = body.fields || [];
  const editable = fields.filter((f) => f.editable && SETTINGS[f.key]);
  $("settings-fields").replaceChildren(...editable.map((f) => {
    const spec = SETTINGS[f.key];
    let input;
    if (spec.kind === "list") {
      input = el("textarea", { rows: "3", spellcheck: "false", class: "mono" });
      input.value = (f.value || []).join("\n");
    } else {
      input = el("input", { type: spec.kind === "number" ? "number" : "text", min: "0" });
      input.value = f.value ?? "";
    }
    input.dataset.key = f.key;
    input.dataset.kind = spec.kind;
    if (f.overridden) input.disabled = true;
    const note = f.overridden ? "Set by a flag or an environment variable, which wins over the file." : spec.hint;
    return el("label", { class: "field" }, el("span", { class: "field-label" }, spec.label), input,
      note ? el("span", { class: "dim small" }, note) : null);
  }));
  $("settings-fixed").replaceChildren(...fields.filter((f) => !f.editable).flatMap((f) => [
    el("dt", {}, FIXED_LABELS[f.key] || f.key), el("dd", { class: "mono" }, shownValue(f.value)),
  ]));
}

$("settings-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const set = {};
  for (const input of $("settings-fields").querySelectorAll("[data-key]")) {
    if (input.disabled) continue;
    const { key, kind } = input.dataset;
    if (kind === "list") {
      set[key] = input.value.split("\n").map((line) => line.trim()).filter(Boolean);
    } else if (kind === "number") {
      set[key] = input.value === "" ? null : Number(input.value);
    } else {
      set[key] = input.value.trim();
    }
  }
  const result = $("settings-result");
  const answer = await link.page({ type: "config-set", set });
  if (answer.status === 200) {
    result.className = "small ok";
    result.textContent = "Saved. Restart the bridge to apply it.";
  } else {
    result.className = "small error";
    const body = answer.body || {};
    result.textContent = body.error ? `${SETTINGS[body.key]?.label || body.key}: ${body.error}` : "The bridge did not save it.";
  }
});
