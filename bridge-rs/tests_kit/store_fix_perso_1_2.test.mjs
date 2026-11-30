// Fixes of the personal review of bridge-pages-1-2 (30/11, fix-perso-pages): P2 (passwords and cards in the app's
// languages never kept), D1 (only ±1 steps add up). `node --test` (Mac); STORE_JS=<path> runs them on another store.js.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const STORE_JS = fs.readFileSync(process.env.STORE_JS || path.join(REPO, "bridge-rs/assets/static/pagekit/store.js"), "utf8");

// A page's fields as the parser gives them, a person's typing as trusted events, the door's ops collected.
function page(door = null) {
  const docListeners = {}, winListeners = {}, observers = [], els = [], asked = [];
  class Element {
    constructor(tag, attrs, label) {
      this.nodeType = 1; this.tagName = tag; this._attrs = { ...attrs };
      this.id = attrs.id || ""; this.name = attrs.name || ""; this.type = tag === "SELECT" ? "select-one" : attrs.type || "text";
      this.defaultValue = attrs.value ?? ""; this.value = this.defaultValue; this.disabled = false; this.readOnly = false;
      this.labels = label ? [{ textContent: label }] : []; this.multiple = false;
      this.options = tag === "SELECT" ? ["", "07", "08"].map((v, i) => ({ value: v, selected: i === 0, defaultSelected: i === 0 })) : [];
    }
    getAttribute(k) { return k in this._attrs ? String(this._attrs[k]) : null; }
    matches(sel) { return sel.split(",").some((s) => s.trim().toUpperCase() === this.tagName); }
    querySelectorAll() { return []; }
    contains(o) { return o === this; }
    dispatchEvent() { return true; }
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
    getElementById: () => null, querySelector: () => null,
    querySelectorAll: (sel) => (sel === "input[type=radio]" ? els.filter((e) => e.type === "radio") : els.slice()),
    addEventListener: (t, fn) => { (docListeners[t] = docListeners[t] || []).push(fn); },
    createElement: () => ({ style: {}, setAttribute() {} }),
  };
  const window = { Bip: {}, Element, addEventListener: (t, fn) => { (winListeners[t] = winListeners[t] || []).push(fn); },
    removeEventListener() {}, dispatchEvent() { return true; } };
  const context = {
    window, document: doc, Element, MutationObserver, WeakSet,
    navigator: { userAgent: "iPhone", language: "fr", userActivation: { hasBeenActive: true, isActive: true } },
    crypto: globalThis.crypto, Date, JSON, Promise, Object, Math, String, Array, Uint8Array, Number, Proxy, Reflect,
    Event: class { constructor(t) { this.type = t; } }, encodeURIComponent, decodeURIComponent,
    setTimeout: (fn) => { setImmediate(fn); return 0; }, clearTimeout() {}, setInterval: () => 0, clearInterval() {},
    fetch: (url) => {
      const op = JSON.parse(decodeURIComponent(String(url).split("?op=")[1]));
      asked.push(op);
      const a = door ? door(op) : op.op === "get" ? { status: 200, body: { rev: 1, keys: {}, acts: [], refused: [], write: true } }
        : { status: 200, body: { rev: 2, key: op.key, entry: { value: op.value }, acts: [op.a] } };
      return Promise.resolve({ status: a.status, text: () => Promise.resolve(JSON.stringify(a.body)) });
    },
  };
  vm.createContext(context);
  vm.runInContext(STORE_JS, context);
  const flush = async () => { for (let i = 0; i < 30; i++) await new Promise((r) => setImmediate(r)); };
  const parse = (tag, attrs, label) => {
    const el = new Element(tag, attrs, label);
    els.push(el);
    observers.forEach((o) => o.on && o.cb([{ addedNodes: [el] }]));
    return el;
  };
  const loaded = () => { doc.readyState = "complete"; (docListeners.DOMContentLoaded || []).forEach((fn) => fn({})); };
  const typed = (el, value) => {
    el.value = value;
    for (const type of ["input", "change"]) (docListeners[type] || []).forEach((fn) => fn({ type, target: el, isTrusted: true }));
  };
  const touch = (isTrusted = true) => (winListeners.pointerdown || []).forEach((fn) => fn({ type: "pointerdown", isTrusted }));
  return { parse, loaded, flush, typed, touch, asked, store: window.Bip.store };
}

// What a password or a card number is called in the apps' languages (fr, en, de, es) and Dutch, wherever a page puts
// the word: its name, id, autocomplete, label or placeholder.
const SECRET_FIELDS = [
  ["INPUT", { name: "pwd" }], ["INPUT", { id: "passwd" }], ["INPUT", { id: "user_pass" }], ["INPUT", { name: "userPassword" }],
  ["INPUT", { placeholder: "Passwort" }], ["INPUT", { placeholder: "Kennwort" }], ["INPUT", { placeholder: "Contraseña" }],
  ["INPUT", { placeholder: "contrasena" }], ["INPUT", { placeholder: "Wachtwoord" }], ["INPUT", { placeholder: "Mot de passe" }],
  ["INPUT", { name: "mdp" }], ["INPUT", { placeholder: "Passcode" }], ["INPUT", { id: "pin" }], ["INPUT", { placeholder: "Code PIN" }],
  ["INPUT", { placeholder: "Pincode" }], ["INPUT", { placeholder: "Numéro de carte" }], ["INPUT", { placeholder: "N° de carte" }],
  ["INPUT", { name: "cardNumber" }], ["INPUT", { name: "card_number" }], ["INPUT", { name: "card-no" }],
  ["INPUT", { name: "creditCard" }], ["INPUT", { placeholder: "Kartennummer" }], ["INPUT", { placeholder: "Kreditkarte" }],
  ["INPUT", { placeholder: "Número de tarjeta" }], ["INPUT", { placeholder: "Kaartnummer" }], ["INPUT", { placeholder: "Creditcard" }],
  ["INPUT", { placeholder: "CVV" }], ["INPUT", { placeholder: "CVC" }], ["INPUT", { name: "cvc2" }], ["INPUT", { placeholder: "Cryptogramme" }],
  ["INPUT", { placeholder: "Prüfnummer" }], ["INPUT", { placeholder: "Código de seguridad" }], ["INPUT", { placeholder: "Security code" }],
  ["INPUT", { placeholder: "Beveiligingscode" }], ["INPUT", { name: "iban" }], ["INPUT", { name: "api_key" }], ["INPUT", { name: "apiKey" }],
  ["INPUT", { name: "token" }], ["INPUT", { autocomplete: "cc-number" }], ["INPUT", { autocomplete: "one-time-code" }],
  ["INPUT", { autocomplete: "current-password" }], ["INPUT", { autocomplete: "new-password" }],
  ["INPUT", { id: "a1" }, "Mot de passe"], ["INPUT", { id: "a2" }, "Wachtwoord"], ["INPUT", { id: "a3" }, "Numéro de carte bancaire"],
  ["INPUT", { "aria-label": "Passwort" }], ["TEXTAREA", { placeholder: "Contraseña" }],
  ["SELECT", { autocomplete: "cc-exp-month" }], ["SELECT", { autocomplete: "cc-exp-year" }], ["SELECT", { name: "cardExpiryMonth" }],
  ["SELECT", { id: "s4" }, "Kreditkarte"],
];

test("P2: a password or a card field, in any of the apps' languages, is never kept", async () => {
  const p = page();
  const fields = SECRET_FIELDS.map(([tag, attrs, label], i) => p.parse(tag, { id: attrs.id || "x" + i, ...attrs }, label));
  p.loaded();
  await p.flush();
  fields.forEach((el, i) => p.typed(el, el.tagName === "SELECT" ? "07" : "S3cret-" + i));
  await p.flush();
  const kept = p.asked.filter((o) => o.op !== "get").map((o) => JSON.stringify(o.value));
  assert.deepEqual(kept, [], `kept: ${kept.join(" ")}`);
});

test("P2: the usual fields still keep what is typed", async () => {
  const p = page();
  const plain = [["INPUT", { id: "nom", placeholder: "Nom" }], ["INPUT", { id: "ville", placeholder: "Ville" }],
    ["INPUT", { id: "carte", placeholder: "Carte (lieu)" }], ["INPUT", { name: "passage" }], ["INPUT", { name: "spinach" }],
    ["INPUT", { id: "code", placeholder: "Code postal" }], ["INPUT", { id: "tk", placeholder: "Tâche" }],
    ["SELECT", { id: "mois" }, "Mois"], ["TEXTAREA", { id: "notes" }, "Notes"]].map(([t, a, l]) => p.parse(t, a, l));
  p.loaded();
  await p.flush();
  plain.forEach((el, i) => p.typed(el, el.tagName === "SELECT" ? "07" : "texte " + i));
  await p.flush();
  const kept = new Set(p.asked.filter((o) => o.op === "set").map((o) => o.value.f));
  assert.deepEqual([...kept].sort(), plain.map((el) => (el.id ? "#" + el.id : "@" + el.name)).sort());
});

test("D1 (JS): only ±1 steps add up; anything else, the last value", () => {
  const merge = page().store._merge;
  assert.equal(merge(5, 6, 6), 7, "two +1: +2");
  assert.equal(merge(5, 4, 4), 3, "two -1: -2");
  assert.equal(merge(5, 6, 4), 5, "+1 and -1: back");
  assert.equal(merge(3, 5, 4), 5, "a rating 3 -> 5 here, 3 -> 4 there: the page's");
  assert.equal(merge(3, 4, 5), 4, "a rating 3 -> 4 here, 3 -> 5 there: the page's");
  assert.equal(merge(5, 6, 9), 6, "+1 here, +4 there: the page's");
  assert.equal(merge(1, 3, 3), 3, "a step of 2 on both sides: the page's");
  assert.equal(merge(100, 150, 120), 150, "a setting: the page's");
  assert.equal(merge(1.5, 2.5, 0.5), 2.5, "a decimal: the page's");
  assert.equal(JSON.parse(JSON.stringify(merge({ n: 0, s: 3 }, { n: 1, s: 5 }, { n: 1, s: 4 }))).n, 2, "a counter in an object");
  assert.equal(JSON.parse(JSON.stringify(merge({ n: 0, s: 3 }, { n: 1, s: 5 }, { n: 1, s: 4 }))).s, 5, "a rating in an object");
});

// P3 / D5: the app's door takes a write only just after a real touch or typing in the page (PageStoreDoor, Alex
// 30/11). A write it refused for that (`no_touch`) is neither lost nor said « not saved »: it waits in the page and goes
// at the person's next touch, under its same id; a page's own (untrusted) event never sends it.
test("P3: a write the door refused for want of a touch goes at the next real touch, once", async () => {
  let touched = false;
  const door = (op) => op.op === "get" ? { status: 200, body: { rev: 1, keys: {}, acts: [], refused: [], write: true } }
    : touched ? { status: 200, body: { rev: 2, key: op.key, entry: { value: op.value }, acts: [op.a] } }
    : { status: 403, body: { code: "no_touch", detail: "no touch" } };
  const p = page(door);
  p.loaded();
  const done = p.store.set("opened", 1);
  await p.flush();
  const writes = () => p.asked.filter((o) => o.op !== "get");
  assert.equal(writes().length, 1, "sent once (store.js thinks the page was touched)");
  p.touch(false);
  await p.flush();
  assert.equal(writes().length, 1, "a page's own event sends nothing");
  assert.equal(p.store.get("opened"), 1, "the page still shows it");
  assert.equal(p.store.refusals.length, 0, "not said refused");
  touched = true;
  p.touch(true);
  await p.flush();
  assert.equal(writes().length, 2, "sent again at the real touch");
  assert.equal(writes()[1].a, writes()[0].a, "under its same id");
  assert.equal(await done, true);
});
