// The browser's key and its sign-in: the key made and kept in IndexedDB,
// the code the phone approves, the bridge's answer.
// One of the page's plain scripts; index.html says the order they run in.

"use strict";

// --- the browser's key ---------------------------------------------------

const b64url = (bytes) => btoa(String.fromCharCode(...new Uint8Array(bytes))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
const hex = (bytes) => [...new Uint8Array(bytes)].map((b) => b.toString(16).padStart(2, "0")).join("");

function keyStore(mode, fn) {
  return new Promise((resolve, reject) => {
    const open = indexedDB.open("codedeck", 1);
    open.onupgradeneeded = () => open.result.createObjectStore("keys");
    open.onerror = () => reject(open.error);
    open.onsuccess = () => {
      const tx = open.result.transaction("keys", mode);
      const request = fn(tx.objectStore("keys"));
      tx.oncomplete = () => resolve(request && request.result);
      tx.onerror = () => reject(tx.error);
    };
  });
}

/** The key pair this browser signed in with, or null. */
const loadKey = () => keyStore("readonly", (s) => s.get("pair")).catch(() => null);
const dropKey = () => keyStore("readwrite", (s) => s.delete("pair")).catch(() => {});

/** A fresh key for a new sign-in: its private half can sign, never leave. */
async function newKey() {
  const pair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, false, ["sign", "verify"]);
  await keyStore("readwrite", (s) => s.put(pair, "pair"));
  return pair;
}

async function keyId(pair) {
  const raw = await crypto.subtle.exportKey("raw", pair.publicKey);
  return hex(await crypto.subtle.digest("SHA-256", raw)).slice(0, 16);
}

// --- sign-in -------------------------------------------------------------

async function refresh() {
  try {
    me = (await api("/api/me")).body;
  } catch {
    schedule(refresh, 3000);
    return;
  }
  if (me.state === "signed-in") return signedIn();
  if (me.state === "pending") return pending(me);
  link.stop();
  show("signed-out");
}

async function start() {
  $("start-error").hidden = true;
  let raw;
  try {
    const pair = await newKey();
    raw = b64url(await crypto.subtle.exportKey("raw", pair.publicKey));
  } catch {
    $("start-error").textContent = "This browser cannot make a signing key here (it needs WebCrypto and IndexedDB on this page).";
    $("start-error").hidden = false;
    return;
  }
  const { status, body } = await api("/api/sign-in", "POST", { key: raw });
  if (status === 429) {
    $("start-error").textContent = "Too many sign-in attempts from here. Wait a minute and try again.";
    $("start-error").hidden = false;
    return;
  }
  if (status !== 200) {
    $("start-error").textContent = "The bridge did not start a sign-in.";
    $("start-error").hidden = false;
    return;
  }
  pending(body);
}

function pending(state) {
  show("pending");
  if ($("code").textContent !== state.code) {
    $("code").textContent = state.code;
    $("qr").src = "/api/sign-in/qr.svg?code=" + encodeURIComponent(state.code);
  }
  expiresAt = Date.now() + state.expiresInMs;
  tickExpiry();
  // Waiting for the phone: ask again until the browser is in or the code lapses.
  schedule(refresh, 2000);
}

function tickExpiry() {
  const left = Math.max(0, Math.round((expiresAt - Date.now()) / 1000));
  $("expires").textContent = left > 0 ? `The code works for ${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")} more.` : "The code lapsed.";
  if (left === 0) show("signed-out");
}
setInterval(() => { if (!$("pending").hidden) tickExpiry(); }, 1000);

/** Signed in: the key this browser holds must be the one the bridge let in. */
async function signedIn() {
  const pair = await loadKey();
  if (!pair || (await keyId(pair)) !== me.id) {
    // The key is gone (site data cleared) or another: this sign-in can sign
    // nothing, so it ends here and a new one starts.
    await signOut();
    return;
  }
  show("dashboard");
  render();
  link.start(pair);
}

async function signOut() {
  link.stop();
  await api("/api/sign-out", "POST").catch(() => {});
  await dropKey();
  me = null;
  show("signed-out");
}
