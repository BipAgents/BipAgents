// The 404 page (src/bipagents/404.html): « Un Bip a mangé la page ». A chubby, guilty Goutte has swallowed the page;
// shake it (drag it back and forth, tap it, or Space/Enter on it) and it spits out « 4 », « 0 », « 4 » one by one, then
// burps out the link home. Shaken too hard, too fast: dizzy (« Tout tourne… »), then grumpy (« Hé ! Doucement… »).
// No library, no request of its own: the site's Bip engine (the apps' Goutte), with the page's own motions below.
import { Bip, REDUCED, COSTUMES, addMotion, audioContext, durationOf, iconSVG } from "./bips.js";

const data = JSON.parse(document.getElementById("nf-data").textContent);
const $ = (id) => document.getElementById(id);
const pick = (a) => a[Math.floor(Math.random() * a.length)];

// -- The page's own looks, added to the engine's motions and costumes (goutte-motion.json's and FORMATS.md's formats) --
// A corner of the eaten page sticking out of its mouth (gone once it has burped). It is chubby by its CSS (404.html).
COSTUMES.nf_full = { id: "nf_full", items: [{ id: "page", anchor: "mouth", layer: "face", dx: 5, dy: 2, rot: 14, rigid: true, shapes: [
  { rect: [-6.5, -7, 13, 14, 1.5], fill: "#FFFFFF", stroke: "#D3CFC8", width: 1.2 },
  { line: [-3.8, -3, 3.8, -3], stroke: "#B9B4AC", width: 1.2 }, { line: [-3.8, 0.5, 2.2, 0.5], stroke: "#B9B4AC", width: 1.2 },
  { line: [-3.8, 4, 3.2, 4], stroke: "#B9B4AC", width: 1.2 }] }] };
COSTUMES.nf_empty = { id: "nf_empty", items: [] };
// At rest: guilty — eyes darting left and right, the mouth flat.
addMotion("nf_guilty", { dur: 4.2, loop: true, still: 0.5, blink: true, tracks: {
  gx: [[0, -3], [0.21, 3], [0.36, -3], [0.55, 0], [0.71, 3], [0.86, 0], [1, -3]], gy: [[0, 0], [0.55, 2], [0.71, 0]],
  dy: [[0, 0], [0.5, -1.5], [1, 0]] }, eyes: [[0, "open"]], mouth: [[0, "flat"]] });
// Done: happy eyes, a big grin, swaying.
addMotion("nf_full", { dur: 3, loop: true, still: 0.5, blink: false, tracks: {
  rot: [[0, -3], [0.5, 3], [1, -3]], dy: [[0, 0], [0.5, -1.5], [1, 0]] }, eyes: [[0, "happy"]], mouth: [[0, "grin"]] });
// Shaken: squashed, eyes squeezed shut.
addMotion("nf_shake", { dur: 0.45, loop: false, still: 0.27, blink: false, tracks: {
  er: [[0, 5], [0.27, 4]], sx: [[0, 1], [0.13, 1.08], [0.4, 0.95], [0.71, 1]], sy: [[0, 1], [0.13, 0.92], [0.4, 1.05], [0.71, 1]] },
  eyes: [[0, "wide"], [0.27, "squeeze"], [0.67, "open"]], mouth: [[0, "ooh"], [0.27, "wavy"], [0.8, "flat"]] }, true);
// A digit spat out: a jump, an « ooh », then pleased.
addMotion("nf_spit", { dur: 1.0, loop: false, still: 0.2, blink: false, tracks: {
  er: [[0, 4], [0.12, 5], [0.5, 4]], dy: [[0, 0], [0.12, -6], [0.3, 0]],
  sx: [[0, 1], [0.08, 1.12], [0.16, 0.94], [0.32, 1]], sy: [[0, 1], [0.08, 0.86], [0.16, 1.1], [0.32, 1]] },
  eyes: [[0, "closed"], [0.12, "wide"], [0.5, "happy"], [0.9, "open"]], mouth: [[0, "flat"], [0.12, "ooh"], [0.45, "grin"], [0.9, "flat"]] }, true);
// The burp: gathers, jumps up stretched, stars.
addMotion("nf_burp", { dur: 1.3, loop: false, still: 0.3, blink: false, tracks: {
  er: [[0, 4], [0.2, 5], [0.8, 4]], dy: [[0, 0], [0.18, 2], [0.32, -10], [0.55, 0]],
  sx: [[0, 1], [0.18, 1.14], [0.32, 0.92], [0.55, 1]], sy: [[0, 1], [0.18, 0.84], [0.32, 1.14], [0.55, 1]] },
  eyes: [[0, "closed"], [0.2, "wide"], [0.8, "happy"]], mouth: [[0, "flat"], [0.2, "ooh"], [0.8, "grin"]],
  fx: [{ k: "stars", from: 0.3, to: 0.95 }] }, true);
// Grumpy: slanted lids, the frown, it looks and turns a little away.
const GRUMPY = "nf_grumpy";
addMotion(GRUMPY, { dur: 2.8, loop: false, still: 0.35, blink: false, tracks: {
  gx: [[0, -3]], rot: [[0, 0], [0.07, -5], [0.86, -5], [1, 0]], dx: [[0, 0], [0.04, 2], [0.09, -2], [0.13, 1], [0.17, 0]] },
  eyes: [[0, "grumpy"], [0.79, "closed"], [0.83, "grumpy"]], mouth: [[0, "frown"]] }, true);

// -- Language: ?lang=, else the address's (/fr/…), else the browser's ----------------------------------------------
const LANGS = Object.keys(data.texts);
const HOME = { en: "/", fr: "/fr/", de: "/de/", es: "/es/" };
function guess() {
  const asked = new URLSearchParams(location.search).get("lang");
  if (LANGS.includes(asked)) return asked;
  const first = location.pathname.split("/")[1];
  if (LANGS.includes(first)) return first;
  for (const l of navigator.languages || [navigator.language || ""]) {
    const short = String(l).slice(0, 2).toLowerCase();
    if (LANGS.includes(short)) return short;
  }
  return "en";
}
let lang = guess(), t = data.texts[lang];

function applyLang(next) {
  lang = next; t = data.texts[lang];
  document.documentElement.lang = lang;
  document.title = t.title;
  $("nf-line").textContent = t.line;
  $("nf-hint").textContent = done ? t.done : t.hint;
  $("nf-bip").setAttribute("aria-label", t.bip);
  $("nf-langs").setAttribute("aria-label", t.lang);
  for (const a of document.querySelectorAll("[data-home]")) a.href = HOME[lang];
  for (const a of document.querySelectorAll("#nf-back, #nf-prize a")) a.textContent = t.back;
  for (const a of document.querySelectorAll("#nf-langs a")) a.toggleAttribute("aria-current", a.dataset.lang === lang);
}

// -- The scene -------------------------------------------------------------------------------------------------------
for (const el of document.querySelectorAll("[data-bip-icon]")) el.innerHTML = iconSVG();
const el = $("nf-bip"), slots = [...document.querySelectorAll(".nf-slot")];
let done = false, bip = null;
bip = new Bip(el, "daily", { mood: "nf_guilty", costume: "nf_full" });
el.tabIndex = 0;
el.setAttribute("role", "button");
applyLang(lang);
for (const a of document.querySelectorAll("#nf-langs a")) a.addEventListener("click", (e) => { e.preventDefault(); applyLang(a.dataset.lang); });

// A few paper crumbs on the floor.
const crumbs = $("nf-crumbs");
for (const [x, r] of [[8, 20], [19, -30], [74, 12], [86, -18], [93, 40]]) {
  const c = document.createElement("i");
  c.className = "nf-crumb";
  c.style.left = x + "%";
  c.style.transform = `rotate(${r}deg)`;
  crumbs.append(c);
}

// The digits, round like the Goutte: the site's own font (Nunito), at its heaviest.
function digitSVG(d) {
  return `<svg class="nf-digit" viewBox="0 0 50 70" aria-hidden="true"><text x="25" y="60" text-anchor="middle">${d}</text></svg>`;
}

const mouth = () => { const r = el.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height * 0.5 }; };
function fly(node, to, done, { arc = 120, spin = 0, duration = 900 } = {}) {
  node.classList.add("nf-fly");
  document.body.append(node);
  const from = mouth(), w = node.offsetWidth, h = node.offsetHeight;
  const x0 = from.x - w / 2, y0 = from.y - h / 2, x1 = to.x - w / 2, y1 = to.y - h / 2;
  const mid = (a, b) => (a + b) / 2;
  const top = document.querySelector(".nf-top").getBoundingClientRect().bottom - 10;
  const peak = Math.max(top, Math.min(y0, y1) - arc);   // never over the header
  const anim = node.animate([
    { transform: `translate(${x0}px, ${y0}px) scale(.2) rotate(0deg)`, offset: 0 },
    { transform: `translate(${mid(x0, x1)}px, ${peak}px) scale(1.1) rotate(${spin / 2}deg)`, offset: 0.45, easing: "ease-in" },
    { transform: `translate(${x1}px, ${y1}px) scale(1.15, .8) rotate(${spin}deg)`, offset: 0.72 },
    { transform: `translate(${x1}px, ${y1 - 18}px) scale(.95, 1.08) rotate(${spin}deg)`, offset: 0.84 },
    { transform: `translate(${x1}px, ${y1}px) scale(1.05, .95) rotate(${spin}deg)`, offset: 0.93 },
    { transform: `translate(${x1}px, ${y1}px) scale(1) rotate(${spin}deg)`, offset: 1 },
  ], { duration, easing: "ease-out", fill: "forwards" });
  // landed: when the animation ends, or after its time anyway (a page in the background draws no frames)
  let landed = false;
  const end = () => { if (landed) return; landed = true; anim.cancel(); node.remove(); done(); };
  anim.onfinish = end;
  setTimeout(end, duration + 150);
}
const center = (node) => { const r = node.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; };

// -- The game --------------------------------------------------------------------------------------------------------
// Each jolt (a change of direction while dragging, a tap, Space/Enter) adds to the charge; a full charge spits a digit.
// Ten jolts within 2.5 s: dizzy, then grumpy, deaf to shaking until it has calmed down.
const NEED = 3, TAP = REDUCED ? NEED : 1.5, TOO_MANY = [10, 2500];
const DIGITS = ["4", "0", "4"];
let charge = 0, next = 0, busy = false, flying = false, recent = [], chatter = 0;

function jolt(weight) {
  if (busy || done) return;
  const now = performance.now();
  recent = recent.filter((s) => now - s < TOO_MANY[1]).concat(now);
  if (recent.length >= TOO_MANY[0] && !REDUCED) return dizzy();
  if (flying) return;
  bip.react("nf_shake");
  charge += weight;
  if (charge >= NEED && next < DIGITS.length) { charge = 0; spit(); return; }
  if (++chatter % 2 === 0 && Math.random() < 0.7) bip.say(pick(t.hmm));
}

function spit() {
  const i = next++, slot = slots[i];
  flying = true;
  bip.react("nf_spit");
  bip.say(i === DIGITS.length - 1 ? pick(t.hic) : pick([...t.hic, ...t.boing]));
  const land = () => {
    slot.innerHTML = digitSVG(DIGITS[i]);
    slot.classList.add("full");
    $("nf-live").textContent = t.digits.replace("{d}", DIGITS.slice(0, i + 1).join(" "));
    flying = false;
    if (next === DIGITS.length) setTimeout(burp, REDUCED ? 300 : 700);   // (after the sulk, if it sulks)
  };
  if (REDUCED) return land();
  const d = document.createElement("span");
  d.innerHTML = digitSVG(DIGITS[i]);
  fly(d, center(slot), land, { arc: 40, spin: i === 1 ? 360 : 0 });
}

function burp() {
  if (busy) { setTimeout(burp, 300); return; }
  done = true;
  bip.react("nf_burp");
  bip.say(pick(t.burp));
  bip.costume = "nf_empty";
  bip.mood = "nf_full";
  $("nf-hint").textContent = t.done;
  const link = document.createElement("a");
  link.className = "pill pill-ink";
  link.dataset.home = "";   // follows the language switch too
  link.href = HOME[lang];
  link.textContent = t.back;
  const prize = $("nf-prize");
  // the plain link under it goes: the same link twice would be one too many
  const land = () => { prize.replaceChildren(link); $("nf-back").parentElement.hidden = true; };
  if (REDUCED) return land();
  const ghost = link.cloneNode(true);
  fly(ghost, center(prize), land, { arc: 70, duration: 1000 });
}

function dizzy() {
  busy = true; recent = []; charge = 0;
  bip.react("vertige");
  bip.say(pick(t.dizzy));
  setTimeout(() => {
    bip.react(GRUMPY);
    bip.say(pick(t.grumpy));
    setTimeout(() => { busy = false; recent = []; }, durationOf(GRUMPY) * 1000);
  }, durationOf("vertige") * 1000);
}

// -- Input: drag (mouse, touch, pen), tap, keyboard ---------------------------------------------------------------
let drag = null;
el.addEventListener("pointerdown", (e) => {
  if (e.button !== 0) return;
  try { el.setPointerCapture(e.pointerId); } catch { /* a pointer already gone */ }
  el.classList.remove("back");
  el.classList.add("dragging");
  drag = { id: e.pointerId, x0: e.clientX, y0: e.clientY, at: performance.now(), moved: 0, dir: 0, axis: null };
  try { audioContext(); } catch { /* no sound */ }
});
el.addEventListener("pointermove", (e) => {
  if (!drag || e.pointerId !== drag.id) return;
  const dx = e.clientX - drag.x0, dy = e.clientY - drag.y0;
  drag.moved = Math.max(drag.moved, Math.hypot(dx, dy));
  if (!REDUCED) {
    const cx = Math.max(-70, Math.min(70, dx * 0.7)), cy = Math.max(-36, Math.min(36, dy * 0.45));
    el.style.transform = `translate(${cx}px, ${cy}px) rotate(${cx * 0.12}deg)`;
  }
  // a jolt: the pointer turns back after at least 22 px one way, along the axis the drag started on
  if (!drag.axis && drag.moved > 12) {
    drag.axis = Math.abs(dx) >= Math.abs(dy) ? "x" : "y";
    drag.turn = drag.axis === "y" ? drag.y0 : drag.x0;
    drag.ext = drag.turn;
  }
  if (!drag.axis) return;
  const p = drag.axis === "y" ? e.clientY : e.clientX, sign = Math.sign(p - drag.ext);
  if (!sign) return;
  if (!drag.dir || sign === drag.dir) { drag.dir = sign; drag.ext = p; return; }
  if (Math.abs(p - drag.ext) < 6) return;   // a wobble, not a turn yet
  if (Math.abs(drag.ext - drag.turn) >= 22) jolt(1);
  drag.turn = drag.ext; drag.dir = sign; drag.ext = p;
});
function release(e) {
  if (!drag || e.pointerId !== drag.id) return;
  const tap = drag.moved < 10 && performance.now() - drag.at < 500;
  drag = null;
  el.classList.remove("dragging");
  el.classList.add("back");
  el.style.transform = "";
  if (tap && e.type === "pointerup") nudge();
}
el.addEventListener("pointerup", release);
el.addEventListener("pointercancel", release);
el.addEventListener("keydown", (e) => {
  if (e.key !== "Enter" && e.key !== " ") return;
  e.preventDefault();
  if (!e.repeat) nudge();
});
// A tap or a key: a small shake of its own, worth half a good one.
function nudge() {
  if (!REDUCED && !busy && !done) el.animate([{ transform: "rotate(0)" }, { transform: "rotate(-7deg)" }, { transform: "rotate(6deg)" },
    { transform: "rotate(-3deg)" }, { transform: "rotate(0)" }], { duration: 380, easing: "ease-out" });
  jolt(TAP);
}
