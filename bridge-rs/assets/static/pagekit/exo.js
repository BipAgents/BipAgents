/* The exercises of a page (exercises.rs puts this in the kit's script, before the guard, only when the page has some):
   every [data-exo] shows its still picture; a tap plays the real movement in 3D in its place (vendor/exo-player.js,
   through the app's maps door). One player at a time, stopped when it leaves the screen. Without a place behind the
   page, or without WebGL, the picture stays. */
(function () {
  "use strict";
  var doc = document, seed = JSON.parse((doc.getElementById("bip-exo-seed") || {}).textContent || "{}");
  if (!seed.all) return;
  var BASE = (/Android/i.test(navigator.userAgent || "") ? "https://bipmap.invalid/" : "bipmap://map/") + "tiles/exo/0/";
  var WORDS = { fr: ["À éviter", "Femme", "Homme"], en: ["Avoid", "Woman", "Man"], de: ["Vermeiden", "Frau", "Mann"], es: ["A evitar", "Mujer", "Hombre"] };
  var lang = function () { return doc.documentElement.lang || navigator.language || "en"; };
  var word = function (i) { return (WORDS[lang().slice(0, 2).toLowerCase()] || WORDS.en)[i]; };
  var sex = seed.sex, boxes = [], live = null, library = null;

  function door(address) {
    return fetch(BASE + address + ".pbf").then(function (r) {
      if (!r.ok) throw new Error("exercise " + r.status);
      return r.arrayBuffer();
    });
  }
  function make(tag, cls, parent) {
    var el = doc.createElement(tag);
    el.className = cls;
    if (parent) parent.appendChild(el);
    return el;
  }
  function player() {
    if (!library) {
      library = door("__BIP_EXO_PLAYER__").then(function (data) {
        var script = doc.createElement("script");
        script.textContent = new TextDecoder().decode(data);
        doc.head.appendChild(script);
        return window.BipExo;
      });
      library.catch(function () { library = null; });
    }
    return library;
  }
  function picture(box) {
    var address = box.exo[3 + sex], known = seed.pictures[address];
    if (known) box.img.src = known;
    else door(address).then(function (data) {
      seed.pictures[address] = URL.createObjectURL(new Blob([data], { type: "image/webp" }));
      if (box.exo[3 + sex] === address) box.img.src = seed.pictures[address];
    }, function () { /* later, when the page opens again */ });
  }

  function stop() {
    var was = live;
    live = null;
    if (!was) return;
    clearTimeout(was.timer);
    was.seen.disconnect();
    if (was.player) was.player.stop();
    was.parts.forEach(function (el) { el.remove(); });
    was.box.classList.remove("live", "wait");
  }
  function start(box) {
    stop();
    if (!doc.documentElement.classList.contains("bip-exo-3d")) return;
    var canvas = make("canvas", "", box), address = box.exo[1 + sex], first = door(address);
    var mine = live = { box: box, parts: [canvas] };
    first.catch(function () {});
    box.classList.add("wait");
    mine.seen = new IntersectionObserver(function (e) { if (!e[e.length - 1].isIntersecting && live === mine) stop(); });
    mine.seen.observe(box);
    // left alone two minutes: enough
    mine.rest = function () { clearTimeout(mine.timer); mine.timer = setTimeout(function () { if (live === mine) stop(); }, 120000); };
    mine.rest();
    player().then(function (P) {
      return P.open({ canvas: canvas, clip: address, lang: lang(), get: function (a) { return a === address ? first : door(a); } });
    }).then(function (p) {
      if (live !== mine) return p.stop();
      mine.player = p;
      box.classList.replace("wait", "live");
      var wrong = make("button", "bip-exo-wrong", box), who = make("button", "bip-exo-who", box), name = make("span", "bip-exo-name", box);
      mine.parts.push(wrong, who, name);
      var back = 0;
      wrong.textContent = word(0);
      wrong.onclick = function () {
        var said = p.next();
        clearTimeout(back);
        // after the last one the right movement again, said by a green tick
        wrong.textContent = said || "\u2713";
        wrong.className = "bip-exo-wrong " + (said ? "on" : "ok");
        if (!said) back = setTimeout(function () { wrong.textContent = word(0); wrong.className = "bip-exo-wrong"; }, 1800);
        name.textContent = "";
      };
      who.textContent = sex ? "\u2642\uFE0E" : "\u2640\uFE0E";
      who.setAttribute("aria-label", word(sex ? 2 : 1));
      who.onclick = function () { sex = 1 - sex; boxes.forEach(picture); start(box); };
      p.onTap(function (muscle) { name.textContent = muscle || ""; });
    }).catch(function () { if (live === mine) stop(); });
  }

  function fill() {
    if (live && !live.box.isConnected) stop();
    boxes = boxes.filter(function (b) { return b.isConnected; });
    doc.querySelectorAll("[data-exo]").forEach(function (el) {
      var exo = seed.all[el.dataset.exo.replace(/\s+/g, " ").trim().toLowerCase()];
      if (!exo || el.querySelector(".bip-exo")) return;
      var box = make("div", "bip-exo", el);
      box.exo = exo;
      box.img = make("img", "", box);
      box.img.alt = exo[0];
      make("i", "", box);
      box.setAttribute("role", "button");
      box.tabIndex = 0;
      box.onclick = function (e) {
        e.stopPropagation();
        if (!live || live.box !== box) start(box); else live.rest();
      };
      box.onkeydown = function (e) { if (e.key === "Enter" && e.target === box) box.onclick(e); };
      boxes.push(box);
      picture(box);
    });
  }

  make("style", "", doc.head).textContent =
    ".bip-exo{position:relative;aspect-ratio:4/3;width:100%;max-width:480px;margin:8px auto;border-radius:16px;overflow:hidden;cursor:pointer;" +
    "background:rgba(128,140,155,.12);-webkit-tap-highlight-color:transparent;-webkit-user-select:none;user-select:none}" +
    ".bip-exo>img,.bip-exo>canvas{position:absolute;inset:0;width:100%;height:100%;margin:0;border-radius:0;object-fit:contain}" +
    ".bip-exo>canvas{opacity:0}.bip-exo.live>canvas{opacity:1}.bip-exo.live>img,.bip-exo.live>i{visibility:hidden}" +
    ".bip-exo>i{display:none;position:absolute;right:10px;bottom:10px;width:34px;height:34px;border-radius:50%;background:rgba(20,24,32,.55)}" +
    ".bip-exo-3d .bip-exo>i{display:block}.bip-exo>i::after{content:'';position:absolute;left:13px;top:10px;border:7px solid transparent;border-left:11px solid #fff;border-right:0}" +
    ".bip-exo.wait>i{animation:bip-exo 1s infinite alternate}@keyframes bip-exo{to{opacity:.35}}" +
    ".bip-exo>button{position:absolute;bottom:10px;margin:0;width:auto;min-height:0;height:34px;padding:0 14px;border:0;border-radius:17px;font:600 14px/34px var(--font,system-ui);background:rgba(20,24,32,.55);color:#fff;box-shadow:none}" +
    ".bip-exo>.bip-exo-wrong{left:10px;max-width:calc(100% - 64px);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}.bip-exo>.bip-exo-wrong.on{background:#d92f23}.bip-exo>.bip-exo-wrong.ok{background:#1f9d57}" +
    ".bip-exo>.bip-exo-who{right:10px;width:34px;padding:0;font-size:17px}" +
    ".bip-exo-name{position:absolute;left:14px;top:10px;font:600 14px/1.3 var(--font,system-ui);color:inherit}";
  if (window.WebGL2RenderingContext) door("0/0").then(function () { doc.documentElement.classList.add("bip-exo-3d"); }, function () {});
  var begin = function () { fill(); new MutationObserver(fill).observe(doc.body, { childList: true, subtree: true }); };
  doc.readyState === "loading" ? doc.addEventListener("DOMContentLoaded", begin) : begin();
})();
