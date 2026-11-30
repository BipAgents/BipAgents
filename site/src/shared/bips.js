// The Bips for the websites: the Goutte (« Goutte Vivante », the apps' mascot since 1.1), drawn by the apps' own
// reference renderer: internal/design/goutte/goutte-render.js with goutte-data.js (scripts/goutte/gen.py, the numbers
// GoutteEngine.swift / GoutteEngine.kt use), which site/build.py writes next to this file as goutte.js with the
// costumes. The same states, tap reactions, moments and costumes as the apps, each kind of agent in its palette; the
// same « Animalese » as BipBabble.swift. No new drawing here: only which motion plays when.
import G, { COSTUMES, SEASONS } from "./goutte.js";

export { COSTUMES, SEASONS };
export const INK = "#161417";   // the pack's ink (faces, the page's dark text)

const W = typeof window === "object" ? window : null;
export const REDUCED = !!(W && W.matchMedia && W.matchMedia("(prefers-reduced-motion: reduce)").matches);
const DARK = W && W.matchMedia ? W.matchMedia("(prefers-color-scheme: dark)") : null;
const pageNow = () => (DARK && DARK.matches ? "dark" : "light");

// Each kind of agent: its palette in the pack (AgentCategory → palette), its voice for the babble; tint is the site's
// pale card ground. main/deep are the palette's mid and rich (for drawing; as text use site.css's --<tone>-deep).
export const CATEGORIES = {
  wellness: { tint: "#EEF6EA", pitch: 520, voice: "mousse" },
  finance: { tint: "#FAF3E3", pitch: 410, voice: "ours" },
  daily: { tint: "#FBEFEA", pitch: 600, voice: "colibri" },
  work: { tint: "#ECF0FD", pitch: 450, voice: "galet" },
  learning: { tint: "#F2EFFB", pitch: 560, voice: "lumen" },
  home: { tint: "#E9F5F4", pitch: 490, voice: "ours" },
  creative: { tint: "#FBEDF2", pitch: 640, voice: "lumen" },
  tech: { tint: "#F1F2F5", pitch: 470, voice: "galet" },
};
Object.entries(CATEGORIES).forEach(([id, c], i) => {
  const palette = G.PALETTES[id];
  Object.assign(c, { id, index: i, palette, main: G.css(palette.mid), deep: G.css(palette.rich) });
});

// The site's words for a Bip's mood → the Goutte's motions (goutte-motion.json: its « moods » and « pixelStates »).
const MOODS = {
  idle: "idle", happy: "idle", think: "thinking", thinking: "thinking", talk: "talk", speaking: "talk", listen: "listen",
  listening: "listen", work: "work", working: "work", sleep: "sleep", sleeping: "sleep", content: "happy", giggling: "happy",
  surprised: "surprised", error: "error", grumpy: "grumpy", sulking: "grumpy", asking: "asking",
};
const motionOf = mood => MOODS[mood] || (G.M.motions[mood] ? mood : "idle");
// The tap reactions (the apps' « boing »… « vertige ») and the moments played once (« done »… « sent »).
export const REACTIONS = G.M.reactions;
const REACTION_ORDER = ["boing", "clin", "rire", "regard", "surpris"];   // a tap's pick; « vertige » takes eight taps
export const MOMENTS = Object.fromEntries(Object.entries(G.M.moments).map(([k, m]) => [k, G.motion(m).dur]));

// -- Drawing ---------------------------------------------------------------------------------------------------------

const costumeOf = id => (id && COSTUMES[id]) || null;
const paletteOf = (category, color) => (color ? G.paletteFor(category, color) : (CATEGORIES[category] || CATEGORIES.daily).palette);
// The renderer's <svg> as the site wants it: sized by its element (CSS), hidden from screen readers; `prefix` makes its
// ids unique when pictures drawn in separate runs share a page (link previews, the README banner, the guichet).
function finish(svg, { prefix = null, size = null } = {}) {
  let out = svg.replace(/^<svg [^>]*>/, `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"${size ? ` width="${size}" height="${size}"` : ""} aria-hidden="true" focusable="false" style="overflow:visible">`);
  if (prefix) out = out.replace(/(id="|url\(#)([A-Za-z]+\d+[A-Za-z]?)/g, (all, a, id) => a + prefix + id);
  return out;
}

/** A whole Bip as SVG markup: { category | color (a colour of one's own), mood, t (seconds into it), reaction (« boing »…),
 *  moment (« done »…), costume, size (px: picks the renderer's tier, as the apps do), still (the motion's still pose),
 *  ground (false: no ground shadow nor aura), page ("light" | "dark"), prefix, sized (width and height = size), gaze }. */
export function bipSVG({ category = "daily", color = null, mood = "idle", t = 0, reaction = null, moment = null, costume = null,
  size = 48, still = REDUCED, ground = true, page = "light", prefix = null, sized = false, gaze = null } = {}) {
  const name = reaction ? (reaction === "happyJump" ? "happy" : REACTIONS[reaction] || "tapBoing")
    : moment ? G.M.moments[moment] || "done" : motionOf(mood);
  const f = G.frame(name, t, { still, phase: (CATEGORIES[category] || CATEGORIES.daily).index * 0.83 });
  if (gaze) { f.gx += gaze[0]; f.gy += gaze[1]; }
  return finish(G.svg(paletteOf(category, color), f, { size, page, costume: costumeOf(costume), ground }), { prefix, size: sized ? size : null });
}

/** A still Bip (avatars, small marks): its motion's still pose, at the size it is shown (the renderer's tier). */
export function staticBip(category, mood = "happy", costume = null, size = 48) {
  return bipSVG({ category, mood, costume, size, still: true, page: pageNow() });
}

// -- The app icon G1-A « Goutte Vivante » (Alex, 27/11) --------------------------------------------------------------

// The pack's own drawing (internal/icons/g1a/source/icon-g1a-master.svg, 400 units: the coral drop looking up at the
// three Live waves on illuminated graphite), its comments and spaces taken out, ids made « IC_<name> »; the apps'
// icon-1024.png is this SVG rendered.
const APP_ICON = "<defs><radialGradient id=\"IC_bg\" cx=\"68%\" cy=\"16%\" r=\"92%\"><stop offset=\"0%\" stop-color=\"#55555A\"/><stop offset=\"42%\" stop-color=\"#3E3F43\"/><stop offset=\"82%\" stop-color=\"#2E2F33\"/><stop offset=\"100%\" stop-color=\"#25262A\"/></radialGradient><radialGradient id=\"IC_wg\" cx=\"80%\" cy=\"18%\" r=\"30%\"><stop offset=\"0%\" stop-color=\"#FFDEC8\" stop-opacity=\"0.22\"/><stop offset=\"55%\" stop-color=\"#FFB999\" stop-opacity=\"0.08\"/><stop offset=\"100%\" stop-color=\"#FFB999\" stop-opacity=\"0\"/></radialGradient><radialGradient id=\"IC_au\" cx=\"136\" cy=\"274\" r=\"244\" gradientUnits=\"userSpaceOnUse\"><stop offset=\"0%\" stop-color=\"#FF9472\" stop-opacity=\"0.62\"/><stop offset=\"52%\" stop-color=\"#E8684A\" stop-opacity=\"0.30\"/><stop offset=\"100%\" stop-color=\"#E8684A\" stop-opacity=\"0\"/></radialGradient><radialGradient id=\"IC_b\" cx=\"34%\" cy=\"24%\" r=\"76%\"><stop offset=\"0%\" stop-color=\"#FFCCB8\"/><stop offset=\"56%\" stop-color=\"#F48F76\"/><stop offset=\"100%\" stop-color=\"#DE6246\"/></radialGradient><filter id=\"IC_glow\" x=\"-40%\" y=\"-40%\" width=\"180%\" height=\"180%\"><feGaussianBlur stdDeviation=\"5.5\" result=\"b\"/><feMerge><feMergeNode in=\"b\"/><feMergeNode in=\"SourceGraphic\"/></feMerge></filter><linearGradient id=\"IC_b1\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"1\"><stop offset=\"0%\" stop-color=\"#FFF7D9\"/><stop offset=\"100%\" stop-color=\"#F7E5A8\"/></linearGradient><linearGradient id=\"IC_b2\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"1\"><stop offset=\"0%\" stop-color=\"#FFEDE5\"/><stop offset=\"100%\" stop-color=\"#FFC7B5\"/></linearGradient><linearGradient id=\"IC_b3\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"1\"><stop offset=\"0%\" stop-color=\"#E6FFF7\"/><stop offset=\"100%\" stop-color=\"#BCEFD9\"/></linearGradient></defs><rect width=\"400\" height=\"400\" fill=\"url(#IC_bg)\"/><rect width=\"400\" height=\"400\" fill=\"url(#IC_wg)\"/><g><circle cx=\"136\" cy=\"274\" r=\"244\" fill=\"url(#IC_au)\"/><path d=\"M 134 102 C 234 97 312 168 308 278 C 304 388 232 454 126 448 C 20 442 -42 374 -36 266 C -30 166 42 107 134 102 Z\" fill=\"url(#IC_b)\"/><ellipse cx=\"88\" cy=\"162\" rx=\"34\" ry=\"15\" fill=\"#FFFFFF\" opacity=\"0.28\" transform=\"rotate(-20 88 162)\"/><g><ellipse cx=\"112\" cy=\"238\" rx=\"19.8\" ry=\"20.0\" fill=\"#161417\"/><ellipse cx=\"230\" cy=\"224\" rx=\"18.2\" ry=\"19.2\" fill=\"#161417\"/><circle cx=\"117.0\" cy=\"232.2\" r=\"6.2\" fill=\"#FFFFFF\" opacity=\"0.94\"/><circle cx=\"234.4\" cy=\"218.2\" r=\"5.7\" fill=\"#FFFFFF\" opacity=\"0.94\"/><g transform=\"translate(180 292) rotate(-7)\"><path d=\"M -35 0 Q 2.8 28 35 0\" fill=\"none\" stroke=\"#161417\" stroke-width=\"13.5\" stroke-linecap=\"round\"/></g></g><g filter=\"url(#IC_glow)\"><rect x=\"292\" y=\"54\" width=\"18\" height=\"44\" rx=\"9\" fill=\"url(#IC_b1)\"/><rect x=\"318\" y=\"38\" width=\"18\" height=\"76\" rx=\"9\" fill=\"url(#IC_b2)\"/><rect x=\"344\" y=\"48\" width=\"18\" height=\"54\" rx=\"9\" fill=\"url(#IC_b3)\"/></g></g>";

let iconId = 0;
/** The app's icon as SVG: G1-A in a 120-unit square, ids made unique per call. `round` = the corner radius in icon
 *  units (0: a full square, as the stores mask it). */
export function iconSVG(round = 27) {
  const id = "ic" + (iconId++) + "g";
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120" aria-hidden="true" focusable="false">`
    + `<defs><clipPath id="${id}c"><rect width="120" height="120" rx="${round}"/></clipPath></defs>`
    + `<g clip-path="url(#${id}c)"><g transform="scale(0.3)">${APP_ICON.replace(/IC_/g, id + "_")}</g></g></svg>`;
}

// -- Seasons: the costume of the day (PixelCostumes.season in the apps, the Goutte's costumes of the same ids) ---------

function easter(y) {
  const a = y % 19, b = Math.floor(y / 100), c = y % 100, d = Math.floor(b / 4), e = b % 4, f = Math.floor((b + 8) / 25);
  const g = Math.floor((b - f + 1) / 3), h = (19 * a + b - d - g + 15) % 30, i = Math.floor(c / 4), k = c % 4;
  const l = (32 + 2 * e + 2 * i - h - k) % 7, m = Math.floor((a + 11 * h + 22 * l) / 451);
  return new Date(y, Math.floor((h + l - 7 * m + 114) / 31) - 1, (h + l - 7 * m + 114) % 31 + 1);
}
/** Today's event (Halloween, Christmas…), or null. `?costumes=<event id>` or `?costumes=none` overrides it. */
export function seasonOn(date = new Date()) {
  const forced = W && new URLSearchParams(W.location.search).get("costumes");
  if (forced) return SEASONS.find(s => s.id === forced) || null;
  const md = String(date.getMonth() + 1).padStart(2, "0") + "-" + String(date.getDate()).padStart(2, "0");
  for (const s of SEASONS) {
    if (s.birthday) continue;
    if (s.easter) {
      const e = easter(date.getFullYear()), day = new Date(date.getFullYear(), date.getMonth(), date.getDate());
      const days = Math.round((day - e) / 86400000);
      if (days >= s.easter[0] && days <= s.easter[1]) return s;
    } else if (s.from <= s.to ? md >= s.from && md <= s.to : md >= s.from || md <= s.to) return s;
  }
  return null;
}
let dressed = 0;
/** The next costume of today's event, so Bips side by side wear different ones; null outside events. */
export function nextCostume() {
  const s = seasonOn();
  const worn = s ? s.costumes.filter(id => COSTUMES[id]) : [];
  return worn.length ? worn[dressed++ % worn.length] : null;
}

// -- Animalese ----------------------------------------------------------------------------------------------------

let audio;
export const sound = { on: true };
const VOWELS = { a: [800, 1250], e: [480, 1850], i: [300, 2300], o: [520, 900], u: [330, 850], y: [300, 2100] };
const PLOSIVES = new Set("bdgkpqt"), FRICATIVES = new Set("cfhjsvxz");

export function audioContext() {
  audio ??= new (W.AudioContext || W.webkitAudioContext)();
  if (audio.state === "suspended") audio.resume();
  return audio;
}

function voiceFor(c, mood) {
  const v = { base: c.pitch, syl: 0.055, spread: 2.5, drift: 0, bounce: 0, vol: 0.28 };
  if (mood === "rire") { v.base *= 1.25; v.syl = 0.045; v.bounce = 3; }
  if (mood === "surpris" || mood === "boing") { v.base *= 1.15; v.drift = 5; }
  if (mood === "happy") { v.base *= 0.92; v.syl = 0.075; v.spread = 1.2; v.vol = 0.22; }
  if (mood === "vertige") { v.syl = 0.07; v.drift = -7; v.spread = 3.5; }   // BipBabble's « dizzy »
  return v;
}

function syllable(f0, [f1, f2], dur, rate, onset, vol) {
  const n = Math.floor(rate * dur), out = new Float32Array(n), harmonics = [];
  for (let k = 1; k * f0 < Math.min(5000, rate / 2.2); k++) {
    const f = k * f0, shape = Math.exp(-(((f - f1) / 260) ** 2)) + 0.7 * Math.exp(-(((f - f2) / 320) ** 2)) + 0.06;
    harmonics.push([k, shape / k ** 0.6]);
  }
  const norm = harmonics.reduce((s, h) => s + h[1], 0), attack = rate * 0.004, release = rate * 0.018;
  const onsetLen = onset ? Math.floor(rate * (onset === "p" ? 0.006 : 0.014)) : 0;
  let phase = 0;
  for (let i = 0; i < n; i++) {
    phase += 2 * Math.PI * f0 * (1 + 0.04 * i / n) / rate;
    let value = 0;
    for (const [k, a] of harmonics) value += a * Math.sin(k * phase);
    let sample = (value / norm) * Math.min(1, i / attack) * Math.min(1, (n - i) / release);
    if (i < onsetLen) {
      const burst = (Math.random() * 2 - 1) * (onset === "p" ? 0.5 : 0.22);
      sample = sample * i / onsetLen + burst * (1 - i / onsetLen);
    }
    out[i] = sample * vol;
  }
  return out;
}

export function babble(text, c, mood) {
  if (!sound.on || !W) return;
  const ctx = audioContext(), rate = ctx.sampleRate, v = voiceFor(c, mood);
  const letters = [...text.toLowerCase().normalize("NFD").replace(/[̀-ͯ]/g, "")];
  const sayable = letters.filter(ch => /\p{L}/u.test(ch));
  if (!sayable.length) return;
  const ending = [...letters].reverse().find(ch => !/\s|♡/.test(ch));
  const drift = v.drift + (ending === "?" ? 4 : ending === "!" ? 2 : ending === "…" ? -3 : 0);
  const out = [];
  let spoken = 0, last = VOWELS.a;
  for (const ch of letters) {
    if (/\s|,/.test(ch)) { out.push(new Float32Array(Math.floor(rate * v.syl * 0.8))); continue; }
    if (!/\p{L}/u.test(ch)) continue;
    const progress = sayable.length > 1 ? spoken / (sayable.length - 1) : 0;
    const semis = ((ch.codePointAt(0) % 5) - 2) / 2 * v.spread + drift * progress + (spoken % 2 === 0 ? v.bounce : -v.bounce / 2);
    if (VOWELS[ch]) last = VOWELS[ch];
    out.push(syllable(v.base * Math.pow(2, semis / 12), VOWELS[ch] ?? last, v.syl, rate, PLOSIVES.has(ch) ? "p" : FRICATIVES.has(ch) ? "f" : "", v.vol));
    spoken++;
  }
  const total = out.reduce((n, a) => n + a.length, 0), buffer = ctx.createBuffer(1, total, rate), data = buffer.getChannelData(0);
  let at = 0;
  for (const part of out) { data.set(part, at); at += part.length; }
  const src = ctx.createBufferSource();
  src.buffer = buffer;
  src.connect(ctx.destination);
  src.start();
}


// -- A Bip on the page ----------------------------------------------------------------------------------------------

/** A page's own motion (goutte-motion.json's format: dur, loop, still, tracks, eyes, mouth, fx), e.g. the 404's;
 *  `reaction`: a tap reaction too, for react(name). */
export function addMotion(name, motion, reaction = false) {
  G.M.motions[name] = motion;
  if (reaction) REACTIONS[name] = name;
}
/** How long a mood, reaction or moment lasts (seconds). */
export const durationOf = name => G.motion(name === "happyJump" ? "happy" : REACTIONS[name] || G.M.moments[name] || motionOf(name)).dur;

const pick = a => a[Math.floor(Math.random() * a.length)];
const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
const living = new Set();
let pointer = null, pointerAt = 0;   // the page's pointer: Bips at rest glance at it
if (W) {
  W.addEventListener("pointermove", e => { pointer = { x: e.clientX, y: e.clientY }; pointerAt = performance.now(); }, { passive: true });
  W.addEventListener("pointerleave", () => { pointer = null; });
  // the system turns dark or light: every Bip drawn again (the hairline round a body that melts into the page)
  if (DARK && DARK.addEventListener) DARK.addEventListener("change", () => { for (const bip of living) { bip.key = ""; bip.render(); } });
}
// What a reaction says (the site's lines) and how it sounds.
const SAYS = { boing: "boing", clin: "wink", rire: "giggle", regard: "hop", surpris: "surprised", vertige: "dizzy" };
// Taps: three quick ones (1.2 s) make a happy jump; eight within 6 s (the old Bips' count) make it dizzy.
const QUICK = [3, 1200], DIZZY = [8, 6000];
const q = (x, step) => Math.round((x || 0) / step);

/**
 * `new Bip(element, "daily", { interactive, lines, mood, costume })`: draws a Goutte in `element` (any size: the SVG
 * fills it), alive in its state; when interactive, a tap plays one of the apps' reactions (three quick taps: a happy
 * jump with a heart; eight within six seconds: dizzy, « Tout tourne… »). `costume`: a costume id, or true for today's
 * event (Halloween…). `bip.mood` changes its state from outside, `bip.play("done")` plays a moment once.
 */
export class Bip {
  constructor(element, category, options = {}) {
    this.c = CATEGORIES[category] || CATEGORIES.daily;
    this.el = element;
    this.lines = options.lines ?? {};
    this.base = options.mood ?? "idle";
    this.costume = options.costume === true ? nextCostume() : (options.costume || null);
    this.t = this.c.index * 1.37;
    this.phase = this.c.index * 0.83;   // its blink, apart from its neighbours'
    this.reaction = null;
    this.moment = null;
    this.visible = false;
    this.key = "";
    this.el.classList.add("bip");
    this.box = document.createElement("div");
    this.box.className = "bip-svg";
    this.el.append(this.box);
    if (options.interactive) this.listen();
    // off screen a Bip stands still: no frame drawn for it, its element's own CSS motion (a bob…) paused
    if ("IntersectionObserver" in W) new IntersectionObserver(([entry]) => {
      this.visible = entry.isIntersecting;
      this.el.style.animationPlayState = this.visible ? "" : "paused";
      if (this.visible) wake();
    }, { rootMargin: "120px" }).observe(this.el);
    else this.visible = true;
    living.add(this);
    wake();
    this.render();
  }

  set mood(value) { this.base = value; this.t = 0; this.key = ""; }
  get mood() { return this.base; }
  /** Plays a moment once (« done », « oops », « wave », « born », « sent »), then back to its state. */
  play(moment) {
    if (!MOMENTS[moment]) return;
    this.moment = moment; this.momentT = 0;
    if (REDUCED) setTimeout(() => { this.moment = null; this.render(); }, 1400);
    this.render();
  }
  /** Stops drawing it and empties its element. */
  remove() { living.delete(this); this.el.innerHTML = ""; }

  react(name) {
    this.reaction = REACTIONS[name] ? name : pick(REACTION_ORDER);
    this.rt = 0;
    if (REDUCED) { clearTimeout(this.still); this.still = setTimeout(() => { this.reaction = null; this.render(); }, 1400); this.render(); }
  }

  say(text) {
    if (!text) return;
    if (!this.bubble) {
      this.bubble = document.createElement("div");
      this.bubble.className = "bip-bubble";
      this.el.append(this.bubble);
    }
    this.bubble.textContent = text;
    this.bubble.classList.add("show");
    clearTimeout(this.bubbleTimer);
    this.bubbleTimer = setTimeout(() => this.bubble.classList.remove("show"), 1600);
    babble(text, this.c, this.reaction);
  }
  line(kind) { return pick(this.lines[kind] ?? [""]); }

  tapped() {
    const now = performance.now();
    if (this.reaction === "vertige") return;   // still dizzy: it waits until the world stops turning
    this.taps = (this.taps || []).filter(t => now - t < QUICK[1]).concat(now);
    this.pokes = (this.pokes || []).filter(t => now - t < DIZZY[1]).concat(now);
    if (this.pokes.length >= DIZZY[0]) {
      this.taps = []; this.pokes = [];
      this.react("vertige");
      this.say(this.line("dizzy"));
      return;
    }
    if (this.taps.length >= QUICK[0]) {
      this.taps = [];
      this.reaction = "happyJump"; this.rt = 0;
      this.say(this.line("thanks"));
      if (REDUCED) { clearTimeout(this.still); this.still = setTimeout(() => { this.reaction = null; this.render(); }, 1400); this.render(); }
      return;
    }
    this.react();
    this.say(this.line(SAYS[this.reaction]));
  }

  listen() {
    this.el.tabIndex = 0;
    this.el.setAttribute("role", "button");
    this.el.addEventListener("pointerdown", () => { try { audioContext(); } catch { /* no sound */ } });
    this.el.addEventListener("click", () => this.tapped());
    this.el.addEventListener("keydown", e => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); this.tapped(); } });
  }

  /** The motion it plays now and how far into it: a reaction, else a moment, else its state's. */
  motionNow() {
    if (this.reaction) return [this.reaction === "happyJump" ? "happy" : REACTIONS[this.reaction], this.rt];
    if (this.moment) return [G.M.moments[this.moment], this.momentT];
    return [motionOf(this.base), this.t];
  }

  tick(dt) {
    this.t += dt;
    if (this.moment) { this.momentT += dt; if (this.momentT >= MOMENTS[this.moment]) this.moment = null; }
    if (this.reaction) { this.rt += dt; if (this.rt >= durationOf(this.reaction)) this.reaction = null; }
  }

  render() {
    const still = REDUCED, [name, t] = this.motionNow();
    const f = G.frame(name, t, { phase: this.phase, still });
    // At rest, its eyes on the pointer when it moves nearby (as far as the motions' own glances go).
    if (!still && name === "idle" && pointer && performance.now() - pointerAt < 2500) {
      const r = this.el.getBoundingClientRect();
      const dx = pointer.x - (r.left + r.width / 2), dy = pointer.y - (r.top + r.height / 2);
      if (Math.hypot(dx, dy) < 600) { f.gx += clamp(dx / (r.width || 48), -1, 1) * 3; f.gy += clamp(dy / (r.height || 48), -1, 1) * 2; }
    }
    const size = this.el.clientWidth || 48, page = pageNow(), CO = costumeOf(this.costume);
    // drawn again only when what shows changes (each value to a step the eye can't tell); effects and a costume's
    // swinging pieces run on their own clock, 15 times a second
    const moving = !still && (f.fx.length || (CO && (CO.items || []).some(it => it.wave || it.blink)) || (CO && CO.body && (CO.body.float || CO.body.paths)));
    const key = [name, f.eyes, f.mouth, q(f.dx, .25), q(f.dy, .25), q(f.sx, .004), q(f.sy, .004), q(f.rot, .3), q(f.gx, .25), q(f.gy, .25),
      q(f.blink, .08), q(f.mo, .06), q(f.er, .1), q(f.auraS, .01), q(f.shadowSX, .02), q(f.faceOp, .05), q(f.dropX, .5), q(f.dropY, .5),
      q(f.dropS, .05), q(f.check, .05), moving ? Math.floor(t * 15) : 0, Math.round(size), page, this.costume].join();
    if (key === this.key) return;
    this.key = key;
    this.box.innerHTML = finish(G.svg(this.c.palette, f, { size, page, costume: CO }));
  }
}

// At most 30 frames a second, and none at all while no Bip is on screen (the loop stops; a Bip coming into view
// starts it again; the browser stops frames in a hidden tab).
let raf = 0, last = 0;
function frame(now) {
  raf = 0;
  if (![...living].some(bip => bip.visible)) { last = 0; return; }
  raf = requestAnimationFrame(frame);
  if (last && now - last < 32) return;
  const dt = last ? Math.min(0.1, (now - last) / 1000) : 0;
  last = now;
  for (const bip of living) {
    if (!bip.visible) continue;
    if (!REDUCED) bip.tick(dt); else if (bip.reaction || bip.moment) bip.tick(dt);
    if (!REDUCED || bip.reaction || bip.moment || !bip.key) bip.render();
  }
}
function wake() { if (W && !raf) raf = requestAnimationFrame(frame); }
