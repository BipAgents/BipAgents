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

// Minimal DOM harness so store.js's fields() IIFE executes in Node for D8-C and D6 regression tests.
function makeFieldPage(door, { seed = undefined, initialElements = [], controlsOnly = false } = {}) {
  const asked = [];
  const docListeners = {};
  const winListeners = {};
  const observers = [];
  const allEls = [];
  const seedEl = seed === undefined ? null : { type: "application/json", textContent: JSON.stringify(seed) };

  class Node {
    cloneNode() { return new Element("DIV"); }
    get nodeValue() { return this._nodeValue ?? null; }
    set nodeValue(v) { this._nodeValue = v; }
    get textContent() { return this._textContent ?? ""; }
    set textContent(v) { this._textContent = String(v); }
  }
  class Attr extends Node {
    constructor(owner, name, value) {
      super();
      this.nodeType = 2;
      this.ownerElement = owner;
      this.name = String(name).toLowerCase();
      this._value = String(value);
    }
    get value() { return this._value; }
    set value(v) {
      this._value = String(v);
      if (this.ownerElement) {
        this.ownerElement._attrs[this.name] = this._value;
        if (this.name === "type" && "_type" in this.ownerElement) this.ownerElement._type = this._value;
      }
    }
  }
  class NamedNodeMap {
    constructor(owner) { this._owner = owner; }
    getNamedItem(name) {
      const k = String(name).toLowerCase();
      return Object.prototype.hasOwnProperty.call(this._owner._attrs, k)
        ? new Attr(this._owner, k, this._owner._attrs[k]) : null;
    }
    removeNamedItem(name) {
      const a = this.getNamedItem(name);
      if (!a) return null;
      delete this._owner._attrs[a.name];
      if (a.name === "type" && "_type" in this._owner) this._owner._type = "text";
      a.ownerElement = null;
      return a;
    }
    removeNamedItemNS(_ns, name) { return this.removeNamedItem(name); }
    setNamedItem(attr) {
      const k = String(attr.name).toLowerCase();
      this._owner._attrs[k] = String(attr.value || "");
      if (k === "type" && "_type" in this._owner) this._owner._type = String(attr.value || "");
      attr.ownerElement = this._owner;
      return null;
    }
    setNamedItemNS(attr) { return this.setNamedItem(attr); }
  }
  class Element extends Node {
    constructor(tag, attrs = {}) {
      super();
      this.nodeType = 1;
      this.tagName = tag.toUpperCase();
      this._attrs = {};
      this.id = attrs.id || "";
      this.name = attrs.name || "";
      this.disabled = !!attrs.disabled;
      this.readOnly = !!attrs.readOnly;
      this.checked = !!attrs.checked;
      this.defaultChecked = !!attrs.checked;
      this.defaultValue = attrs.value !== undefined ? String(attrs.value) : "";
      this.value = this.defaultValue;
      this.labels = attrs.label ? [{ textContent: attrs.label }] : [];
      this.options = (attrs.options || []).map((o) => ({ value: String(o), selected: o === attrs.value, defaultSelected: o === attrs.value }));
      this.multiple = !!attrs.multiple;
      this.isContentEditable = !!attrs.contenteditable;
      this.parentElement = null;
      this.parentNode = null;
      this.firstElementChild = null;
      this.events = [];
      this.attributes = new NamedNodeMap(this);
      for (const [k, v] of Object.entries(attrs)) {
        if (!["tag", "disabled", "readOnly", "checked", "value", "label", "contenteditable", "options", "multiple", "children"].includes(k)) {
          this._attrs[k.toLowerCase()] = String(v);
        }
      }
      if (this.tagName === "TEMPLATE") {
        const children = (attrs.children || []).map((c) =>
          (c.tag || "input").toLowerCase() === "input" ? new HTMLInputElement(c) : new Element(c.tag, c));
        this.content = {
          nodeType: 11,
          children,
          querySelectorAll: (sel) => sel === "template" ? [] : children.slice(),
          querySelector: (sel) => sel.startsWith("#") ? children.find((c) => c.id === sel.slice(1)) || null : children[0] || null,
        };
      }
    }
    getAttribute(k) { return Object.prototype.hasOwnProperty.call(this._attrs, k.toLowerCase()) ? this._attrs[k.toLowerCase()] : null; }
    getAttributeNode(k) { return this.attributes.getNamedItem(k); }
    setAttribute(k, v) {
      const lc = k.toLowerCase();
      this._attrs[lc] = String(v);
      if (lc === "type" && "_type" in this) this._type = String(v);
    }
    setAttributeNS(_ns, k, v) {
      const lc = k.toLowerCase();
      this._attrs[lc] = String(v);
      if (lc === "type" && "_type" in this) this._type = String(v);
    }
    removeAttribute(k) {
      const lc = k.toLowerCase();
      delete this._attrs[lc];
      if (lc === "type" && "_type" in this) this._type = "text";
    }
    removeAttributeNS(_ns, k) {
      const lc = k.toLowerCase();
      delete this._attrs[lc];
      if (lc === "type" && "_type" in this) this._type = "text";
    }
    toggleAttribute(k, force) {
      const lc = k.toLowerCase();
      const has = Object.prototype.hasOwnProperty.call(this._attrs, lc);
      const next = force !== undefined ? !!force : !has;
      if (next) {
        this._attrs[lc] = "";
        if (lc === "type" && "_type" in this) this._type = "";
      } else {
        delete this._attrs[lc];
        if (lc === "type" && "_type" in this) this._type = "text";
      }
      return next;
    }
    setAttributeNode(a) { return this.attributes.setNamedItem(a); }
    setAttributeNodeNS(a) { return this.attributes.setNamedItemNS(a); }
    removeAttributeNode(a) { return this.attributes.removeNamedItem(a.name); }
    matches(sel) {
      return sel.split(",").some((s) => {
        s = s.trim();
        if (s === "[contenteditable]") return this.isContentEditable;
        return this.tagName === s.toUpperCase();
      });
    }
    querySelectorAll() { return []; }
    contains(other) { return other === this; }
    dispatchEvent(ev) {
      this.events.push(ev.type);
      (docListeners[ev.type] || []).forEach((fn) => fn({ type: ev.type, target: this, isTrusted: false }));
      return true;
    }
  }
  class HTMLInputElement extends Element {
    constructor(attrs = {}) {
      super("INPUT", attrs);
      this._type = attrs.type || "text";
      if (this._type === "range" && attrs.value === undefined) this.value = "5";
    }
    get type() { return this._type; }
    set type(v) { this._type = String(v); this._attrs.type = String(v); }
  }
  class Document extends Node {
    createElement(tag) { return tag.toLowerCase() === "input" ? new HTMLInputElement() : new Element(tag); }
    createElementNS(_ns, tag) { return this.createElement(tag); }
    importNode(n) { return n; }
    write() {}
    writeln() {}
  }
  Document.parseHTMLUnsafe = () => new Element("DIV");

  class MutationObserver {
    constructor(cb) { this.cb = cb; this.records = []; this.active = false; observers.push(this); }
    observe() { this.active = true; }
    takeRecords() { const r = this.records; this.records = []; return r; }
    disconnect() { this.active = false; }
  }

  const body = {
    nodeType: 1,
    firstElementChild: true,
    appendChild(node) {
      const items = node && node.nodeType === 11 ? node.children.slice() : [node];
      items.forEach((el) => {
        allEls.push(el);
        observers.forEach((o) => { if (o.active) o.cb([{ addedNodes: [el] }]); });
      });
      return node;
    },
    matches: () => false,
    querySelectorAll: (sel) => sel === "template" ? allEls.filter((e) => e.tagName === "TEMPLATE") : allEls.slice(),
  };
  const doc = Object.assign(new Document(), {
    documentElement: { lang: "fr", querySelectorAll: () => allEls.slice() },
    body,
    activeElement: null,
    visibilityState: "visible",
    readyState: "loading",
    getElementById: (id) => (id === "bip-store-seed" ? seedEl : allEls.find((e) => e.id === id) || null),
    querySelector: (sel) => (controlsOnly && sel === 'meta[name="bip-fields"][content="controls"]' ? { tagName: "META" } : null),
    querySelectorAll: (sel) => sel === "input[type=radio]" ? allEls.filter((e) => e.tagName === "INPUT" && e.type === "radio")
      : sel === "template" ? allEls.filter((e) => e.tagName === "TEMPLATE") : allEls.slice(),
    addEventListener: (t, fn) => { (docListeners[t] = docListeners[t] || []).push(fn); },
  });
  const window = {
    Bip: {},
    Element, HTMLInputElement, Document, Node, Attr, NamedNodeMap,
    addEventListener: (t, fn) => { (winListeners[t] = winListeners[t] || []).push(fn); },
    removeEventListener() {},
    dispatchEvent() { return true; },
    location: { href: "about:blank" },
  };
  let now = 1_000_000;
  let timers = [];
  let tid = 1;
  const context = {
    window, document: doc, Element, HTMLInputElement, Document, Node, Attr, NamedNodeMap, MutationObserver, WeakSet,
    navigator: { userAgent: "iPhone", language: "fr", userActivation: { hasBeenActive: true, isActive: true } },
    crypto: globalThis.crypto, Date, JSON, Promise, Object, Math, String, Array, Uint8Array, Number,
    Event: class { constructor(t) { this.type = t; } },
    encodeURIComponent, decodeURIComponent, Proxy, Reflect,
    setTimeout: (fn, ms) => { const id = tid++; timers.push({ id, at: now + (ms || 0), fn }); return id; },
    clearTimeout: (id) => { timers = timers.filter((t) => t.id !== id); },
    setInterval: () => 0,
    clearInterval() {},
    fetch: (url) => {
      const op = JSON.parse(decodeURIComponent(String(url).split("?op=")[1]));
      asked.push(op);
      return Promise.resolve(door(op)).then((a) => ({ status: a.status, text: () => Promise.resolve(JSON.stringify(a.body || {})) }));
    },
  };
  vm.createContext(context);
  vm.runInContext(STORE_JS, context);

  const flush = async () => { for (let i = 0; i < 20; i++) await new Promise((r) => setImmediate(r)); };
  const runTimers = async (ms = 1000) => {
    now += ms;
    const due = timers.filter((t) => t.at <= now);
    timers = timers.filter((t) => t.at > now);
    for (const t of due) t.fn();
    await flush();
  };
  const parseEl = (spec) => {
    const el = (spec.tag || "input").toLowerCase() === "input" ? new HTMLInputElement(spec) : new Element(spec.tag, spec);
    if (el.tagName === "INPUT" && el.type === "radio" && el.name && el.checked) {
      allEls.forEach((other) => {
        if (other.tagName === "INPUT" && other.type === "radio" && other.name === el.name) other.checked = false;
      });
    }
    allEls.push(el);
    observers.forEach((o) => { if (o.active) o.cb([{ addedNodes: [el] }]); });
    return el;
  };
  const els = initialElements.map(parseEl);
  const finishLoad = () => {
    doc.readyState = "complete";
    (docListeners.DOMContentLoaded || []).forEach((fn) => fn({ type: "DOMContentLoaded" }));
  };
  const fireField = async (el, type = "change") => {
    (docListeners[type] || []).forEach((fn) => fn({ type, target: el, isTrusted: true }));
    await runTimers(600);
  };
  const hashOf = (text) => {
    let h1 = 0x811c9dc5, h2 = 0x01000193;
    for (let i = 0; i < text.length; i++) {
      const c = text.charCodeAt(i);
      h1 = Math.imul(h1 ^ c, 16777619) >>> 0;
      h2 = Math.imul(h2 + c, 2246822519) >>> 0;
    }
    return h1.toString(36) + h2.toString(36);
  };
  return { context, doc, els, parseEl, finishLoad, fireField, runTimers, flush, asked, hashOf, writes: () => asked.filter((o) => o.op !== "get") };
}

test("D8-C (JS): range input uses dedicated range kind and never persists or restores free text if mutated to text", async () => {
  const saved = {};
  const door = (op) => {
    if (op.op === "get") return { status: 200, body: { rev: 1, keys: saved, acts: [], refused: [], write: true } };
    if (op.op === "set") saved[op.key] = { value: op.value };
    return { status: 200, body: { rev: 2, key: op.key, entry: saved[op.key] || null, acts: [op.a] } };
  };
  const p = makeFieldPage(door, {
    seed: { rev: 1, keys: {}, acts: [], write: true },
    initialElements: [
      { id: "r1", type: "range", value: "3" },
      { type: "range", value: "4", label: "Curseur" }, // anonymous range (queued in later)
      { id: "ok", type: "range", value: "3" },
    ],
  });
  const [r1, anon, ok] = p.els;
  // Mutate anonymous range BEFORE DOMContentLoaded, and id'd range AFTER DOMContentLoaded
  anon.type = "text";
  p.finishLoad();
  r1.type = "text";

  r1.value = "<img src=x onerror=alert(1)>";
  await p.fireField(r1, "change");
  anon.value = "<img src=x onerror=alert(2)>";
  await p.fireField(anon, "change");
  ok.value = "8";
  await p.fireField(ok, "change");

  assert.equal(JSON.stringify(saved).includes("<img"), false, `mutated range saved free text: ${JSON.stringify(saved)}`);
  assert.equal(saved["bip.f." + p.hashOf("#ok")]?.value?.v, "8", "legitimate range still saves numeric value");

  // Poisoned non-numeric value in seed must NEVER be restored into a range input
  const poisonedKey = "bip.f." + p.hashOf("#ok");
  const p2 = makeFieldPage(door, {
    seed: { rev: 1, keys: { [poisonedKey]: { value: { f: "#ok", v: "<img src=x onerror=alert(3)>" } } }, acts: [], write: true },
    initialElements: [{ id: "ok", type: "range", value: "3" }],
  });
  p2.finishLoad();
  assert.equal(p2.els[0].value, "3", `poisoned non-numeric value restored into range: ${p2.els[0].value}`);
});

test("D6 (JS): SENSITIVE uses Unicode word boundaries (Liban/dépassé allowed, bounded/camelCase sensitive blocked)", async () => {
  const saved = {};
  const door = (op) => {
    if (op.op === "get") return { status: 200, body: { rev: 1, keys: saved, acts: [], refused: [], write: true } };
    if (op.op === "set") saved[op.key] = { value: op.value };
    return { status: 200, body: { rev: 2, key: op.key, entry: saved[op.key] || null, acts: [op.a] } };
  };
  const shouldKeep = [
    { id: "trip", type: "text", placeholder: "Voyage au Liban" },
    { id: "over", type: "text", placeholder: "Budget dépassé" },
    { id: "past", type: "text", placeholder: "Temps passé" },
    { id: "doc", type: "text", placeholder: "Passeport" },
    { id: "tree", type: "text", placeholder: "Sapin de Noël" },
  ];
  const shouldDrop = [
    { id: "ibanField", type: "text", placeholder: "IBAN" },
    { id: "bankIban", type: "text", placeholder: "Compte" },
    { id: "userIBAN", type: "text", placeholder: "Compte" },
    { id: "pinCode", type: "text", placeholder: "Code" },
    { id: "userPass", type: "text", placeholder: "Accès" },
    { id: "f1", type: "text", placeholder: "Mot de passe" },
    { id: "mot-de-passe", type: "text", placeholder: "Champ" },
    { id: "OTPCode", type: "text", placeholder: "Code" },
    { id: "cardCvv", type: "text", placeholder: "3 chiffres" },
    { id: "cc", type: "text", autocomplete: "cc-number" },
    { id: "secretKey", type: "text", placeholder: "Clé" },
    { id: "apiToken", type: "text", placeholder: "Clé" },
  ];
  const p = makeFieldPage(door, {
    seed: { rev: 1, keys: {}, acts: [], write: true },
    initialElements: [...shouldKeep, ...shouldDrop],
  });
  p.finishLoad();
  for (const el of p.els) {
    el.value = "val-" + el.id;
    await p.fireField(el, "change");
  }
  for (const spec of shouldKeep) {
    const key = "bip.f." + p.hashOf("#" + spec.id);
    assert.equal(saved[key]?.value?.v, "val-" + spec.id, `false positive dropped normal field ${spec.id} (${spec.placeholder})`);
  }
  for (const spec of shouldDrop) {
    const key = "bip.f." + p.hashOf("#" + spec.id);
    assert.equal(saved[key], undefined, `sensitive field ${spec.id} was saved to store`);
  }
});

test("D6 (JS): remote live update (!firstLoad) re-checks kindOf, disabled and readOnly before writing", async () => {
  let rev = 1;
  let serverKeys = {};
  const door = (op) => {
    if (op.op === "get") {
      if (op.since === rev) return { status: 200, body: { rev, same: true, write: true } };
      return { status: 200, body: { rev, keys: JSON.parse(JSON.stringify(serverKeys)), acts: [], refused: [], write: true } };
    }
    return { status: 200, body: { rev, key: op.key, entry: null, acts: [op.a] } };
  };
  const p = makeFieldPage(door, {
    seed: { rev: 1, keys: {}, acts: [], write: true },
    initialElements: [
      { id: "pw", type: "text", value: "" },
      { id: "dis", type: "text", value: "" },
      { id: "ro", type: "text", value: "" },
      { id: "rng", type: "range", value: "3" },
    ],
  });
  p.finishLoad();
  await p.flush();
  const [pw, dis, ro, rng] = p.els;
  // Mutate fields after initial load while keeping value == f.last so the only guard is !firstLoad kindOf/ok re-check
  pw.type = "password";
  dis.disabled = true;
  ro.readOnly = true;
  rng.type = "text";

  // Remote update arrives (!firstLoad) via poll on visibilitychange
  rev = 2;
  serverKeys = {
    ["bip.f." + p.hashOf("#pw")]: { value: { f: "#pw", v: "remote-pw" } },
    ["bip.f." + p.hashOf("#dis")]: { value: { f: "#dis", v: "remote-dis" } },
    ["bip.f." + p.hashOf("#ro")]: { value: { f: "#ro", v: "remote-ro" } },
    ["bip.f." + p.hashOf("#rng")]: { value: { f: "#rng", v: "<img src=x>" } },
  };
  await p.fireField(pw, "visibilitychange");
  await p.flush();
  assert.equal(pw.value, "", "remote update overwrote field switched to password");
  assert.equal(dis.value, "", "remote update overwrote disabled field");
  assert.equal(ro.value, "", "remote update overwrote readOnly field");
  assert.equal(rng.value, "3", "remote update overwrote range field switched to text");
});

test("D8-C2 (JS): controlsOnly marker blocks all free-text fields while keeping checkbox, radio, numeric range and select", async () => {
  const saved = {};
  const door = (op) => {
    if (op.op === "get") return { status: 200, body: { rev: 1, keys: saved, acts: [], refused: [], write: true } };
    if (op.op === "set") saved[op.key] = { value: op.value };
    return { status: 200, body: { rev: 2, key: op.key, entry: saved[op.key] || null, acts: [op.a] } };
  };
  const p = makeFieldPage(door, {
    controlsOnly: true,
    seed: { rev: 1, keys: {}, acts: [], write: true },
    initialElements: [
      { id: "txt", type: "text", value: "" },
      { tag: "textarea", id: "ta", value: "" },
      { tag: "div", id: "ce", contenteditable: true },
      { id: "rng", type: "range", value: "3" },
      { id: "chk", type: "checkbox", checked: false },
      { tag: "select", id: "sel", value: "a", options: ["a", "b"] },
    ],
  });
  p.finishLoad();
  const [txt, ta, ce, rng, chk, sel] = p.els;
  txt.value = "<img src=x onerror=alert(1)>";
  await p.fireField(txt, "change");
  ta.value = "<img src=x onerror=alert(2)>";
  await p.fireField(ta, "change");
  ce.textContent = "<img src=x onerror=alert(3)>";
  await p.fireField(ce, "input");
  rng.value = "7";
  await p.fireField(rng, "change");
  chk.checked = true;
  await p.fireField(chk, "change");
  sel.value = "b";
  await p.fireField(sel, "change");

  assert.equal(JSON.stringify(saved).includes("<img"), false, `controlsOnly persisted free text: ${JSON.stringify(saved)}`);
  assert.equal(saved["bip.f." + p.hashOf("#rng")]?.value?.v, "7", "controlsOnly broke range");
  assert.equal(saved["bip.f." + p.hashOf("#chk")]?.value?.v, true, "controlsOnly broke checkbox");
  assert.equal(saved["bip.f." + p.hashOf("#sel")]?.value?.v, "b", "controlsOnly broke select");

  // Also ensure a poisoned seed entry for a text input is NEVER restored on a controlsOnly page
  const p2 = makeFieldPage(door, {
    controlsOnly: true,
    seed: {
      rev: 1,
      keys: { ["bip.f." + p.hashOf("#txt")]: { value: { f: "#txt", v: "<img src=x>" } } },
      acts: [],
      write: true,
    },
    initialElements: [{ id: "txt", type: "text", value: "" }],
  });
  p2.finishLoad();
  assert.equal(p2.els[0].value, "", `controlsOnly restored free text: ${p2.els[0].value}`);
});

test("D8-C2 (JS): <template> range mutated via removeAttributeNS, toggleAttribute, removeNamedItem or Attr.value never persists free text", async () => {
  const mutators = [
    ["removeAttributeNS", (r) => r.removeAttributeNS(null, "type")],
    ["toggleAttribute", (r) => r.toggleAttribute("type", false)],
    ["removeNamedItem", (r) => r.attributes.removeNamedItem("type")],
    ["attrNodeValue", (r) => { r.getAttributeNode("type").value = "text"; }],
  ];
  for (const [label, mutate] of mutators) {
    const saved = {};
    const door = (op) => {
      if (op.op === "get") return { status: 200, body: { rev: 1, keys: saved, acts: [], refused: [], write: true } };
      if (op.op === "set") saved[op.key] = { value: op.value };
      return { status: 200, body: { rev: 2, key: op.key, entry: saved[op.key] || null, acts: [op.a] } };
    };
    const p = makeFieldPage(door, {
      seed: { rev: 1, keys: {}, acts: [], write: true },
      initialElements: [
        { tag: "template", id: "t", children: [{ id: "r", type: "range", value: "50" }] },
      ],
    });
    const t = p.els[0];
    const r = t.content.querySelector("#r");
    mutate(r);
    p.doc.body.appendChild(t.content);
    p.finishLoad();
    r.value = '50<img src=x onerror="window.__xss=\'pwned\'">';
    await p.fireField(r, "change");
    assert.equal(
      JSON.stringify(saved).includes("<img"),
      false,
      `D8-C2 (${label} via <template>) persisted free text: ${JSON.stringify(saved)}`
    );
  }
});

test("D12.2 (JS): chunk-split seeded radios restore late-arriving radio with change event and never clobber user choice", async () => {
  const mkDoor = (saved) => (op) => {
    if (op.op === "get") return { status: 200, body: { rev: 1, keys: saved, acts: [], refused: [], write: true } };
    if (op.op === "set") saved[op.key] = { value: op.value };
    if (op.op === "del") delete saved[op.key];
    return { status: 200, body: { rev: 2, key: op.key, entry: saved[op.key] || null, acts: [op.a] } };
  };

  const probe = makeFieldPage(mkDoor({}), { seed: { rev: 1, keys: {}, acts: [], write: true } });
  const key = "bip.f." + probe.hashOf("@repas");

  // 1. First radio has defaultChecked=true, second radio arrives in next parser chunk; seed wants "vege"
  const saved1 = { [key]: { value: { f: "@repas", v: "vege" } } };
  const p1 = makeFieldPage(mkDoor(saved1), { seed: { rev: 1, keys: JSON.parse(JSON.stringify(saved1)), acts: [], write: true } });
  const v1 = p1.parseEl({ type: "radio", name: "repas", value: "viande", checked: true });
  assert.equal(v1.checked, true, "chunk 1 must not uncheck defaultChecked radio before target radio arrives");
  assert.deepEqual(v1.events, [], "no change event before target radio arrives");
  const g1 = p1.parseEl({ type: "radio", name: "repas", value: "vege" });
  p1.finishLoad();
  await p1.flush();
  assert.equal(g1.checked, true, "late-arriving target radio must be checked");
  assert.equal(v1.checked, false, "previous defaultChecked radio must be unchecked once target arrives");
  assert.ok(g1.events.includes("change"), `change must fire on checked radio vege, got ${JSON.stringify(g1.events)}`);
  assert.deepEqual(v1.events, [], `change must not fire on unchecked radio viande, got ${JSON.stringify(v1.events)}`);
  assert.deepEqual(p1.writes(), [], `restore must not trigger spurious store writes: ${JSON.stringify(p1.writes())}`);
  const changeCount = g1.events.filter((t) => t === "change").length;
  const f1 = p1.parseEl({ type: "radio", name: "repas", value: "poisson" });
  assert.equal(g1.checked, true);
  assert.equal(f1.checked, false);
  assert.equal(g1.events.filter((t) => t === "change").length, changeCount, "extra radio must not re-dispatch change");

  // 2. Neither radio has defaultChecked (same markup as test_d12_2), split across chunks; seed wants "vege"
  const saved2 = { [key]: { value: { f: "@repas", v: "vege" } } };
  const p2 = makeFieldPage(mkDoor(saved2), { seed: { rev: 1, keys: JSON.parse(JSON.stringify(saved2)), acts: [], write: true } });
  const v2 = p2.parseEl({ type: "radio", name: "repas", value: "viande" });
  const g2 = p2.parseEl({ type: "radio", name: "repas", value: "vege" });
  p2.finishLoad();
  await p2.flush();
  assert.equal(g2.checked, true, "unchecked-default chunk-split radio vege must be checked");
  assert.equal(v2.checked, false);
  assert.ok(g2.events.includes("change"), `change must fire on vege, got ${JSON.stringify(g2.events)}`);
  assert.deepEqual(v2.events, []);
  assert.deepEqual(p2.writes(), []);

  // 3. Second radio has defaultChecked=true and arrives after first radio was already restored to seed "viande"
  const saved3 = { [key]: { value: { f: "@repas", v: "viande" } } };
  const p3 = makeFieldPage(mkDoor(saved3), { seed: { rev: 1, keys: JSON.parse(JSON.stringify(saved3)), acts: [], write: true } });
  const v3 = p3.parseEl({ type: "radio", name: "repas", value: "viande" });
  assert.equal(v3.checked, true);
  const g3 = p3.parseEl({ type: "radio", name: "repas", value: "vege", checked: true });
  p3.finishLoad();
  await p3.flush();
  assert.equal(v3.checked, true, "late defaultChecked radio must not steal seeded selection from earlier radio");
  assert.equal(g3.checked, false);
  assert.ok(v3.events.includes("change"), `change must fire on re-checked radio viande, got ${JSON.stringify(v3.events)}`);

  // 4a. Reverse case (unchecked default): user selects viande before vege arrives -> vege must NOT clobber viande
  const saved4 = { [key]: { value: { f: "@repas", v: "vege" } } };
  const p4 = makeFieldPage(mkDoor(saved4), { seed: { rev: 1, keys: JSON.parse(JSON.stringify(saved4)), acts: [], write: true } });
  const v4 = p4.parseEl({ type: "radio", name: "repas", value: "viande" });
  v4.checked = true;
  await p4.fireField(v4, "change");
  const g4 = p4.parseEl({ type: "radio", name: "repas", value: "vege" });
  p4.finishLoad();
  await p4.flush();
  assert.equal(v4.checked, true, "late-arriving vege clobbered user selection of viande");
  assert.equal(g4.checked, false);
  assert.deepEqual(g4.events, [], "late-arriving vege must not fire change after user picked viande");

  // 4b. Reverse case (defaultChecked): user clicks already-checked viande before vege arrives -> vege must NOT clobber viande
  const saved5 = { [key]: { value: { f: "@repas", v: "vege" } } };
  const p5 = makeFieldPage(mkDoor(saved5), { seed: { rev: 1, keys: JSON.parse(JSON.stringify(saved5)), acts: [], write: true } });
  const v5 = p5.parseEl({ type: "radio", name: "repas", value: "viande", checked: true });
  await p5.fireField(v5, "click");
  const g5 = p5.parseEl({ type: "radio", name: "repas", value: "vege" });
  p5.finishLoad();
  await p5.flush();
  assert.equal(v5.checked, true, "late-arriving vege clobbered trusted click on defaultChecked viande");
  assert.equal(g5.checked, false);
  assert.deepEqual(g5.events, [], "late-arriving vege must not fire change after user clicked viande");
});
