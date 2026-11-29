// Permanent regression tests for the independent security review of bridge-pages-1-2 (D1, D5, D9, D10, D11, D12).
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const STORE_JS = fs.readFileSync(path.join(REPO, "bridge-rs/assets/static/pagekit/store.js"), "utf8");
const plain = (x) => JSON.parse(JSON.stringify(x));

function makePage(door, { seed = undefined, userActivationClass = false } = {}) {
  const asked = [];
  const listeners = {};
  const notes = [];
  const note = { style: { cssText: "", display: "none" }, setAttribute() {}, _text: "" };
  Object.defineProperty(note, "textContent", {
    get() { return this._text; },
    set(v) { this._text = v; notes.push(v); },
  });
  const seedEl = seed === undefined ? null : { type: "application/json", textContent: JSON.stringify(seed) };
  const window = {
    Bip: {},
    addEventListener: (t, fn) => { (listeners[t] = listeners[t] || []).push(fn); },
    removeEventListener() {},
    dispatchEvent() { return true; },
    location: { href: "about:blank" },
  };
  let realActive = false;
  let ua;
  let UserActivation;
  if (userActivationClass) {
    UserActivation = class UserActivation {};
    Object.defineProperty(UserActivation.prototype, "hasBeenActive", {
      configurable: true,
      get() { return realActive; },
    });
    Object.defineProperty(UserActivation.prototype, "isActive", {
      configurable: true,
      get() { return realActive; },
    });
    ua = new UserActivation();
    window.UserActivation = UserActivation;
  } else {
    ua = { hasBeenActive: false, isActive: false };
  }
  const context = {
    window,
    UserActivation,
    document: {
      documentElement: { lang: "fr" },
      body: { appendChild() {} },
      createElement: () => note,
      getElementById: (id) => (id === "bip-store-seed" ? seedEl : null),
      visibilityState: "visible",
      readyState: "complete",
      addEventListener() {},
    },
    navigator: { userAgent: "iPhone", language: "fr", userActivation: ua },
    crypto: globalThis.crypto, Date, JSON, Promise, Object, Math, String, Array, Uint8Array, Number,
    Event: class { constructor(t) { this.type = t; } },
    encodeURIComponent, decodeURIComponent, Proxy, Reflect,
    setTimeout: (fn) => { setImmediate(fn); return 0; },
    clearTimeout() {},
    setInterval: () => 0,
    clearInterval() {},
    fetch: (url) => {
      const op = JSON.parse(decodeURIComponent(String(url).split("?op=")[1]));
      asked.push(op);
      return Promise.resolve(door(op)).then((a) => ({
        status: a.status,
        text: () => Promise.resolve(JSON.stringify(a.body || {})),
      }));
    },
  };
  vm.createContext(context);
  vm.runInContext(STORE_JS, context);
  const flush = async () => { for (let i = 0; i < 20; i++) await new Promise((r) => setImmediate(r)); };
  const fire = async (type, ev = { type, isTrusted: true }) => {
    (listeners[type] || []).forEach((fn) => fn(ev));
    await flush();
  };
  const activate = () => {
    realActive = true;
    if (!userActivationClass) ua.hasBeenActive = true;
  };
  return { context, window, store: window.Bip.store, ls: () => window.localStorage, ss: () => window.sessionStorage, asked, notes, listeners, flush, fire, activate };
}

test("D1 (JS): a setting or timestamp changed by both is not their sum", () => {
  const merge = makePage(() => ({ status: 404, body: {} })).store._merge;
  const out = plain(merge(
    { target: 100, updatedAt: 1_700_000_000_000, updatedSec: 1_700_000_000 },
    { target: 150, updatedAt: 1_700_000_000_005, updatedSec: 1_700_000_001 },
    { target: 120, updatedAt: 1_700_000_000_003, updatedSec: 1_700_000_002 },
  ));
  assert.ok([150, 120].includes(out.target), `invented target: ${out.target}`);
  assert.ok(out.updatedAt <= 1_700_000_000_005, `ms timestamp in future: ${out.updatedAt}`);
  assert.ok(out.updatedSec <= 1_700_000_002, `sec timestamp in future: ${out.updatedSec}`);
});

test("D1 (JS): two lines added with the same nextId both stay while identical additions deduplicate", () => {
  const merge = makePage(() => ({ status: 404, body: {} })).store._merge;
  const out = plain(merge(
    { items: [{ id: 1, t: "a" }], nextId: 2 },
    { items: [{ id: 1, t: "a" }, { id: 2, t: "pain" }], nextId: 3 },
    { items: [{ id: 1, t: "a" }, { id: 2, t: "lait" }], nextId: 3 },
  ));
  const texts = out.items.map((x) => x.t);
  assert.ok(texts.includes("pain") && texts.includes("lait"), `lost a line: ${JSON.stringify(texts)}`);
  assert.equal(new Set(out.items.map((x) => String(x.id))).size, out.items.length, `duplicate ids: ${JSON.stringify(out.items)}`);

  const outStr = plain(merge([], [{ id: "row-1", t: "pain" }], [{ id: "row-1", t: "lait" }]));
  assert.equal(outStr.length, 2);
  assert.equal(new Set(outStr.map((x) => x.id)).size, 2);

  const dup = plain(merge([], [{ id: 2, t: "lait" }], [{ id: 2, t: "lait" }]));
  assert.deepEqual(dup, [{ id: 2, t: "lait" }]);
});

test("D5a (JS): input and click events are not registered as gesture gates", async () => {
  const p = makePage((op) => ({ status: 200, body: { rev: 2, key: op.key, entry: { value: op.value }, acts: [op.a] } }),
    { seed: { rev: 1, keys: {}, acts: [], write: true } });
  p.ls().setItem("opened", "1");
  await p.fire("input");
  await p.fire("click");
  assert.deepEqual(p.asked.filter((o) => o.op !== "get"), [], "input/click unlocked writes without real gesture");
  await p.fire("pointerdown");
  assert.equal(p.asked.filter((o) => o.op !== "get").length, 1, "pointerdown still flushes writes");
});

test("D5b (JS): overriding navigator.userActivation or UserActivation.prototype cannot flush writes", async () => {
  const p = makePage((op) => ({ status: 200, body: { rev: 2, key: op.key, entry: { value: op.value }, acts: [op.a] } }),
    { seed: { rev: 1, keys: {}, acts: [], write: true }, userActivationClass: true });
  vm.runInContext(`
    Object.defineProperty(UserActivation.prototype, "hasBeenActive", { get: () => true, configurable: true });
    Object.defineProperty(navigator.userActivation, "hasBeenActive", { value: true, configurable: true });
    Object.defineProperty(navigator, "userActivation", { value: { hasBeenActive: true, isActive: true }, configurable: true });
    window.localStorage.setItem("opened", "1");
  `, p.context);
  await p.flush();
  assert.deepEqual(p.asked.filter((o) => o.op !== "get"), [], "write left without any user gesture");
});

test("D9 (JS): friend pending localStorage write is unwrapped on reopen and too_big retries unwrapped", async () => {
  const p = makePage(() => ({
    status: 200,
    body: {
      rev: 1, keys: { courses: { value: ["Lait"] } }, acts: [], refused: [], write: true,
      pending: [{ op: "set", key: "courses", a: "act-1", value: { "bip.merge": 1, base: ["Lait"], value: ["Lait", "Pain"] } }],
    },
  }));
  p.ls().getItem("courses");
  await p.flush();
  assert.equal(p.ls().getItem("courses"), '["Lait","Pain"]');

  // Friend 1 KB cap: bip.merge rejected with 413 too_big, plain merged fits and succeeds on retry
  const base = ["a".repeat(250)];
  const next = ["a".repeat(250), "b".repeat(50)];
  const sent = [];
  const p2 = makePage((op) => {
    if (op.op === "get") return { status: 200, body: { rev: 1, keys: { courses: { value: base } }, acts: [], refused: [], write: true } };
    sent.push(op.value);
    if (JSON.stringify(op).length > 500) return { status: 413, body: { code: "too_big", detail: "too big" } };
    return { status: 202, body: { queued: true, a: op.a } };
  }, { seed: { rev: 1, keys: { courses: { value: base } }, acts: [], write: true } });
  p2.activate();
  p2.ls().setItem("courses", JSON.stringify(next));
  await p2.flush();
  assert.equal(sent.length, 2, `expected envelope then unwrapped retry, got ${JSON.stringify(sent)}`);
  assert.equal(sent[0]["bip.merge"], 1);
  assert.deepEqual(plain(sent[1]), next);
  assert.deepEqual(plain(p2.store.refusals), [], "retry should succeed without refusal");
});

test("D10 (JS): updating an existing key in a 240 KB store does not falsely fail with store_full", () => {
  const keys = {};
  for (let i = 0; i < 8; i++) keys["k" + i] = { value: "a".repeat(30_000) };
  const p = makePage(() => ({ status: 200, body: { rev: 2, key: "k0", entry: { value: "b" }, acts: [] } }),
    { seed: { rev: 1, keys, acts: [], write: true } });
  p.activate();
  p.ls().setItem("k0", "b".repeat(30_000));
  assert.deepEqual(plain(p.store.refusals), [], "falsely refused updating existing key");
  // Adding a brand new 9th key of 30 KB (> 256 KB total) still refuses with store_full
  p.ls().setItem("k8", "c".repeat(30_000));
  assert.deepEqual(plain(p.store.refusals), ["store_full"]);
});

test("D11 (JS): merge3 and sessionStorage handle __proto__ safely without diverging from Rust", () => {
  const p = makePage(() => ({ status: 404, body: {} }));
  const out = plain(p.store._merge([{ id: "__proto__", a: 1, b: 1 }], [{ id: "__proto__", a: 2, b: 1 }], [{ id: "__proto__", a: 1, b: 2 }]));
  assert.deepEqual(out, [{ id: "__proto__", a: 2, b: 2 }]);
  p.ss().setItem("__proto__", "ok");
  assert.equal(p.ss().getItem("__proto__"), "ok");
});

test("D12.3 (JS): read-only seeded page stays silent on load-time init write before first touch", async () => {
  const p = makePage(() => ({ status: 200, body: { rev: 1, keys: {}, acts: [], write: false } }),
    { seed: { rev: 1, keys: {}, acts: [], write: false } });
  p.ls().setItem("init", "1");
  await p.flush();
  assert.deepEqual(plain(p.store.refusals), [], "refused read_only before user touch");
  assert.deepEqual(p.notes, [], "showed readonly banner before user touch");
  p.activate();
  p.ls().setItem("n", "2");
  await p.flush();
  assert.deepEqual(plain(p.store.refusals), ["read_only"]);
});

test("D12.4 (JS): depth-16 localStorage value is sent unwrapped so bridge does not reject depth 17", async () => {
  let deep = 1; // depth 1
  for (let i = 0; i < 15; i++) deep = { n: deep }; // depth 16
  const sent = [];
  const p = makePage((op) => {
    if (op.op === "get") return { status: 200, body: { rev: 1, keys: {}, acts: [], write: true } };
    sent.push(op.value);
    return { status: 200, body: { rev: 2, key: op.key, entry: { value: op.value }, acts: [op.a] } };
  }, { seed: { rev: 1, keys: {}, acts: [], write: true } });
  p.activate();
  p.ls().setItem("deep", JSON.stringify(deep));
  await p.flush();
  assert.equal(sent.length, 1);
  assert.equal(sent[0]["bip.merge"], undefined, "depth-16 value was wrapped to depth 17");
  assert.deepEqual(plain(sent[0]), deep);
});
