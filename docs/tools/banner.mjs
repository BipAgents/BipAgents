// Builds docs/bips.svg, the animated README banner: the eight Bips, the Goutte in each kind of agent's palette, drawn
// by the websites' engine (site/src/shared/bips.js over the apps' renderer, internal/design/goutte/), each bobbing.
// CSS animations only (GitHub shows SVG through <img>, scripts never run). Run: node docs/tools/banner.mjs
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "../..");
// The engine, as site/build.py writes it for the sites (bips.js and goutte.js), in a temporary folder.
const dir = mkdtempSync(join(tmpdir(), "bips-banner-"));
execFileSync("python3", [join(ROOT, "site/build.py"), "--engine", dir]);
const { CATEGORIES, bipSVG } = await import(pathToFileURL(join(dir, "bips.js")).href);
rmSync(dir, { recursive: true, force: true });

const W = 120, step = 123.5, height = 150;
const width = 988;
const bips = Object.keys(CATEGORIES).map((category, i) =>
  `<g class="bob" style="animation-delay:-${(i * 0.4).toFixed(1)}s">`
  + bipSVG({ category, still: true, size: W, sized: true, prefix: `b${i}` })
    .replace("<svg ", `<svg x="${(i * step).toFixed(1)}" y="15" `)
  + "</g>");

const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} ${height}" width="${width}" height="${height}">
<title>The BipAgents Bips</title>
<style>
  .bob { animation: bob 3.2s ease-in-out infinite; }
  @keyframes bob { 0%, 100% { transform: translateY(0); } 50% { transform: translateY(-6px); } }
  @media (prefers-reduced-motion: reduce) { .bob { animation: none; } }
</style>
${bips.join("\n")}
</svg>
`;
writeFileSync(join(ROOT, "docs/bips.svg"), svg);
console.log(`docs/bips.svg: ${svg.length} bytes`);
