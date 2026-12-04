// The page's groundwork: the protocol constants, its views and tabs, and
// the DOM and fetch helpers the page's other scripts build on.
// One of the page's plain scripts; index.html says the order they run in.

"use strict";


const PROTOCOL_VERSION = 12;
const SIGNING_CONTEXT = "codedeck-web-v1";
// The page renews its presence (a signed frame) this often: it keeps the
// stream from going idle and the browser's sign-in from lapsing while open.
const PRESENCE_MS = 5 * 60 * 1000;

const views = ["loading", "signed-out", "pending", "dashboard"];
const tabs = ["sessions", "overview", "usage", "browsers", "devices", "settings"];
let pollTimer = null;
let expiresAt = 0;
let me = null;

const $ = (id) => document.getElementById(id);

function show(view) {
  for (const v of views) $(v).hidden = v !== view;
  $("sign-out").hidden = view !== "dashboard";
  $("link").hidden = view !== "dashboard";
}

async function api(path, method = "GET", payload = {}) {
  const response = await fetch(path, {
    method,
    credentials: "same-origin",
    headers: method === "POST" ? { "Content-Type": "application/json" } : {},
    body: method === "POST" ? JSON.stringify(payload) : undefined,
  });
  const body = await response.json().catch(() => ({}));
  return { status: response.status, body };
}

function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v == null || v === false) continue;
    if (k === "class") node.className = v;
    else node.setAttribute(k, v === true ? "" : v);
  }
  for (const child of children.flat()) {
    if (child == null || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

function button(label, onClick, cls = "quiet") {
  const b = el("button", { class: cls, type: "button" }, label);
  b.addEventListener("click", onClick);
  return b;
}

function schedule(fn, ms) {
  clearTimeout(pollTimer);
  pollTimer = setTimeout(fn, ms);
}
