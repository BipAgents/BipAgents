// The site's Bips (site/src/shared/bips.js over goutte.js, as site/build.py writes them) against the Goutte's reference
// numbers (internal/design/goutte/goutte-fixtures.json, which the apps' GoutteTests / GoutteTest compare to):
//
//     node site/check-motions.mjs
//
// Every motion's frames, every palette and every costume piece within 0.001 of the fixtures; then every mood, reaction,
// moment and season the site uses names a motion or a costume the Goutte has, and every motion and costume draws at the
// renderer's three tiers (22, 44 and 120 px) without a markup error. Exits 1 on any difference.
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const dir = mkdtempSync(join(tmpdir(), "bips-"));
execFileSync("python3", [join(ROOT, "site/build.py"), "--engine", dir]);
const m = await import(pathToFileURL(join(dir, "bips.js")).href);
const G = (await import(pathToFileURL(join(dir, "goutte.js")).href)).default;
rmSync(dir, { recursive: true, force: true });
const ref = JSON.parse(readFileSync(join(ROOT, "internal/design/goutte/goutte-fixtures.json"), "utf8"));

let failures = 0, checked = 0;
const fail = msg => { failures++; if (failures <= 20) console.error("✗", msg); };
const num = (a, b, w) => { if (Math.abs((a ?? 0) - (b ?? 0)) > 0.001) fail(`${w}: ${a} ≠ ${b}`); };
const hex = n => "#" + (n >>> 0).toString(16).padStart(6, "0").toUpperCase();

// The motions, sampled as fixtures.js samples them.
for (const fr of ref.frames) {
  const opts = { phase: fr.phase || 0, still: fr.still };
  if (fr.level != null) opts.level = fr.level;
  const f = G.frame(fr.motion, fr.t, opts), w = `${fr.motion} @ ${fr.t}${fr.still ? " still" : ""}`;
  for (const [k, v] of Object.entries(fr.values)) num(f[k], v, `${w}.${k}`);
  num(f.blink, fr.blink, `${w}.blink`);
  if (f.eyes !== fr.eyes || f.mouth !== fr.mouth) fail(`${w}: ${f.eyes}/${f.mouth} ≠ ${fr.eyes}/${fr.mouth}`);
  checked++;
}
// The palettes: the 14 Pixel colours and a few of one's own.
for (const [body, p] of Object.entries(ref.palettes)) {
  const mine = G.paletteFor("daily", body);
  for (const k of ["light", "mid", "rich", "aura", "ink", "sparkle"]) if (hex(mine[k]) !== p[k]) fail(`palette ${body}.${k}: ${hex(mine[k])} ≠ ${p[k]}`);
  if (mine.id !== p.id) fail(`palette ${body}: ${mine.id} ≠ ${p.id}`);
}
// The costumes' pieces, on the fixtures' frames.
for (const [id, frames] of Object.entries(ref.costumes)) {
  if (!m.COSTUMES[id]) { fail(`costume ${id}: missing on the site`); continue; }
  for (const fr of frames) {
    const f = G.frame(fr.motion, fr.t);
    for (const [layer, pieces] of Object.entries(fr.layers)) {
      const mine = G.costumePieces(m.COSTUMES[id], layer, f, false);
      if (mine.length !== pieces.length) { fail(`costume ${id} ${fr.motion} ${layer}: ${mine.length} pieces ≠ ${pieces.length}`); continue; }
      mine.forEach((pc, i) => pc.m.forEach((v, k) => num(v, pieces[i].m[k], `costume ${id} ${fr.motion} ${layer} #${i}`)));
    }
  }
}

// What the site asks for exists.
for (const mood of ["idle", "happy", "think", "talk", "speaking", "listen", "work", "content", "sleep", "error", "grumpy", "surprised", "asking"]) {
  const svg = m.bipSVG({ mood, t: 0.4, size: 60, still: false });
  if (!svg.startsWith("<svg") || /NaN|undefined/.test(svg)) fail(`mood ${mood}: no drawing`);
}
for (const [reaction, motion] of Object.entries(m.REACTIONS)) if (!G.M.motions[motion]) fail(`reaction ${reaction}: no motion ${motion}`);
for (const r of ["boing", "clin", "rire", "regard", "surpris", "vertige"]) if (!m.REACTIONS[r]) fail(`reaction ${r}: missing`);
for (const moment of ["done", "oops", "wave", "born", "sent"]) if (!m.MOMENTS[moment]) fail(`moment ${moment}: missing`);
for (const s of m.SEASONS) for (const id of s.costumes) if (!m.COSTUMES[id]) fail(`season ${s.id}: no costume ${id}`);

// Every motion and every costume draws at the three tiers.
for (const motion of Object.keys(G.M.motions)) {
  for (const costume of [null, ...Object.keys(m.COSTUMES)]) {
    for (const size of [22, 44, 120]) {
      const svg = m.bipSVG({ category: "creative", mood: motion, t: 1.3, costume, size, still: false });
      if (!svg.startsWith("<svg") || /NaN|undefined|Infinity/.test(svg)) fail(`draw ${motion} ${costume} ${size}`);
    }
  }
}
// With reduced motion a reaction is one still picture, whatever the time (its ids aside: each drawing numbers its own).
const noIds = svg => svg.replace(/(id="|url\(#)[A-Za-z]*\d+[A-Za-z]?/g, "$1x");
if (noIds(m.bipSVG({ reaction: "vertige", t: 0, still: true })) !== noIds(m.bipSVG({ reaction: "vertige", t: 1.7, still: true })))
  fail("vertige: no still image with reduced motion");

console.log(failures ? `${failures} difference(s)` : `ok: ${checked} frames, the palettes and the costumes match the Goutte's fixtures; every mood, reaction, moment and costume draws`);
process.exit(failures ? 1 : 0);
