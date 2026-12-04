// The page's scripts load as index.html orders them: plain scripts sharing
// one global scope, so a statement that runs at load may use only what an
// earlier script defined, and no two scripts may declare the same name.
// Each runs here in that order against a stand-in DOM; the page starts by
// asking the bridge who it is, which only the last script does. Run by
// `node --test` from the ignored test in crates/bridge-runtime/tests/web_page.rs
// (`./codedeck e2e`, CI).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const read = (name) => readFileSync(new URL(`./${name}`, import.meta.url), "utf8");

/** Whatever the page reaches for at load: every property and call answers
 *  with another stand-in, and none of them is a promise. */
function standIn() {
  const target = function () {};
  const proxy = new Proxy(target, {
    get: (t, key) => (key === "then" || typeof key === "symbol" ? undefined : key in t ? t[key] : proxy),
    set: (t, key, value) => {
      t[key] = value;
      return true;
    },
    apply: () => proxy,
    construct: () => proxy,
  });
  return proxy;
}

const html = read("index.html");

/** The page's scripts, in index.html's order. Each must be deferred: one that
 *  is not runs in <head>, before the elements it reaches for exist. */
function pageScripts() {
  return [...html.matchAll(/<script\b[^>]*>/g)].map(([tag]) => {
    const src = tag.match(/\bsrc="\/([\w.-]+)"/);
    assert.ok(src, `${tag} names no script of the page's own`);
    assert.match(tag, /\bdefer\b/, `${tag} is not deferred`);
    return src[1];
  });
}

test("the page's scripts run in index.html's order and start the page last", () => {
  const scripts = pageScripts();
  assert.ok(scripts.length > 0);
  assert.equal(scripts.at(-1), "app.js");

  const fetched = [];
  const page = vm.createContext({
    document: standIn(),
    window: standIn(),
    setInterval: () => 0,
    setTimeout: () => 0,
    clearInterval: () => {},
    clearTimeout: () => {},
    // The bridge never answers: the page stops at its first question.
    fetch: (path) => {
      fetched.push(path);
      return new Promise(() => {});
    },
  });
  for (const name of scripts) {
    assert.deepEqual(fetched, [], `${name} ran after the page had started`);
    vm.runInContext(read(name), page, { filename: name });
  }
  assert.deepEqual(fetched, ["/api/me"]);
});

// A `let` or `const` declared twice stops the second script, which the test
// above catches; a function declared twice does not: the later one silently
// replaces the earlier for every script.
test("no two of the page's scripts declare the same function", () => {
  const scripts = pageScripts();
  const owner = new Map();
  for (const name of scripts) {
    for (const [, fn] of read(name).matchAll(/^(?:async\s+)?function\s*\*?\s*([\w$]+)/gm)) {
      assert.ok(!owner.has(fn), `${fn} is declared in ${owner.get(fn)} and ${name}`);
      owner.set(fn, name);
    }
  }
  assert.ok(owner.has("refresh"));
});

// The stand-in DOM above answers any id; the page's would answer null.
test("every element the scripts look up by id is in index.html", () => {
  const ids = new Set([...html.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));
  const wanted = new Set();
  for (const name of pageScripts()) {
    const code = read(name);
    for (const [, id] of code.matchAll(/\$\("([^"]+)"\)/g)) wanted.add(id);
    const views = code.match(/^const views = \[([^\]]*)\]/m);
    if (views) for (const [, id] of views[1].matchAll(/"([^"]+)"/g)) wanted.add(id);
  }
  assert.ok(wanted.has("dashboard") && wanted.size > 20, [...wanted].join(" "));
  const missing = [...wanted].filter((id) => !ids.has(id));
  assert.deepEqual(missing, []);
});
