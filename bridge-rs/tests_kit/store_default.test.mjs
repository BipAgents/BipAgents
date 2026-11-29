// Pages that keep their data by default (Alex 29/11, 1.2 « Pages persistantes par défaut »): the kit's store
// (bridge-rs/assets/static/pagekit/store.js) run in node against a fake door, with a fake clock and a fake window.
// The page writes as it likes: window.localStorage is the store, synchronous; the store's snapshot is in the page
// before its scripts (`<script type="application/json" id="bip-store-seed">`); a write made before the person's
// first touch waits in the page and goes at that touch (never before); a refusal shows a line.
// Run from the repo root: node --test bridge-rs/tests_kit/store_default.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

/** A value of the page's realm as a plain one of this test's (deepStrictEqual compares prototypes). */
const plain = (x) => JSON.parse(JSON.stringify(x));
const REPO = process.env.REPO || path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const STORE_JS = fs.readFileSync(path.join(REPO, "bridge-rs/assets/static/pagekit/store.js"), "utf8");

/** A page with the kit's store: its door answered by `door(op) -> {status, body}`, `seed` the bridge's snapshot put
 *  in the page (none: an older bridge, an export), time in our hands, `touch()` the person's first gesture. */
function page(door, { seed = undefined, activation = { hasBeenActive: false, isActive: false } } = {}) {
  let now = 1_000_000;
  let timers = [];
  let nextId = 1;
  const asked = [];
  const notes = [];
  const events = [];
  const schedule = (fn, ms, every) => {
    const id = nextId++;
    timers.push({ id, at: now + (ms || 0), fn, every });
    return id;
  };
  const clear = (id) => { timers = timers.filter((t) => t.id !== id); };
  class FakeDate extends Date {
    constructor(...a) { super(...(a.length ? a : [now])); }
    static now() { return now; }
  }
  const note = { style: { cssText: "", display: "none" }, setAttribute() {}, _text: "" };
  Object.defineProperty(note, "textContent", {
    get() { return this._text; },
    set(v) { this._text = v; notes.push(v); },
  });
  const listeners = {};
  const on = (type, fn) => { (listeners[type] = listeners[type] || []).push(fn); };
  const seedEl = seed === undefined ? null : { type: "application/json", textContent: JSON.stringify(seed) };
  const document = {
    documentElement: { lang: "fr" },
    body: { appendChild() {} },
    createElement: () => note,
    getElementById: (id) => (id === "bip-store-seed" ? seedEl : null),
    visibilityState: "visible",
    readyState: "complete",
    addEventListener() {},
  };
  class FakeEvent { constructor(type) { this.type = type; } }
  const window = {
    Bip: {},
    addEventListener: on,
    removeEventListener() {},
    dispatchEvent(e) { events.push(e); (listeners[e.type] || []).forEach((fn) => fn(e)); return true; },
    location: { href: "about:blank" },
  };
  const context = {
    window, document, navigator: { userAgent: "iPhone", language: "fr", userActivation: activation },
    crypto: globalThis.crypto, Date: FakeDate, JSON, Promise, Object, Math, String, Array, Uint8Array, Event: FakeEvent,
    encodeURIComponent, decodeURIComponent, Proxy, Reflect, location: window.location,
    setTimeout: (fn, ms) => schedule(fn, ms, 0), clearTimeout: clear,
    setInterval: (fn, ms) => schedule(fn, ms, ms), clearInterval: clear,
    fetch: (url) => {
      const op = JSON.parse(decodeURIComponent(String(url).split("?op=")[1]));
      asked.push({ op, at: now });
      return Promise.resolve(door(op)).then((a) => ({
        status: a.status,
        text: () => Promise.resolve(JSON.stringify(a.body || {})),
      }));
    },
  };
  vm.createContext(context);
  vm.runInContext(STORE_JS, context);
  const flush = async () => { for (let i = 0; i < 20; i++) await new Promise((r) => setImmediate(r)); };
  const advance = async (ms) => {
    const end = now + ms;
    await flush();
    for (;;) {
      timers.sort((a, b) => a.at - b.at);
      const t = timers[0];
      if (!t || t.at > end) break;
      now = t.at;
      if (t.every) t.at = now + t.every; else timers.shift();
      t.fn();
      await flush();
    }
    now = end;
    await flush();
  };
  const touch = async () => {
    activation.hasBeenActive = true;
    (listeners.pointerdown || []).forEach((fn) => fn({ type: "pointerdown", isTrusted: true }));
    await flush();
  };
  return { window, store: window.Bip.store, ls: () => window.localStorage, asked, notes, note, events, advance, touch, on,
           writes: () => asked.filter((a) => a.op.op !== "get") };
}

/** The kit's merge (store.js `merge3`), the one page_store.rs does with a write `{"bip.merge": 1, base?, value}`. */
const merge = page(() => ({ status: 404, body: {} })).store._merge;

/** A bridge's store behind the door, as page_store.rs answers it (set/del/add only: what these tests need; a set
 *  with `bip.merge` merged with what the key holds, as `merge3` there). */
function bridge(start = {}) {
  const s = { rev: 0, gen: "g1", keys: { ...start }, acts: [] };
  const door = (op) => {
    if (op.op === "get") {
      if (op.since === s.rev) return { status: 200, body: { rev: s.rev, gen: s.gen, same: true, write: true } };
      return { status: 200, body: { rev: s.rev, gen: s.gen, keys: JSON.parse(JSON.stringify(s.keys)), acts: [...s.acts], refused: [], write: true } };
    }
    if (s.acts.includes(op.a)) return { status: 200, body: { rev: s.rev, key: op.key, entry: s.keys[op.key] ?? null, acts: [...s.acts], gen: s.gen } };
    if (op.op === "set") {
      let value = op.value;
      if (value && typeof value === "object" && value["bip.merge"] === 1) {
        const had = s.keys[op.key];
        value = merge("base" in value ? value.base : undefined, value.value, had ? had.value : undefined);
      }
      s.keys[op.key] = { value, ver: 1, at: 1, by: "Léa" };
    }
    else if (op.op === "del") delete s.keys[op.key];
    else if (op.op === "add") {
      const e = s.keys[op.key] || (s.keys[op.key] = { items: [] });
      e.items.push({ id: op.id, value: op.value, by: "Léa", at: 1 });
    }
    s.rev++;
    s.acts.push(op.a);
    return { status: 200, body: { rev: s.rev, key: op.key, entry: s.keys[op.key] ?? null, acts: [...s.acts], gen: s.gen } };
  };
  return { s, door, seed: () => ({ rev: s.rev, gen: s.gen, keys: JSON.parse(JSON.stringify(s.keys)), acts: [...s.acts], refused: [], write: true }) };
}

test("localStorage is the page's store: synchronous, like the real one", async () => {
  const b = bridge();
  const p = page(b.door, { seed: b.seed() });
  const ls = p.ls();
  assert.equal(ls.getItem("absent"), null);
  ls.setItem("count", 3);
  assert.equal(ls.getItem("count"), "3", "a number comes back as the string it was");
  ls.setItem("list", JSON.stringify([{ name: "Lait" }]));
  assert.deepEqual(JSON.parse(ls.getItem("list")), [{ name: "Lait" }]);
  ls.setItem("Liste de courses", "pain");   // any key, not only the store's names
  assert.equal(ls.getItem("Liste de courses"), "pain");
  assert.equal(ls.length, 3);
  assert.deepEqual([0, 1, 2].map((i) => ls.key(i)).sort(), ["Liste de courses", "count", "list"]);
  ls.removeItem("count");
  assert.equal(ls.getItem("count"), null);
  ls.theme = "dark";   // named properties, as a real Storage
  assert.equal(ls.getItem("theme"), "dark");
  assert.equal(ls.theme, "dark");
  assert.ok(Object.keys(ls).includes("theme"));
  assert.ok(ls.hasOwnProperty("theme") && !ls.hasOwnProperty("absent"), "as pages test it");
  assert.equal(String(ls), "[object Storage]");
  ls.clear();
  assert.equal(ls.length, 0);
  assert.equal(p.window.sessionStorage.getItem("x"), null, "sessionStorage works too (in the page only)");
});

test("each value comes back exactly as it was set", async () => {
  const b = bridge();
  const p = page(b.door, { seed: b.seed() });
  await p.touch();
  for (const text of ["5", "5.0", '"x"', "x", "true", "null", "[1,2]", '{"a":1}', '{ "a": 1 }', "", "  7", "1e3"]) {
    p.ls().setItem("k", text);
    assert.equal(p.ls().getItem("k"), text, `« ${text} » in the page`);
    await p.advance(500);
    const again = page(b.door, { seed: b.seed() });
    assert.equal(again.ls().getItem("k"), text, `« ${text} » after reopening`);
  }
});

test("the store's snapshot in the page answers at once, before any read through the door", async () => {
  const b = bridge({ count: { value: 7 }, list: { value: [{ name: "Pain" }] } });
  const p = page(b.door, { seed: b.seed() });
  assert.equal(p.ls().getItem("count"), "7");
  assert.equal(p.store.get("count"), 7);
  assert.deepEqual(JSON.parse(p.ls().getItem("list")), [{ name: "Pain" }]);
  assert.equal(p.store.state, "saved", "loaded from the snapshot, not « loading »");
});

test("a write made when the page opens is kept in the page, then sent at the person's first touch, never before", async () => {
  const b = bridge();
  const p = page(b.door, { seed: b.seed() });
  // the page starts its data as models do: on opening
  if (!p.ls().getItem("items")) p.ls().setItem("items", JSON.stringify(["Lait", "Pain"]));
  p.store.set("opened", 1);
  await p.advance(30_000);
  assert.deepEqual(p.writes(), [], "nothing left the page before a gesture");
  assert.deepEqual(JSON.parse(p.ls().getItem("items")), ["Lait", "Pain"], "shown in the page meanwhile");
  assert.ok(!p.notes.some((n) => /Pas encore|Pas enregistré/.test(n)), `no alarm while it waits: ${JSON.stringify(p.notes)}`);
  await p.touch();
  await p.advance(1000);
  assert.deepEqual(p.writes().map((w) => w.op.key).sort(), ["items", "opened"]);
  assert.deepEqual(plain(b.s.keys.items.value), ["Lait", "Pain"]);
  const again = page(b.door, { seed: b.seed() });
  assert.deepEqual(JSON.parse(again.ls().getItem("items")), ["Lait", "Pain"], "there after reopening");
});

test("writes waiting for the first touch go as one per key (a page that saves at each draw)", async () => {
  const b = bridge();
  const p = page(b.door, { seed: b.seed() });
  for (let n = 0; n < 50; n++) p.ls().setItem("n", n);
  await p.touch();
  await p.advance(2000);
  assert.equal(p.writes().length, 1);
  assert.equal(b.s.keys.n.value, 49);
});

test("without the snapshot (an older bridge) the page still reads and keeps what the door gives", async () => {
  const b = bridge({ count: { value: 2 } });
  const p = page(b.door);
  p.ls().getItem("count");   // starts the store
  await p.advance(200);
  assert.equal(p.ls().getItem("count"), "2");
});

test("two people at once: the other's line is kept when the page writes its whole list", async () => {
  const b = bridge({ depenses: { value: [{ what: "Gîte", cents: 48000 }] } });
  const alex = page(b.door, { seed: b.seed() });
  const lea = page(b.door, { seed: b.seed() });
  await alex.touch();
  await lea.touch();
  const mine = JSON.parse(alex.ls().getItem("depenses"));
  const hers = JSON.parse(lea.ls().getItem("depenses"));
  mine.push({ what: "Resto", cents: 4250 });
  alex.ls().setItem("depenses", JSON.stringify(mine));
  await alex.advance(1000);
  hers.push({ what: "Essence", cents: 6000 });   // her page still has the list as it opened
  lea.ls().setItem("depenses", JSON.stringify(hers));
  await lea.advance(1000);
  const kept = b.s.keys.depenses.value.map((d) => d.what);
  assert.deepEqual(plain(kept.sort()), ["Essence", "Gîte", "Resto"], "nobody's line lost");
  const reopened = page(b.door, { seed: b.seed() });
  assert.equal(JSON.parse(reopened.ls().getItem("depenses")).length, 3);
});

test("two people at once on a counter and on scores: both taps count", async () => {
  const b = bridge({ count: { value: 5 }, scores: { value: { Alex: 3, Léa: 2 } } });
  const alex = page(b.door, { seed: b.seed() });
  const lea = page(b.door, { seed: b.seed() });
  await alex.touch();
  await lea.touch();
  alex.ls().setItem("count", Number(alex.ls().getItem("count")) + 1);
  const s1 = JSON.parse(alex.ls().getItem("scores")); s1.Alex += 1; alex.ls().setItem("scores", JSON.stringify(s1));
  await alex.advance(1000);
  lea.ls().setItem("count", Number("5") + 1);   // her page's count, as it opened
  const s2 = { Alex: 3, Léa: 2 }; s2.Léa += 1; lea.ls().setItem("scores", JSON.stringify(s2));
  await lea.advance(1000);
  assert.equal(b.s.keys.count.value, 7);
  assert.deepEqual(plain(b.s.keys.scores.value), { Alex: 4, Léa: 3 });
});

test("lines with ids: an edit and a removal by one, an addition by the other, all kept", async () => {
  const start = [{ id: 1, name: "Lait", done: false }, { id: 2, name: "Pain", done: false }, { id: 3, name: "Œufs", done: false }];
  const b = bridge({ courses: { value: start } });
  const a = page(b.door, { seed: b.seed() });
  const c = page(b.door, { seed: b.seed() });
  await a.touch();
  await c.touch();
  const mine = JSON.parse(a.ls().getItem("courses"));
  mine[0].done = true;
  a.ls().setItem("courses", JSON.stringify(mine.filter((i) => i.id !== 3)));
  await a.advance(1000);
  const hers = JSON.parse(c.ls().getItem("courses"));
  hers.unshift({ id: 4, name: "Pommes", done: false });
  c.ls().setItem("courses", JSON.stringify(hers));
  await c.advance(1000);
  assert.deepEqual(plain(b.s.keys.courses.value), [{ id: 4, name: "Pommes", done: false }, { id: 1, name: "Lait", done: true },
    { id: 2, name: "Pain", done: false }]);
});

test("another's change reaches an open page: localStorage has it and a « storage » event says it", async () => {
  const b = bridge({ courses: { value: ["Lait"] } });
  const p = page(b.door, { seed: b.seed() });
  const heard = [];
  p.on("storage", (e) => heard.push([e.key, e.oldValue, e.newValue]));
  p.ls().getItem("courses");
  b.door({ op: "set", key: "courses", value: ["Lait", "Pain"], a: "other-1" });
  await p.advance(6000);
  assert.deepEqual(JSON.parse(p.ls().getItem("courses")), ["Lait", "Pain"]);
  assert.deepEqual(heard, [["courses", '["Lait"]', '["Lait","Pain"]']]);
});

test("a refusal shows: too big for the store (and the check reads it), a read-only page, the bridge's limit", async () => {
  const b = bridge();
  const p = page(b.door, { seed: b.seed() });
  await p.touch();
  p.ls().setItem("big", "x".repeat(40_000));
  assert.equal(p.ls().getItem("big").length, 40_000, "the page goes on with it");
  assert.ok(p.notes.some((n) => n.startsWith("Pas enregistré")), JSON.stringify(p.notes));
  assert.deepEqual(plain(p.store.refusals), ["too_big"]);
  await p.advance(1000);
  assert.ok(!("big" in b.s.keys), "never sent");

  const ro = page(b.door, { seed: { ...b.seed(), write: false } });
  await ro.touch();
  ro.ls().setItem("n", 1);
  assert.equal(ro.ls().getItem("n"), "1", "kept in the page while it is open");
  assert.ok(ro.notes.some((n) => n.startsWith("Lecture seule")), JSON.stringify(ro.notes));
  await ro.advance(1000);
  assert.deepEqual(ro.writes(), []);
  assert.deepEqual(plain(ro.store.refusals), ["read_only"]);

  const full = page((op) => (op.op === "get" ? b.door(op) : { status: 413, body: { code: "store_full", detail: "full" } }),
                    { seed: b.seed() });
  await full.touch();
  full.ls().setItem("n", 1);
  await full.advance(1000);
  assert.ok(full.notes.some((n) => n.startsWith("Pas enregistré")), JSON.stringify(full.notes));
  assert.deepEqual(plain(full.store.refusals), ["store_full"]);
});

test("the kit's own keys and the bridge's never show as the page's localStorage", async () => {
  const b = bridge({ "bip.f.x1": { value: { f: "#nom", v: "Léa" } }, "_src.prix": { value: 1 }, total: { value: 3 } });
  const p = page(b.door, { seed: b.seed() });
  assert.equal(p.ls().length, 1);
  assert.equal(p.ls().key(0), "total");
  assert.equal(p.ls().getItem("bip.f.x1"), null);
});

test("the kit merges a whole value as the bridge does (the shared cases)", () => {
  const vectors = JSON.parse(fs.readFileSync(path.join(REPO, "bridge-rs/tests_kit/merge-vectors.json"), "utf8"));
  assert.ok(vectors.cases.length >= 20);
  for (const c of vectors.cases) {
    const got = merge("base" in c ? c.base : undefined, "mine" in c ? c.mine : undefined, "theirs" in c ? c.theirs : undefined);
    assert.deepEqual(got === undefined ? undefined : plain(got), c.want, c.name);
  }
});
