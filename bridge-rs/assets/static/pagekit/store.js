// BipAgents page kit, its store (pages.rs puts it inline right after kit.js in a page that may keep something: one
// that uses Bip, localStorage or has fields): what the page keeps, kept by the bridge beside it (page_store.rs).
(function () {
  "use strict";
  if (!window.Bip || window.Bip.store) return;
  var doc = document, root = doc.documentElement;
  var lang = () => root.lang || navigator.language || "en";
  var ANDROID = /Android/i.test(navigator.userAgent || "");
  var own = (o, k) => o != null && Object.prototype.hasOwnProperty.call(o, k);
  var isObj = v => v !== null && typeof v === "object" && !Array.isArray(v);
  var map = () => Object.create(null);
  var whole = (n, cap) => typeof n === "number" && isFinite(n) && Math.floor(n) === n && Math.abs(n) < cap;
  function setProp(o, k, v) {
    if (k === "__proto__") Object.defineProperty(o, k, { value: v, writable: true, enumerable: true, configurable: true });
    else o[k] = v;
  }

  // -- Merging a whole value with what others wrote meanwhile (page_store.rs `merge3`, the same rules; the shared
  // cases: tests_kit/merge-vectors.json) ----------------------------------------------------------------------------
  // base: what the page last read or wrote of a key; mine: what it writes now; theirs: what the bridge has. Each
  // side's changes are kept: an object key by key, lines by their id (else as values; colliding new ids both stay),
  // a counter's step when both sides moved it by one (+1 or -1, |n| < 1e9: two +1 at once give +2; Alex 30/11), anything
  // else the page's (the last value: a wizard's step, a rating, a setting). `undefined`: no such key.
  function canon(v) {
    if (v === undefined) return "~";
    if (v === null || typeof v !== "object") return JSON.stringify(v);
    if (Array.isArray(v)) return "[" + v.map(canon).join(",") + "]";
    return "{" + Object.keys(v).sort().map(k => JSON.stringify(k) + ":" + canon(v[k])).join(",") + "}";
  }
  var ID_FIELDS = ["id", "uuid", "key", "_id"];
  function idField(lists) {
    for (var c = 0; c < ID_FIELDS.length; c++) {
      var f = ID_FIELDS[c], fit = true, any = false;
      for (var l = 0; l < lists.length && fit; l++) {
        var ids = map();
        for (var i = 0; i < lists[l].length; i++) {
          var x = lists[l][i], t = isObj(x) ? typeof x[f] : "";
          if ((t !== "string" && t !== "number") || own(ids, String(x[f]))) { fit = false; break; }
          ids[String(x[f])] = 1;
          any = true;
        }
      }
      if (fit && any) return f;
    }
    return null;
  }
  function mergeLists(base, mine, theirs) {
    var f = idField([base, mine, theirs]), out = [], insert = [], mineItems = mine, keyOf;
    if (f) {
      keyOf = x => String(x[f]);
      var index = list => { var m = map(); list.forEach(x => { m[keyOf(x)] = x; }); return m; };
      var B = index(base), M = index(mine), T = index(theirs), used = map(), maxNum = 0;
      [base, mine, theirs].forEach(list => {
        list.forEach(x => {
          used[keyOf(x)] = 1;
          if (whole(x[f], 1e15) && x[f] > maxNum) maxNum = x[f];
        });
      });
      theirs.forEach(t => {
        var k = keyOf(t);
        // the page took it away
        if (own(B, k) && !own(M, k)) return;
        out.push(own(B, k) && own(M, k) ? merge3(B[k], M[k], t) : t);
      });
      // the page's new ones (colliding new additions keep both with a fresh id; identical duplicates stay once)
      mineItems = mine.slice();
      insert = mine.map((m, idx) => {
        var k = keyOf(m);
        if (own(T, k)) {
          if (!own(B, k) && canon(m) !== canon(T[k])) {
            var fresh;
            if (whole(m[f], 1e15)) {
              var n = maxNum + 1;
              while (own(used, String(n))) n++;
              maxNum = n;
              used[String(n)] = 1;
              fresh = n;
            } else {
              var s = 2, cand = k + "-" + s;
              while (own(used, cand)) { s++; cand = k + "-" + s; }
              used[cand] = 1;
              fresh = cand;
            }
            var cloned = {};
            Object.keys(m).forEach(p => { setProp(cloned, p, m[p]); });
            setProp(cloned, f, fresh);
            mineItems[idx] = cloned;
            return true;
          }
          return false;
        }
        return !(own(B, k) && canon(B[k]) === canon(m));
      });
    } else {
      keyOf = canon;
      var count = list => { var c = map(); list.forEach(x => { var k = canon(x); c[k] = (c[k] || 0) + 1; }); return c; };
      var Bc = count(base), Mc = count(mine), gone = map(), k;
      for (k in Bc) if (Bc[k] > (Mc[k] || 0)) gone[k] = Bc[k] - (Mc[k] || 0);
      theirs.forEach(t => { var c = canon(t); if (gone[c] > 0) { gone[c]--; return; } out.push(t); });
      var Oc = count(out), need = map();
      for (k in Mc) need[k] = Math.max(0, Math.min(Mc[k] - (Bc[k] || 0), Mc[k] - (Oc[k] || 0)));
      insert = mine.map(x => { var c = canon(x); if (need[c] > 0) { need[c]--; return true; } return false; });
    }
    // each new one after the one before it in the page's list (else first): a line pushed stays last, one put on top
    // stays on top
    var have = map(), after = map(), last = "";
    after[""] = [];
    out.forEach(o => { have["k" + keyOf(o)] = 1; });
    mineItems.forEach((m, i) => {
      if (insert[i]) { (after[last] = after[last] || []).push(m); return; }
      if (own(have, "k" + keyOf(m))) last = "k" + keyOf(m);
    });
    var result = after[""].slice(), done = map();
    out.forEach(o => {
      result.push(o);
      var k = "k" + keyOf(o);
      if (own(after, k) && !done[k]) { done[k] = 1; result.push.apply(result, after[k]); }
    });
    return result;
  }
  function merge3(base, mine, theirs) {
    var b = canon(base);
    if (canon(mine) === b) return theirs;
    if (canon(theirs) === b) return mine;
    if (isObj(mine) && isObj(theirs) && (base === undefined || isObj(base))) {
      var from = isObj(base) ? base : {}, out = {};
      Object.keys(theirs).concat(Object.keys(mine).filter(k => !own(theirs, k))).forEach(k => {
        var r = merge3(own(from, k) ? from[k] : undefined, own(mine, k) ? mine[k] : undefined, own(theirs, k) ? theirs[k] : undefined);
        if (r !== undefined) setProp(out, k, r);
      });
      return out;
    }
    if (Array.isArray(mine) && Array.isArray(theirs) && (base === undefined || Array.isArray(base))) {
      return mergeLists(Array.isArray(base) ? base : [], mine, theirs);
    }
    if (whole(base, 1e9) && whole(mine, 1e9) && whole(theirs, 1e9) && Math.abs(mine - base) === 1 && Math.abs(theirs - base) === 1) return theirs + mine - base;
    return mine;
  }

  // -- Pages that remember (bridge page_store.rs, 15/11), by default (1.2, 29/11) -----------------------------------
  // Bip.store: what the page keeps, kept by the bridge beside it and seen by everyone who sees the page. The page
  // needs no code of its own for it: window.localStorage is this store (synchronous, as the real one) and the page's
  // fields are kept by themselves (below). Its one door is answered by the app itself (`bipstore:` on the iPhone,
  // `https://bipstore.invalid` on Android): the app adds which page it shows, the page never names one. The bridge
  // puts the store as it stands in the page before its scripts (`<script type="application/json"
  // id="bip-store-seed">`, pages.rs `seeded`), so a read when the page opens answers at once. A write shows at once
  // (the page's own copy on top of what the bridge has), goes in order with an id of its own, and is sent again until
  // the bridge lists that id (`acts`: never counted twice); the page asks for news every few seconds while it is on
  // screen. A write made before the person's first touch waits in the page and goes at that touch: nothing leaves on
  // its own when the page opens (a page can't note who opened it when: review of 15/11). A refusal (read only, a
  // limit) is said by a line in the page, the page goes on with what it wrote, and the bridge's check hears it
  // (`refusals`). Outside the apps (an export, a browser) there is no door: the page works in memory and says so.
  var store = (function () {
    var DOOR = ANDROID ? "https://bipstore.invalid/" : "bipstore://store/";
    var POLL = 5000, WAITING = 30 * 1000, VALUE_MAX = 32 * 1024, KEYS_MAX = 200, STORE_MAX = 256 * 1024, HELD_MAX = 500;
    var KEY = /^[A-Za-z0-9][A-Za-z0-9_.:-]{0,63}$/;
    var LIMITS = ["too_big", "too_many_keys", "store_full", "too_many_items"];
    var server = { rev: -1, keys: {}, acts: [], gen: "", refused: [] };
    var pending = [];
    var listeners = [];
    var mode = "idle", canWrite = true, loaded = false, sending = false, asking = false, again = false, started = false;
    // latest rev from a write, consecutive older reads, trusted gesture, remote listeners
    var newest = -1, stale = 0, gesture = false, held = false;
    var cache = null, note = null, noteTimer = null, retry = null, saidLocal = false, saidReadonly = false;
    var refusals = [], remote = [];
    var readyResolve;
    var ready = new Promise(resolve => { readyResolve = resolve; });
    var WORDS = {
      offline: { fr: "Pas encore enregistré — nouvel essai…", en: "Not saved yet — trying again…",
        de: "Noch nicht gespeichert — neuer Versuch…", es: "Aún no guardado — reintentando…", nl: "Nog niet bewaard — opnieuw…" },
      local: { fr: "Cette page ne garde pas ce que tu tapes ici", en: "This page doesn't keep what you type here",
        de: "Diese Seite behält nicht, was du hier eingibst", es: "Esta página no guarda lo que escribes aquí",
        nl: "Deze pagina bewaart niet wat je hier typt" },
      readonly: { fr: "Lecture seule : rien n'est enregistré", en: "Read only: nothing is saved",
        de: "Nur lesen: nichts wird gespeichert", es: "Solo lectura: no se guarda nada", nl: "Alleen lezen: niets wordt bewaard" },
      refused: { fr: "Pas enregistré", en: "Not saved", de: "Nicht gespeichert", es: "No guardado", nl: "Niet bewaard" },
      full: { fr: "Pas enregistré : trop de données", en: "Not saved: too much data", de: "Nicht gespeichert: zu viele Daten",
        es: "No guardado: demasiados datos", nl: "Niet bewaard: te veel gegevens" },
      unloaded: { fr: "Hors ligne : données pas encore chargées", en: "Offline: the data isn't loaded yet",
        de: "Offline: Daten noch nicht geladen", es: "Sin conexión: datos aún no cargados", nl: "Offline: gegevens nog niet geladen" },
      waiting: { fr: "En attente : sera enregistré au prochain passage", en: "Waiting: saved at the next round",
        de: "Wartet: wird beim nächsten Durchgang gespeichert", es: "En espera: se guardará en la próxima ronda",
        nl: "Wacht: wordt bij de volgende ronde bewaard" },
    };
    var word = key => { var w = WORDS[key]; return w[lang().slice(0, 2).toLowerCase()] || w.en; };
    var copy = v => v === undefined ? undefined : JSON.parse(JSON.stringify(v));
    var same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
    // UTF-8 bytes of JSON text (never a lone surrogate: JSON.stringify escapes them)
    var bytes = text => unescape(encodeURIComponent(text)).length;
    var jbytes = v => bytes(JSON.stringify(v));
    var notify = (cbs, run) => cbs.forEach(fn => { try { run(fn); } catch (e) { setTimeout(() => { throw e; }); } });

    function newId() {
      var out = "", raw = crypto.getRandomValues(new Uint8Array(12));
      for (var i = 0; i < raw.length; i++) out += (raw[i] % 36).toString(36);
      return out + Date.now().toString(36);
    }

    // The small line at the bottom: only when something isn't saved.
    function say(kind) {
      if (!doc.body) return;
      if (!note) {
        note = doc.createElement("div");
        note.id = "bip-store-note";
        note.setAttribute("role", "status");
        // each rule !important (a page's own CSS never hides it), but `display`, set here
        note.style.cssText = ("position:fixed;left:50%;bottom:12px;transform:translateX(-50%);z-index:2147483647;max-width:86vw;" +
          "padding:6px 14px;border-radius:999px;background:rgba(60,60,67,.9);color:#fff;" +
          "font:600 12.5px/1.35 -apple-system,system-ui,sans-serif;text-align:center;pointer-events:none;").replace(/;/g, "!important;") +
          "display:none";
        doc.body.appendChild(note);
      }
      clearTimeout(noteTimer);
      if (!kind) { note.style.display = "none"; return; }
      note.textContent = word(kind);
      note.style.display = "block";
      if (kind === "refused" || kind === "full" || kind === "local") noteTimer = setTimeout(() => say(null), 4000);
    }

    // A write not kept: its code noted (the bridge's check reads them: page_check.js), and a line in the page.
    function refuse(code) {
      if (refusals.indexOf(code) < 0 && refusals.length < 20) refusals.push(code);
      if (code === "read_only") { saidReadonly = true; say("readonly"); return; }
      say(LIMITS.indexOf(code) >= 0 ? "full" : "refused");
    }

    function setMode(next) {
      mode = next;
      if (next === "offline") {
        clearTimeout(noteTimer);
        noteTimer = setTimeout(() => { if (mode === "offline" && unsent()) say("offline"); }, 2000);
      } else if (next === "saved" && note && (note.textContent === word("offline") || note.textContent === word("unloaded"))) {
        say(null);
      }
    }

    // Capture the native UserActivation object and its prototype getter once before page scripts run, so a page
    // cannot spoof `touched()` via Object.defineProperty(navigator, "userActivation", ...) or on UserActivation.prototype.
    var nativeUA = navigator.userActivation;
    var uaProto = nativeUA ? Object.getPrototypeOf(nativeUA) : null;
    var uaDesc = uaProto ? Object.getOwnPropertyDescriptor(uaProto, "hasBeenActive") : null;
    var uaActive = nativeUA && uaDesc && typeof uaDesc.get === "function" ? uaDesc.get.bind(nativeUA) : null;

    // Whether the person did something on the page yet. A browser that can't tell at all (no events: a test's
    // stand-in) writes as before.
    function touched() {
      if (gesture) return true;
      if (uaActive) {
        try { if (uaActive()) return true; } catch (e) {}
      } else if (nativeUA && nativeUA.hasBeenActive) {
        return true;
      }
      return !nativeUA && typeof window.addEventListener !== "function";
    }

    // Writes that could go now and haven't (those waiting for the person's touch are not late).
    function unsent() {
      if (!touched() || held) return false;
      for (var i = 0; i < pending.length; i++) if (!pending[i].sent && !pending[i].stay) return true;
      return false;
    }

    // A localStorage write's value, merged with what the bridge has (`w.ls`); another write's, as written.
    function valueOf(w, entry) {
      if (!w.ls) return w.value;
      var theirs = entry ? (entry.items ? entry.items.map(i => i.value) : entry.value) : undefined;
      return merge3(w.ls.base, w.value, theirs);
    }

    // What the page sees: the bridge's keys, then its own writes not in them yet.
    function current() {
      if (cache) return cache;
      var keys = map();
      for (var k in server.keys) if (own(server.keys, k)) keys[k] = server.keys[k];
      pending.forEach(w => {
        var entry = keys[w.key];
        if (w.op === "set") { keys[w.key] = { value: valueOf(w, server.keys[w.key]), at: w.at / 1000, by: "" }; return; }
        if (w.op === "del") { delete keys[w.key]; return; }
        // a value, not lines: the bridge will say no
        if (entry && !entry.items) return;
        var items = entry ? entry.items.slice() : [];
        if (w.op === "add") {
          if (!items.some(i => i.id === w.id)) items.push({ id: w.id, value: w.value, by: "", at: w.at / 1000 });
        } else if (w.op === "edit") {
          items = items.map(i => i.id === w.id ? { id: i.id, value: w.value, by: i.by, at: w.at / 1000 } : i);
        } else if (w.op === "drop") {
          items = items.filter(i => i.id !== w.id);
        }
        keys[w.key] = { items: items, ver: entry && entry.ver, at: w.at / 1000, by: entry && entry.by };
      });
      cache = keys;
      return keys;
    }

    function tell(keys, mine) {
      if (!loaded || !keys.length) return;
      notify(listeners, cb => cb({ keys: keys.slice(), mine: !!mine }));
    }

    // After any change: what the page sees again, and who listens told which keys changed.
    function changed(update, mine) {
      var before = current();
      update();
      cache = null;
      var after = current(), keys = [];
      var all = map();
      for (var a in before) all[a] = 1;
      for (var b in after) all[b] = 1;
      for (var k in all) if (!same(before[k], after[k])) keys.push(k);
      tell(keys, mine);
      if (!mine && loaded && keys.length) notify(remote, fn => fn(keys, before, after, false));
    }

    // The writes the store now lists (`acts`) or refused for good (`refused`: a friend's, after the owner's bridge
    // took it) leave the page's own copy. A friend's write on its way stays shown, « en attente », as long as it takes
    // (the owner's bridge may be asleep: it is still at the guichet, never announced lost).
    function prune() {
      var acts = server.acts || [], refused = (server.refused || []).map(r => r && r.a);
      var now = Date.now(), lost = false, waiting = false;
      pending = pending.filter(w => {
        if (acts.indexOf(w.a) >= 0) return false;
        if (refused.indexOf(w.a) >= 0) { lost = true; if (w.done) w.done(false); return false; }
        if (w.sent && now - w.at > WAITING) waiting = true;
        return true;
      });
      if (lost) say("refused");
      else if (waiting) say("waiting");
      else if (note && note.textContent === word("waiting")) say(null);
    }

    function tooDeep(v, left) {
      if (left <= 0) return true;
      if (Array.isArray(v)) return v.some(x => tooDeep(x, left - 1));
      if (isObj(v)) return Object.keys(v).some(k => tooDeep(v[k], left - 1));
      return false;
    }

    // A friend's writes still on their way when the page was closed: their app keeps them (the store's `pending`)
    // until the owner's bridge lists or refuses them; the page shows them again, « en attente » (second review).
    function adopt(waiting) {
      (waiting || []).forEach(p => {
        if (!p || !p.a || !p.op || p.op === "get") return;
        if ((server.acts || []).indexOf(p.a) >= 0) return;
        if (pending.some(w => w.a === p.a)) return;
        var w = { op: p.op, key: p.key, a: p.a, at: Date.now(), sent: true };
        if ("value" in p) {
          var v = p.value;
          if (p.op === "set" && isObj(v) && v["bip.merge"] === 1 && "value" in v &&
              Object.keys(v).every(k => k === "bip.merge" || k === "base" || k === "value")) {
            w.value = v.value;
            w.ls = { base: "base" in v ? v.base : undefined };
          } else w.value = v;
        }
        if (p.id) w.id = p.id;
        pending.push(w);
      });
    }

    function ask(op) {
      return fetch(DOOR + "?op=" + encodeURIComponent(JSON.stringify(op)), { cache: "no-store", credentials: "omit" })
        .then(r => r.text().then(t => {
          var body = null;
          try { body = JSON.parse(t); } catch (e) {}
          return { status: r.status, body: body || {} };
        }));
    }

    // The page's writes as they can stand: read only, what the page keeps by itself (localStorage, its fields)
    // stays in the page and Bip.store's writes are refused; no door, they are in memory (said at the first touch).
    function settle() {
      if (!canWrite) {
        var dropped = false;
        pending = pending.filter(w => {
          if (w.sent) return true;
          if (w.ls || w.field) { w.stay = true; return true; }
          if (w.done) w.done(false);
          dropped = true;
          return false;
        });
        cache = null;
        if ((dropped || pending.some(w => w.stay)) && !saidReadonly && touched()) refuse("read_only");
      }
      if (mode === "local" && pending.length) {
        pending.forEach(w => { if (w.done) { w.done(false); w.done = null; } });
        if (!saidLocal && touched()) { saidLocal = true; say("local"); }
      }
    }

    function first() {
      if (loaded) { settle(); return; }
      loaded = true;
      readyResolve(mode);
      // an empty sheet that is only not loaded yet: said, never silent
      if (mode === "offline") say("unloaded");
      settle();
      var keys = Object.keys(current());
      notify(listeners, cb => cb({ keys: keys, mine: false, first: true }));
      notify(remote, fn => fn(keys, {}, current(), true));
    }

    function later() {
      if (retry) return;
      retry = setTimeout(() => { retry = null; pump(); }, 3000);
    }

    function poll() {
      if (mode === "local") return;
      if (asking) { again = true; return; }
      asking = true;
      var op = { op: "get" };
      if (server.rev >= 0) op.since = server.rev;
      ask(op).then(r => {
        asking = false;
        var b = r.body;
        if (r.status === 200 && typeof b.rev === "number") {
          if (b.write === false) canWrite = false;
          // a new store (the page made again, put back)
          var reset = server.gen && b.gen && b.gen !== server.gen;
          // asked before this page's write was in
          if (!reset && b.rev < newest && stale < 1) { stale++; again = true; }
          else if (!b.same && b.keys) {
            stale = 0;
            // older for good: the store started again, taken as it is
            if (reset || b.rev < newest) newest = b.rev;
            changed(() => {
              server = { rev: b.rev, keys: b.keys, acts: b.acts || [], gen: b.gen || "", refused: b.refused || [] };
              adopt(b.pending);
              prune();
            });
          } else stale = 0;
          setMode(!canWrite ? "readonly" : unsent() ? "offline" : "saved");
          first();
          pump();
        } else if (r.status === 404) {
          // no store for this page here (the app's snapshot, a page it can't name)
          mode = "local";
          first();
        } else {
          if (!loaded) { mode = "offline"; first(); }
          setMode("offline");
        }
        if (again) { again = false; setTimeout(poll, 300); }
      }, () => {
        asking = false;
        if (!loaded) { mode = "local"; first(); } else if (mode !== "local") setMode("offline");
      });
    }

    function pump() {
      if (sending || held || mode === "local" || mode === "readonly" || !loaded || !touched()) return;
      var w = null;
      for (var i = 0; i < pending.length; i++) if (!pending[i].sent && !pending[i].stay) { w = pending[i]; break; }
      if (!w) return;
      var op = { op: w.op, key: w.key, a: w.a }, merged = null, wrapped = false;
      if (w.ls && w.op === "set") {
        // the page's whole value and what it started from: the bridge merges it with what it has then (others may
        // have written meanwhile; page_store.rs `merge3`), else (too big or too deep together) merged here
        var have = server.keys[w.key];
        merged = valueOf(w, have);
        if (have && !have.items && canon(have.value) === canon(merged)) {
          // the bridge has it already
          changed(() => { pending.splice(pending.indexOf(w), 1); }, true);
          if (w.done) w.done(true);
          setTimeout(pump);
          return;
        }
        var together = { "bip.merge": 1, value: w.value };
        if (w.ls.base !== undefined) together.base = w.ls.base;
        if (!w.plain && jbytes(together) <= VALUE_MAX && !tooDeep(together, 16)) {
          op.value = together;
          wrapped = true;
        } else op.value = merged;
      } else if ("value" in w) op.value = w.value;
      if (w.id) op.id = w.id;
      sending = true;
      w.inflight = true;
      ask(op).then(r => {
        sending = false;
        w.inflight = false;
        var b = r.body;
        if (r.status === 200 && "entry" in b) {
          changed(() => {
            if (b.entry === null) delete server.keys[b.key]; else server.keys[b.key] = b.entry;
            if (b.rev === server.rev + 1 && (!b.gen || !server.gen || b.gen === server.gen)) { server.rev = b.rev; if (b.gen) server.gen = b.gen; }
            else setTimeout(poll);
            newest = Math.max(newest, b.rev);
            if (b.acts) server.acts = b.acts;
            if (pending.indexOf(w) >= 0 && server.acts.indexOf(w.a) < 0) pending.splice(pending.indexOf(w), 1);
            prune();
          });
          if (w.done) w.done(true);
          setMode(unsent() ? "offline" : "saved");
        } else if (r.status === 202) {
          // a friend's: on its way, back with the page's next version
          w.sent = true;
          if (w.done) w.done(true);
          setMode(unsent() ? "offline" : "saved");
        } else if (r.status === 429 || r.status >= 500 || r.status === 0) {
          setMode("offline");
          later();
          return;
        } else if (b.code === "shared_read_only") {
          canWrite = false;
          setMode("readonly");
          settle();
          if (!saidReadonly) refuse("read_only");
        } else if (b.code === "no_touch") {
          // the app saw no touch nor typing in the page just before (Alex 30/11): it goes at the person's next one
          held = true;
        } else if (wrapped && b.code === "too_big" && jbytes(merged) < jbytes(op.value)) {
          // friend 1 KB sealed cap may reject bip.merge while plain merged fits: retry once unwrapped
          w.plain = true;
        } else {
          var code = String(b.code || "refused");
          // what the page keeps by itself stays in the page (it goes on with it); a Bip.store write leaves
          if (w.ls || w.field) { w.stay = true; cache = null; } else changed(() => { pending.splice(pending.indexOf(w), 1); });
          if (!(w.op === "drop" && code === "no_line")) refuse(code);
          if (w.done) w.done(false);
        }
        pump();
      }, () => {
        sending = false;
        w.inflight = false;
        setMode("offline");
        later();
      });
    }

    function start() {
      if (started) return;
      started = true;
      if (mode === "idle") mode = "loading";
      poll();
      setInterval(() => { if (doc.visibilityState !== "hidden") { poll(); pump(); } }, POLL);
      if (doc.addEventListener) doc.addEventListener("visibilitychange", () => { if (doc.visibilityState !== "hidden") poll(); });
    }

    // The person's touch: what the page wrote before it goes now (never input/click: execCommand('insertText') fires a
    // trusted input event without user activation). The app's door takes a write only just after a real touch or typing
    // in the page (PageStoreDoor, Alex 30/11): one it refused (`held`) goes at the next.
    if (typeof window.addEventListener === "function") {
      ["pointerdown", "touchstart", "mousedown", "keydown"].forEach(type => {
        window.addEventListener(type, e => {
          if (!e || e.isTrusted !== true) return;
          gesture = true;
          held = false;
          setTimeout(pump);
        }, true);
      });
    }

    // The bridge's snapshot, in the page before this script (pages.rs `seeded`): the data at once, read through the
    // door after for what changed since.
    (function seed() {
      var el = doc.getElementById ? doc.getElementById("bip-store-seed") : null;
      if (!el || el.type !== "application/json") return;
      var s = null;
      try { s = JSON.parse(el.textContent); } catch (e) { return; }
      if (!s || typeof s.rev !== "number" || !isObj(s.keys)) return;
      server = { rev: s.rev, keys: s.keys, acts: Array.isArray(s.acts) ? s.acts : [], gen: s.gen || "",
                 refused: Array.isArray(s.refused) ? s.refused : [] };
      if (s.write === false) canWrite = false;
      mode = canWrite ? "saved" : "readonly";
      loaded = true;
      readyResolve(mode);
    })();

    // A write: its promise says true once the bridge has it (a friend's: once it is on its way), false when it
    // can't be kept (refused, too big, read only, no door): the page never has to catch anything. Made before the
    // person's first touch, it waits in the page (shown) and goes at that touch. What the page keeps by itself
    // (`w.ls`: localStorage, `w.field`: a field) stays in the page when it can't be kept, and the page goes on.
    function write(w) {
      start();
      var mineKept = !!(w.ls || w.field);
      if (!KEY.test(String(w.key))) { refuse("key"); return Promise.resolve(false); }
      var code = null;
      if ("value" in w) {
        var text = JSON.stringify(w.value);
        if (text === undefined) { refuse("value"); return Promise.resolve(false); }
        w.value = JSON.parse(text);
        if (bytes(text) > VALUE_MAX) code = "too_big";
      }
      if (!code && !canWrite) {
        if (!mineKept) { if (touched()) refuse("read_only"); return Promise.resolve(false); }
        code = "read_only";
      }
      var all = current();
      if (!code && (w.op === "set" || w.op === "add") && !own(all, w.key) && Object.keys(all).length >= KEYS_MAX) code = "too_many_keys";
      if (!code && "value" in w) {
        var prev = 0;
        if (w.op === "set" && own(all, w.key)) prev = jbytes(all[w.key]);
        else if (w.op === "edit" && all[w.key] && all[w.key].items) {
          var old = all[w.key].items.filter(i => i.id === w.id)[0];
          if (old) prev = jbytes(old.value);
        }
        if (jbytes(all) - prev + jbytes(w.value) > STORE_MAX) code = "store_full";
      }
      if (code && !mineKept) { refuse(code); return Promise.resolve(false); }
      w.a = newId();
      w.at = Date.now();
      if (code) w.stay = true;
      var done = new Promise(resolve => { w.done = resolve; });
      var earlier = [], kept = false;
      changed(() => {
        // a value written again before the last one went: one write (a page that saves at each draw)
        if (w.op === "set" || w.op === "del") {
          pending = pending.filter(p => {
            if (p.key !== w.key || p.sent || p.inflight || (p.op !== "set" && p.op !== "del")) return true;
            earlier.push(p);
            return false;
          });
          if (w.ls && earlier.length && earlier[0].ls) w.ls.base = earlier[0].ls.base;
        }
        if (pending.length >= HELD_MAX) return;
        pending.push(w);
        kept = true;
      }, true);
      earlier.forEach(p => {
        var mine = w.done, theirs = p.done;
        w.done = ok => { if (theirs) theirs(ok); if (mine) mine(ok); };
      });
      if (!kept) { refuse("too_many"); w.done(false); return done; }
      if (code) {
        if (code === "read_only") { if (!saidReadonly && touched()) refuse(code); }
        else refuse(code);
        w.done(false);
        return done;
      }
      if (mode === "local") {
        if (!saidLocal && touched()) { saidLocal = true; say("local"); }
        w.done(false);
      } else pump();
      return done;
    }

    function entry(key) { start(); return current()[key]; }

    // -- window.localStorage: the page's store, synchronous ----------------------------------------------------------
    // Any key: one of the store's names as it is; another (spaces, accents, « my-app/state ») under `ls.h<hash>`, its
    // name kept in its value ({bipKey, value}). A value kept as JSON when it reads back exactly (« 5 », « [1,2] »:
    // the agent and Bip.store see data), else as the text it is. The kit's own keys (`bip.…`, the fields) and the
    // bridge's (`_…`) are never the page's localStorage.
    function hash(text) {
      var h1 = 0x811c9dc5, h2 = 0x01000193;
      for (var i = 0; i < text.length; i++) {
        var c = text.charCodeAt(i);
        h1 = Math.imul(h1 ^ c, 16777619) >>> 0;
        h2 = Math.imul(h2 + c, 2246822519) >>> 0;
      }
      return h1.toString(36) + h2.toString(36);
    }
    var lsKey = name => KEY.test(name) && name.indexOf("bip.") !== 0 && name.indexOf("ls.h") !== 0 ? name : "ls.h" + hash(name);
    var lsInner = (value, name, key) => key === name ? value : isObj(value) && value.bipKey === name ? value.value : undefined;
    var lsWrap = (value, name, key) => key === name || value === undefined ? value : { bipKey: name, value: value };
    var lsNameOf = (key, e) => key.charAt(0) === "_" || key.indexOf("bip.") === 0 ? null : key.indexOf("ls.h") === 0
      ? (e && !e.items && isObj(e.value) && typeof e.value.bipKey === "string" ? e.value.bipKey : null) : key;
    function encode(text) {
      try {
        var v = JSON.parse(text);
        if (typeof v !== "string" && JSON.stringify(v) === text) return v;
      } catch (e) {}
      return text;
    }
    var decode = v => v === undefined ? null : typeof v === "string" ? v : JSON.stringify(v);
    var inner = (e, name, key) => !e ? undefined : e.items ? e.items.map(i => i.value) : lsInner(e.value, name, key);
    // per key, what the page last read or wrote (what its next write is merged from)
    var known = map();
    var lsValue = (key, name) => inner(current()[key], name, key);
    var lsNames = () => {
      var all = current(), out = [];
      for (var k in all) { var n = lsNameOf(k, all[k]); if (n !== null) out.push(n); }
      return out;
    };
    var local = {
      getItem: name => {
        start();
        name = String(name);
        var key = lsKey(name), v = lsValue(key, name);
        known[key] = copy(lsWrap(v, name, key));
        return decode(v);
      },
      setItem: (name, text) => {
        start();
        name = String(name);
        text = String(text);
        var key = lsKey(name), mine = encode(text), now = lsValue(key, name);
        var base = own(known, key) ? known[key] : copy(lsWrap(now, name, key));
        known[key] = copy(lsWrap(mine, name, key));
        if (canon(now) === canon(mine)) return;
        write({ op: "set", key: key, value: lsWrap(mine, name, key), ls: { base: base } });
      },
      removeItem: name => {
        start();
        name = String(name);
        var key = lsKey(name);
        known[key] = undefined;
        if (lsValue(key, name) === undefined) return;
        write({ op: "del", key: key, ls: { base: undefined } });
      },
      clear: () => lsNames().forEach(n => local.removeItem(n)),
      key: i => { var names = lsNames(); return i >= 0 && i < names.length ? names[i] : null; },
    };
    var METHODS = ["getItem", "setItem", "removeItem", "clear", "key"];
    // A Storage as pages use it: its methods, `length`, and each key as a property (localStorage.theme = "dark").
    function storage(api, names, has) {
      return new Proxy(Object.create(null), {
        get: (t, p) => {
          if (typeof p === "symbol") return undefined;
          if (METHODS.indexOf(p) >= 0) return api[p];
          if (p === "length") return names().length;
          if (has(p)) return api.getItem(p);
          if (p === "hasOwnProperty") return k => has(k);
          if (p === "toString") return () => "[object Storage]";
          return p in Object.prototype ? Object.prototype[p] : undefined;
        },
        set: (t, p, v) => { if (typeof p !== "symbol" && METHODS.indexOf(p) < 0 && p !== "length") api.setItem(p, v); return true; },
        deleteProperty: (t, p) => { if (typeof p !== "symbol") api.removeItem(p); return true; },
        has: (t, p) => typeof p !== "symbol" && (METHODS.indexOf(p) >= 0 || p === "length" || has(p)),
        ownKeys: () => names(),
        getOwnPropertyDescriptor: (t, p) => typeof p === "symbol" || !has(p) ? undefined : { value: api.getItem(p), writable: true, enumerable: true, configurable: true },
        defineProperty: (t, p, d) => { if (typeof p !== "symbol" && "value" in d) api.setItem(p, d.value); return true; },
      });
    }
    var localArea = storage(local, lsNames, p => lsValue(lsKey(String(p)), String(p)) !== undefined);
    // sessionStorage: in the page only (gone when it closes, as the real one)
    var kept = map(), keptNames = [];
    var session = {
      getItem: n => (n = String(n), own(kept, n) ? kept[n] : null),
      setItem: (n, v) => { n = String(n); if (!own(kept, n)) keptNames.push(n); kept[n] = String(v); },
      removeItem: n => { n = String(n); if (own(kept, n)) { delete kept[n]; keptNames.splice(keptNames.indexOf(n), 1); } },
      clear: () => { kept = map(); keptNames = []; },
      key: i => i >= 0 && i < keptNames.length ? keptNames[i] : null,
    };
    var sessionArea = storage(session, () => keptNames.slice(), p => own(kept, String(p)));
    function install(name, area) {
      try {
        Object.defineProperty(window, name, { configurable: true, enumerable: true, get: () => area, set: () => {} });
      } catch (e) {}
    }
    install("localStorage", localArea);
    install("sessionStorage", sessionArea);

    // Others' changes reach an open page: a « storage » event for each of its keys, as between two tabs.
    remote.push((keys, before, after, firstLoad) => {
      if (firstLoad || typeof window.dispatchEvent !== "function") return;
      keys.forEach(k => {
        var name = lsNameOf(k, after[k] || before[k]);
        if (name === null) return;
        var oldValue = decode(inner(before[k], name, k)), newValue = decode(inner(after[k], name, k));
        if (oldValue === newValue) return;
        var ev;
        try { ev = new Event("storage"); } catch (e) { ev = doc.createEvent("Event"); ev.initEvent("storage", false, false); }
        try {
          Object.defineProperties(ev, { key: { value: name }, oldValue: { value: oldValue }, newValue: { value: newValue },
                                        storageArea: { value: localArea }, url: { value: String((window.location || {}).href || "") } });
        } catch (e) {}
        window.dispatchEvent(ev);
      });
    });

    var api = {
      get: key => {
        var e = entry(key);
        return !e ? undefined : e.items ? e.items.map(i => copy(i.value)) : copy(e.value);
      },
      items: key => {
        var e = entry(key);
        return e && e.items ? e.items.map(i => ({ id: i.id, value: copy(i.value), by: i.by || "", at: i.at })) : [];
      },
      list: () => {
        start();
        var all = current(), out = {};
        for (var k in all) out[k] = all[k].items ? all[k].items.map(i => copy(i.value)) : copy(all[k].value);
        return out;
      },
      keys: () => (start(), Object.keys(current())),
      set: (key, value) => write({ op: "set", key: key, value: value }),
      del: key => write({ op: "del", key: key }),
      add: (key, value) => { var w = { op: "add", key: key, id: newId(), value: value }; write(w); return w.id; },
      edit: (key, id, value) => write({ op: "edit", key: key, id: String(id), value: value }),
      drop: (key, id) => write({ op: "drop", key: key, id: String(id) }),
      onChange: cb => {
        start();
        if (typeof cb !== "function") return;
        listeners.push(cb);
        if (loaded) setTimeout(() => cb({ keys: Object.keys(current()), mine: false, first: true }));
      },
      get ready() { start(); return ready; },
      get state() { return mode; },
      get canWrite() { return canWrite; },
      // The codes of the writes this page could not keep (a limit, read only): the bridge's check reads them.
      get refusals() { return refusals.slice(); },
    };
    // the merge itself (the kit's tests check it against the bridge's: tests_kit/merge-vectors.json)
    Object.defineProperty(api, "_merge", { value: merge3 });
    // what the fields below need of the store (not the page's API)
    Object.defineProperty(api, "_kit", { configurable: true, value: {
      start: start, entry: key => current()[key], loaded: () => loaded, write: write,
      remote: remote, hash: hash,
    } });
    return api;
  })();

  window.Bip.store = store;

  // -- The page's fields, kept by themselves ------------------------------------------------------------------------
  // Each field of the page's own HTML (input, textarea, select, a checkbox, a contenteditable) is kept in the store
  // as the person changes it (`bip.f.<hash>`: {f: which field, v: its value}), and put back when the page opens again
  // while the field is still as the HTML wrote it (everyone who sees the page sees it). Known by its id, else its
  // name, else its place among the others with its label. Never: a password, a card number or a one-time code (by
  // type or autocomplete), a hidden, disabled or read-only field, nor a field the page's own script made (the page
  // draws those from what it keeps). What is put back is text in a field's value, never HTML; only a box, a choice or
  // a list (whose values the page's own HTML fixes) tells the page it changed.
  var kit = store._kit;
  delete store._kit;
  (function fields() {
    if (!doc.querySelectorAll || typeof MutationObserver !== "function" || typeof WeakSet !== "function" || !window.Element) return;
    var FIELD = "input,textarea,select,[contenteditable]", MAX = 60, TEXT_MAX = 8000;
    var ctrl = !!(doc.querySelector && doc.querySelector('meta[name="bip-fields"][content="controls"]'));
    var def = Object.defineProperty, gopd = Object.getOwnPropertyDescriptor;
    var arr = a => [].slice.call(a), on = (t, fn) => doc.addEventListener(t, fn, true);
    var made = new WeakSet(), looked = new WeakSet();
    var list = [], byId = map(), byKey = map(), later = [], places = 0, opened = false, timers = map();

    // what the page's script makes is its own (never kept here)
    var qsa = (n, s) => n && n.querySelectorAll ? arr(n.querySelectorAll(s || FIELD)) : [];
    var markNew = (where, before) => qsa(where).forEach(f => { if (before.indexOf(f) < 0) made.add(f); });
    var markIn = n => {
      if (!n || !n.nodeType) return;
      if (n.nodeType === 1) made.add(n);
      if (n.content) markIn(n.content);
      qsa(n, "template").forEach(t => markIn(t.content));
      qsa(n).forEach(f => made.add(f));
    };
    var wrapFn = (p, n, mk) => {
      var d = p && gopd(p, n), orig = d && d.value;
      if (typeof orig === "function") def(p, n, { configurable: true, writable: true, enumerable: d.enumerable, value: mk(orig) });
    };
    var wrap = (p, n, then) => wrapFn(p, n, orig => function () {
      var out = orig.apply(this, arguments);
      try { then.call(this, out, arguments); } catch (e) {}
      return out;
    });
    // a call that adds HTML beside or inside an element: the fields it made, those its place didn't have before
    var wrapAdd = (p, n, scope) => wrapFn(p, n, orig => function (w) {
      var pl = scope.call(this, w), b = qsa(pl), out = orig.apply(this, arguments);
      try { markNew(pl, b); } catch (e) {}
      return out;
    });
    var wrapProp = (p, n, mk) => {
      var d = p && gopd(p, n);
      if (d && typeof d.set === "function") def(p, n, { configurable: true, enumerable: d.enumerable, get: d.get, set: mk(d.set) });
    };
    var wrapSet = (p, n, scope) => wrapProp(p, n, set => function (v) {
      var w = scope(this), b = qsa(w);
      set.call(this, v);
      try { markNew(w, b); if (this.content) markIn(this.content); } catch (e) {}
    });
    var E = Element.prototype, D = window.Document && Document.prototype, N = window.Node && Node.prototype;
    ["createElement", "createElementNS", "importNode"].forEach(n => wrap(D, n, markIn));
    wrap(window.Document, "parseHTMLUnsafe", markIn);
    ["write", "writeln"].forEach(n => wrapAdd(D, n, () => root));
    wrap(N, "cloneNode", markIn);
    wrap(window.Range && Range.prototype, "createContextualFragment", markIn);
    wrap(window.DOMParser && DOMParser.prototype, "parseFromString", markIn);
    wrapSet(E, "innerHTML", el => el);
    wrapSet(E, "outerHTML", el => el.parentNode);
    wrapAdd(E, "insertAdjacentHTML", function (w) { return /^(beforebegin|afterend)$/i.test(String(w)) ? this.parentNode : this; });
    wrap(E, "setHTMLUnsafe", function () { markIn(this); });
    // Any input whose type is mutated by script is treated as script-managed (never persisted or restored as text).
    wrapProp(window.HTMLInputElement && HTMLInputElement.prototype, "type", set => function (v) { made.add(this); set.call(this, v); });
    var typeName = k => /^type$/i.test(k && k.name !== undefined ? k.name : k);
    var typeAttr = i => function (o, a) { if (typeName(a[i])) made.add(this); };
    "setAttribute removeAttribute toggleAttribute setAttributeNode removeAttributeNode setAttributeNodeNS".split(" ").forEach(n => wrap(E, n, typeAttr(0)));
    ["setAttributeNS", "removeAttributeNS"].forEach(n => wrap(E, n, typeAttr(1)));
    var attrSet = set => function (v) { if (this.nodeType === 2 && this.ownerElement && typeName(this)) made.add(this.ownerElement); set.call(this, v); };
    wrapProp(window.Attr && Attr.prototype, "value", attrSet);
    ["nodeValue", "textContent"].forEach(n => wrapProp(N, n, attrSet));
    var M = window.NamedNodeMap && NamedNodeMap.prototype;
    "removeNamedItem removeNamedItemNS setNamedItem setNamedItemNS".split(" ").forEach(n => wrapFn(M, n, orig => function () {
      var k = arguments[n === "removeNamedItemNS" ? 1 : 0], hit = typeName(k);
      if (hit) { var a = this.getNamedItem && this.getNamedItem("type"); if (a && a.ownerElement) made.add(a.ownerElement); }
      var out = orig.apply(this, arguments);
      if (hit && k && k.ownerElement) made.add(k.ownerElement);
      return out;
    }));

    // a password, a card or a code in the apps' languages and Dutch (personal review of 30/11, P2), wherever a page
    // says it: name, id, autocomplete, label, placeholder (« cardNumber », « card_no » read as words)
    var SENSITIVE = /(?:^|[^\p{L}])(?:(?:pass|pwd|mdp|pin|nip|otp|iban|cv[vcn]|csc|secret|token|clave)\d?(?:[^\p{L}]|$)|cc-)|pass(?:w|code|phrase)|kennwort|contrase|wachtwoord|pincode|mot\W*de\W*passe|one-time-code|card\W*(?:n|exp)|cr[ée]dit\W*card|kreditkarte|tarjeta|carte\W*(?:bancaire|de\W*cr)|(?:num[ée]ro|n°)\W*de\W*carte|k(?:arte|aart)n*nummer|api\W*key|crypto|pr[üu]fnummer|seguridad|security\W*code|beveiligingscode/iu;
    var NUM = /^-?\d+(?:\.\d+)?(?:e[+-]?\d+)?$/i;
    var ga = (el, k) => el.getAttribute(k);
    var sensitive = el => {
      var p = [ga(el, "autocomplete"), el.name, el.id, ga(el, "placeholder"), ga(el, "aria-label")];
      if (el.labels && el.labels[0]) p.push(el.labels[0].textContent);
      return SENSITIVE.test(p.filter(Boolean).join(" ").replace(/_/g, " ").replace(/([\p{Ll}\p{N}])(\p{Lu})/gu, "$1 $2").replace(/(\p{Lu})(\p{Lu}\p{Ll})/gu, "$1 $2"));
    };
    var typeOf = el => String(el.type || ga(el, "type") || "").toLowerCase();
    var kindOf = el => {
      var tag = el.tagName;
      if (tag === "INPUT") {
        var t = typeOf(el);
        if (/^(password|hidden|file|submit|button|reset|image)$/.test(t) || sensitive(el)) return null;
        return t === "checkbox" || t === "radio" || t === "range" ? t : ctrl ? null : "text";
      }
      if (tag === "SELECT") return sensitive(el) ? null : el.multiple ? "many" : "select";
      if (tag === "TEXTAREA") return ctrl || sensitive(el) ? null : "text";
      return !ctrl && el.isContentEditable && !sensitive(el) ? "editable" : null;
    };
    var ok = f => !f.part && !made.has(f.el) && kindOf(f.el) === f.kind && (f.kind === "radio" || (!f.el.disabled && !f.el.readOnly));
    var labelOf = el => {
      var t = ga(el, "placeholder") || ga(el, "aria-label") || "";
      if (!t && el.labels && el.labels[0]) t = el.labels[0].textContent;
      if (!t && el.parentElement) t = el.parentElement.textContent;
      return String(t || "").replace(/\s+/g, " ").trim().slice(0, 60);
    };
    var radios = name => arr(doc.querySelectorAll("input[type=radio]")).filter(r => r.name === name && !made.has(r));
    var read = (f, defVal) => {
      var el = f.el, k = f.kind, c = defVal ? "defaultChecked" : "checked", s = defVal ? "defaultSelected" : "selected", hit;
      if (k === "checkbox") return el[c];
      if (k === "radio") { hit = radios(f.name).filter(r => r[c])[0]; return hit ? hit.value : null; }
      if (k === "many") return arr(el.options).filter(o => o[s]).map(o => o.value);
      if (k === "select" && defVal) { hit = arr(el.options).filter(o => o[s])[0] || el.options[0]; return hit ? hit.value : ""; }
      if (k === "editable") return defVal ? f.initial : String(el.innerText !== undefined ? el.innerText : el.textContent);
      if (k === "range") return defVal ? (el.defaultValue !== "" ? String(el.defaultValue) : f.initial) : (NUM.test(el.value) ? String(el.value) : "");
      return String(defVal ? el.defaultValue : el.value);
    };
    var plain = f => read(f, true);
    var put = (f, v) => {
      var el = f.el, k = f.kind;
      if (k === "checkbox") el.checked = v === true;
      else if (k === "radio") { var rs = radios(f.name); if (v === null || rs.some(r => r.value === v)) rs.forEach(r => { r.checked = r.value === v; }); }
      else if (k === "many") { if (Array.isArray(v)) arr(el.options).forEach(o => { o.selected = v.indexOf(o.value) >= 0; }); }
      else if (k === "select") { if (arr(el.options).some(o => o.value === v)) el.value = v; }
      else if (k === "range") { if (typeof v === "string" && NUM.test(v)) el.value = v; }
      else if (k === "editable") {
        if (typeof v !== "string") return;
        while (el.firstChild) el.removeChild(el.firstChild);
        v.split("\n").forEach((line, i) => {
          if (i) el.appendChild(doc.createElement("br"));
          el.appendChild(doc.createTextNode(line));
        });
      } else if (typeof v === "string") el.value = v;
    };
    var canon = v => JSON.stringify(v === undefined ? null : v);
    // a box, a choice, a list (values the page's own HTML fixes): the page hears the change
    var telling = null;
    var told = f => {
      if (f.kind === "text" || f.kind === "editable") return;
      var target = f.kind === "radio" ? (radios(f.name).filter(r => r.checked)[0] || f.el) : f.el, prev = telling;
      telling = f;
      try {
        ["input", "change"].forEach(type => {
          var ev;
          try { ev = new Event(type, { bubbles: true }); } catch (e) { ev = doc.createEvent("Event"); ev.initEvent(type, true, false); }
          target.dispatchEvent(ev);
        });
      } finally { telling = prev; }
    };
    var storedOf = (f, e) => e && !e.items && isObj(e.value) && e.value.f === f.id ? { v: e.value.v } : null;
    // what was kept, put back while the field is still as the page's HTML wrote it
    var restore = (f, tell) => {
      if (!ok(f) || f.u) return;
      var got = storedOf(f, kit.entry(f.key)), now = read(f);
      if (got && canon(now) === canon(plain(f)) && canon(now) !== canon(got.v)) put(f, got.v);
      f.last = read(f);
      if (tell && canon(f.last) !== canon(now)) told(f);
    };
    // a list or a text the parser is still reading (the page cut between two chunks: nothing after it yet, nor after
    // what holds it) is left alone, then put back as soon as it is whole, before the page's next script reads it
    var unread = el => { while (el && !el.nextSibling) el = el.parentNode; return !el; };
    var whole = () => list.forEach(f => {
      if (!f.part || (!opened && unread(f.el))) return;
      f.part = false;
      if (f.u) save(f);
      else restore(f, opened);
    });
    var add = (el, id, name, fixed) => {
      var kind = kindOf(el);
      if (!kind || (fixed && kind !== fixed)) return;
      if (own(byId, id)) {
        var cur = byId[id];
        if (kind === "radio" && cur.kind === "radio" && !cur.u) {
          if (kit.loaded()) restore(cur, true);
          else cur.last = read(cur);
        }
        return;
      }
      if (list.length >= MAX) return;
      var f = { el: el, id: id, name: name, kind: kind, key: "bip.f." + kit.hash(id) };
      f.initial = kind === "editable" || kind === "range" ? read(f) : null;
      f.part = !opened && el.tagName !== "INPUT" && unread(el);
      list.push(f);
      byId[id] = f;
      byKey[f.key] = f;
      kit.start();
      if (kit.loaded()) restore(f, opened);
      else f.last = read(f);
    };
    // A field of the page's HTML as the parser gives it: one with an id or a name at once (before the page's next
    // script reads it), the others (and the contenteditables, whole then) at DOMContentLoaded with their label.
    var look = el => {
      if (looked.has(el) || made.has(el)) return;
      looked.add(el);
      var kind = kindOf(el);
      if (!kind || el.disabled || el.readOnly) return;
      if (kind === "radio") { if (el.name) add(el, "@" + el.name, el.name, kind); return; }
      if (kind !== "editable" && el.id) { add(el, "#" + el.id, null, kind); return; }
      if (kind !== "editable" && el.name) { add(el, "@" + el.name + (kind === "checkbox" ? "=" + el.value : ""), null, kind); return; }
      later.push({ el: el, kind: kind });
    };
    var scan = n => {
      if (!n || n.nodeType !== 1) return;
      if (n.content) markIn(n.content);
      if (n.matches && n.matches(FIELD)) look(n);
      if (n.firstElementChild) {
        qsa(n, "template").forEach(t => markIn(t.content));
        qsa(n).forEach(look);
      }
    };
    var watch = new MutationObserver(recs => { recs.forEach(r => arr(r.addedNodes).forEach(scan)); whole(); });
    watch.observe(root, { childList: true, subtree: true });
    var opening = () => {
      if (opened) return;
      watch.takeRecords().forEach(r => arr(r.addedNodes).forEach(scan));
      watch.disconnect();
      if (doc.body) scan(doc.body);
      // those put back now: the page's own script ran already, it hears a box, a choice or a list change
      opened = true;
      whole();
      later.forEach(x => {
        if (!ok(x)) return;
        var el = x.el;
        add(el, el.id ? "#" + el.id : "%" + (places++) + ":" + el.tagName.toLowerCase() + ":" + typeOf(el) + ":" + kit.hash(labelOf(el)), null, x.kind);
      });
      later = [];
    };
    if (doc.readyState === "loading") on("DOMContentLoaded", opening);
    else opening();

    // what the person changes: kept (typing, a little after; a box or a choice, at once)
    var save = f => {
      clearTimeout(timers[f.id]);
      timers[f.id] = null;
      if (!ok(f)) return;
      var v = read(f);
      if ((f.kind === "range" && !NUM.test(v)) || (typeof v === "string" && v.length > TEXT_MAX)) return;
      if (canon(v) === canon(f.last)) return;
      f.last = v;
      if (canon(v) === canon(plain(f))) {
        if (kit.entry(f.key)) kit.write({ op: "del", key: f.key, field: true });
      } else kit.write({ op: "set", key: f.key, value: { f: f.id, v: v }, field: true });
    };
    var fieldOf = target => {
      if (!target || target.nodeType !== 1) return null;
      for (var i = 0; i < list.length; i++) {
        var f = list[i];
        if (f.el === target || (f.kind === "radio" && target.type === "radio" && target.name === f.name && !made.has(target)) ||
            (f.kind === "editable" && f.el.contains(target))) return f;
      }
      return null;
    };
    on("input", e => {
      var f = fieldOf(e.target);
      if (!f || telling === f) return;
      // the person's only (the page's own event at load, drawing a slider's value or choosing a radio, never stops what
      // was kept coming back; a radio the person chose while its group was cut between two chunks: reprise n° 5)
      f.u |= e.isTrusted;
      clearTimeout(timers[f.id]);
      if (f.kind === "text" || f.kind === "editable" || f.kind === "range") timers[f.id] = setTimeout(() => save(f), 400);
      else save(f);
    });
    on("change", e => { var f = fieldOf(e.target); if (f && telling !== f) { f.u |= e.isTrusted; save(f); } });
    // and what the page did to them after a tap (« Ajouter » empties its field): kept as it is then
    var sweep = () => list.forEach(f => { if (!timers[f.id] && ok(f) && canon(read(f)) !== canon(f.last)) { f.u = 1; save(f); } });
    ["click", "keyup"].forEach(t => on(t, e => {
      if (!e.isTrusted) return;
      var el = e.target, f = t === "click" && (fieldOf(el) || (el && el.closest && (el = el.closest("label")) && fieldOf(el.control)));
      if (f && f.kind === "radio") f.u = 1;
      setTimeout(sweep, 80);
    }));

    // the data came (no snapshot in the page), or someone else changed a field: put in those not being typed in
    kit.remote.push((keys, before, after, firstLoad) => {
      keys.forEach(k => {
        var f = byKey[k];
        if (!f) return;
        if (firstLoad) { restore(f, opened); return; }
        if (!ok(f)) return;
        if (doc.activeElement === f.el || (f.kind === "editable" && f.el.contains(doc.activeElement))) return;
        // changed here, not kept yet
        if (timers[f.id] || canon(read(f)) !== canon(f.last)) return;
        var got = storedOf(f, after[k]), v = got ? got.v : after[k] ? undefined : plain(f), was = read(f);
        if (v === undefined || canon(v) === canon(was)) return;
        put(f, v);
        f.last = read(f);
        if (canon(f.last) !== canon(was)) told(f);
      });
    });
  })();
})();
