// A drawing made of characters is no diagram (Alex 28/12: his Wellness agent's plank came out as boxes and arrows).
// `node --test` (Mac).
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";

const KIT_JS = fs.readFileSync(new URL("../assets/static/pagekit/kit.js", import.meta.url), "utf8");

function drawn(text) {
  const made = [];
  const el = (tag) => ({ tag, children: [], className: "", clientWidth: 320, setAttribute() {}, getAttribute: () => null,
    appendChild(c) { this.children.push(c); return c; }, set innerHTML(html) { made.push(html); }, firstChild: { tag: "svg" } });
  const host = Object.assign(el("pre"), { textContent: text, className: "diagram", replaceWith(other) { this.gone = other.tag; } });
  const doc = { documentElement: el("html"), readyState: "loading", addEventListener() {}, querySelector: () => host, createElement: el };
  const window = {};
  vm.runInNewContext(KIT_JS, { window, document: doc, navigator: { userAgent: "iPhone", language: "fr" } });
  window.Bip.diagram(host);
  return host;
}

test("a drawing in characters stays as it was written", () => {
  for (const art of ["   O\n  /|\\\n / ==== \\_____\n●────┴────┴────────●\n↑ coudes   ↑ pieds\nCorps aligné tête-talons", "O\n/|\\\n/ \\", "O--->\n  |"]) {
    const host = drawn(art);
    assert.equal(host.gone, undefined, art);
    assert.deepEqual([host.className, host.textContent], ["drawn", art]);
  }
});

test("a diagram is still drawn", () => {
  for (const text of ["A -> B\nB -> C: oui", "🏠 -> 🏢", "Payé -> ?", "Payé -> ✓", "A -> +", "Avant\n---\nAprès", "Étape 1\nÉtape 2", "// note\nCommande -> Livraison"]) {
    assert.notEqual(drawn(text).gone, undefined, text);
  }
});
