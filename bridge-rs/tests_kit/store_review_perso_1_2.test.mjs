// Red tests of the personal account's independent review of bridge-pages-1-2 (30/11): `node --test` (Mac).
// STORE_JS=<path> runs them against another store.js (e.g. the one before 02eed4a4e, to see a regression).
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const STORE_JS = fs.readFileSync(process.env.STORE_JS || path.join(REPO, "bridge-rs/assets/static/pagekit/store.js"), "utf8");

// The least of a page for store.js's fields: inputs parsed one by one, no seed (the page's store comes by the door).
function page(door) {
  const docListeners = {}, observers = [], els = [];
  class Element {
    constructor(attrs) {
      this.nodeType = 1; this.tagName = "INPUT"; this._attrs = { ...attrs };
      this.id = attrs.id || ""; this.name = attrs.name || ""; this.type = attrs.type || "text";
      this.defaultValue = attrs.value ?? ""; this.value = this.defaultValue; this.disabled = false; this.readOnly = false;
      this.labels = []; this.events = [];
    }
    getAttribute(k) { return k in this._attrs ? String(this._attrs[k]) : null; }
    matches(sel) { return sel.split(",").some((s) => s.trim().toUpperCase() === this.tagName); }
    querySelectorAll() { return []; }
    contains(o) { return o === this; }
    dispatchEvent(ev) {
      this.events.push(ev.type);
      (docListeners[ev.type] || []).forEach((fn) => fn({ type: ev.type, target: this, isTrusted: false }));
      return true;
    }
  }
  class MutationObserver {
    constructor(cb) { this.cb = cb; observers.push(this); }
    observe() { this.on = true; }
    takeRecords() { return []; }
    disconnect() { this.on = false; }
  }
  const doc = {
    documentElement: { lang: "fr" }, activeElement: null, visibilityState: "visible", readyState: "loading",
    body: { nodeType: 1, firstElementChild: true, matches: () => false, querySelectorAll: () => els.slice(), appendChild() {} },
    getElementById: () => null,
    querySelector: (sel) => (sel === 'meta[name="bip-fields"][content="controls"]' ? { tagName: "META" } : null),
    querySelectorAll: (sel) => (sel === "input[type=radio]" ? els.filter((e) => e.type === "radio") : els.slice()),
    addEventListener: (t, fn) => { (docListeners[t] = docListeners[t] || []).push(fn); },
    createElement: () => ({ style: {}, setAttribute() {} }),
  };
  const window = { Bip: {}, Element, addEventListener() {}, removeEventListener() {}, dispatchEvent() { return true; } };
  const context = {
    window, document: doc, Element, MutationObserver, WeakSet,
    navigator: { userAgent: "iPhone", language: "fr", userActivation: { hasBeenActive: true, isActive: true } },
    crypto: globalThis.crypto, Date, JSON, Promise, Object, Math, String, Array, Uint8Array, Number, Proxy, Reflect,
    Event: class { constructor(t) { this.type = t; } }, encodeURIComponent, decodeURIComponent,
    setTimeout: (fn) => { setImmediate(fn); return 0; }, clearTimeout() {}, setInterval: () => 0, clearInterval() {},
    fetch: (url) => {
      const op = JSON.parse(decodeURIComponent(String(url).split("?op=")[1]));
      return Promise.resolve(door(op)).then((a) => ({ status: a.status, text: () => Promise.resolve(JSON.stringify(a.body || {})) }));
    },
  };
  vm.createContext(context);
  vm.runInContext(STORE_JS, context);
  const flush = async () => { for (let i = 0; i < 30; i++) await new Promise((r) => setImmediate(r)); };
  const parse = (attrs) => {
    const el = new Element(attrs);
    els.push(el);
    observers.forEach((o) => o.on && o.cb([{ addedNodes: [el] }]));
    return el;
  };
  const loaded = () => { doc.readyState = "complete"; (docListeners.DOMContentLoaded || []).forEach((fn) => fn({})); };
  return { parse, loaded, flush, store: window.Bip.store };
}

const hashOf = (text) => {
  let h1 = 0x811c9dc5, h2 = 0x01000193;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 16777619) >>> 0;
    h2 = Math.imul(h2 + c, 2246822519) >>> 0;
  }
  return h1.toString(36) + h2.toString(36);
};

// P4 (reprise n° 5, 02eed4a4e): `restore` now skips a field marked `u` (« the person changed it »), but `u` is set by
// ANY input/change event, the page's own `dispatchEvent(new Event("input"))` at load included (the usual way to draw a
// slider's first value). A page opened without the store in it (a friend's page too big to carry it: read_shares.rs
// SEALED_ITEM_MAX) then never shows what was kept. Before 02eed4a4e it did.
test("P4 (JS): a page's own input event at load doesn't stop the kept value from coming back", async () => {
  const key = "bip.f." + hashOf("#vol");
  const door = (op) => op.op === "get"
    ? { status: 200, body: { rev: 3, keys: { [key]: { value: { f: "#vol", v: "8" } } }, acts: [], refused: [], write: true } }
    : { status: 200, body: { rev: 4, key: op.key, entry: { value: op.value }, acts: [op.a] } };
  const p = page(door);
  const vol = p.parse({ id: "vol", type: "range", value: "5" });
  // the page's script: draws its output from the slider
  vol.dispatchEvent({ type: "input" });
  p.loaded();
  await p.flush();
  assert.equal(vol.value, "8", `the kept value never came back (slider at ${vol.value})`);
});

// D1, what is left (also in bridge-rs/tests/review_perso_pages_1_2.rs, the bridge's merge3). Alex's decision of 30/11:
// only ±1 steps add up (a shared counter: two +1 at once give +2), anything else the last value. A step 1 -> 2 on both
// sides IS two +1 (nothing tells it from a counter's), so it gives 3; a rating 3 -> 5 / 3 -> 4 is the page's.
test("D1 rest (JS): only ±1 steps add up, anything else is the last value", () => {
  const p = page(() => ({ status: 404, body: {} }));
  const merge = p.store._merge;
  assert.equal(merge(1, 2, 2), 3, "two +1 (a counter's, or a step's: the same) give +2");
  assert.equal(merge(1, 3, 2), 3, `a step 1 -> 3 here, 1 -> 2 there became ${merge(1, 3, 2)}`);
  const r = JSON.parse(JSON.stringify(merge({ stars: 3 }, { stars: 5 }, { stars: 4 })));
  assert.equal(r.stars, 5, `a 1-5 rating became ${r.stars}`);
});
