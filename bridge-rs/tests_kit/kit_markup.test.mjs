// The kit's charts build SVG markup (kit.js `draw`, `legend`): nothing a page passes them, often what a person typed
// and the page kept (a « Couleur » field drawn with Bip.donut), may come out as markup (fix of the personal review of
// 30/11, P1). `node --test` (Mac); KIT_JS=<path> runs them against another kit.js.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const KIT_JS = fs.readFileSync(process.env.KIT_JS || path.join(REPO, "bridge-rs/assets/static/pagekit/kit.js"), "utf8");

// The least of a page for the kit's charts: every piece of markup they hand the browser, collected.
function kit() {
  const markup = [];
  const el = (tag) => {
    const attrs = {};
    const node = {
      tagName: tag.toUpperCase(), clientWidth: 360, style: {}, children: [], className: "",
      setAttribute: (k, v) => { attrs[k] = String(v); }, getAttribute: (k) => (k in attrs ? attrs[k] : null),
      appendChild: (c) => { node.children.push(c); return c; }, after() {},
      insertAdjacentHTML: (_, html) => { markup.push(html); },
      set innerHTML(html) { if (html) markup.push(html); }, get innerHTML() { return ""; },
    };
    return node;
  };
  const host = el("div");
  const doc = {
    documentElement: el("html"), readyState: "loading", addEventListener() {},
    querySelector: () => host, querySelectorAll: () => [],
    createElement: el, createElementNS: (_, tag) => el(tag), createTextNode: (text) => ({ nodeType: 3, text }),
  };
  doc.documentElement.lang = "fr";
  const window = {};
  const context = { window, document: doc, navigator: { userAgent: "iPhone", language: "fr" }, Math, String, Array,
    Number, JSON, Object, isFinite, parseFloat, MutationObserver: class { observe() {} }, addEventListener() {} };
  vm.createContext(context);
  vm.runInContext(KIT_JS, context);
  return { Bip: window.Bip, markup };
}

const PAYLOAD = '#e66"/><animate attributeName="x" dur="1s" onbegin="window.__pwned=1"/><image href="x" onerror="window.__pwned=2"/><path style="';
const BAD = [PAYLOAD, "red;background:url(https://x.test/a)", "url(#x)", "expression(alert(1))", "var(--c1)\" onload=\"x",
  "rgb(1,2,3)\"><script>x</script>", "</style><script>", { toString: () => '"/><b onclick="x' }, "#12345g", "javascript:x"];

const clean = (markup) => markup.join("\n").replace(/style="[^"<>]*"/g, "").replace(/<\/?(?:svg|g|path|rect|text|tspan|circle|line|title|span|i|defs|marker)\b[^<>]*>/g, "");

test("P1: a colour a person typed never comes out of a kit chart as markup", () => {
  for (const bad of BAD) {
    const { Bip, markup } = kit();
    Bip.donut("#c", { labels: ["A", "B"], values: [1, 2], colors: [bad, bad] });
    Bip.bars("#c", { labels: ["A", "B"], series: [{ name: "x", values: [1, 2] }, { name: "y", values: [2, 1] }], colors: [bad, bad] });
    Bip.line("#c", { labels: ["A", "B"], values: [1, 2], colors: [bad] });
    Bip.line("#c", { labels: ["A", "B"], series: [{ name: "x", values: [1, 2] }, { name: "y", values: [2, 1] }], colors: [bad, bad] });
    Bip.spark("#c", [1, 3, 2], { color: bad });
    const all = markup.join("\n");
    for (const sign of ["onbegin", "onerror", "onload", "onclick", "<animate", "<image", "<script", "url(", "expression", "javascript", "background"]) {
      assert.ok(!all.includes(sign), `${JSON.stringify(String(bad))} came out as markup (${sign}): ${all.slice(0, 300)}`);
    }
    assert.equal(clean(markup).replace(/[^<>]/g, ""), "", `markup left: ${clean(markup).slice(0, 300)}`);
  }
});

test("P1: a real colour is still drawn as it was given, anything else in the kit's colours", () => {
  for (const good of ["#e66", "#E0663A", "#e0663a80", "tomato", "var(--c3)", "var(--accent)", "rgb(10, 20, 30)", "rgba(10,20,30,.5)", "hsl(120 50% 40%)"]) {
    const { Bip, markup } = kit();
    Bip.donut("#c", { labels: ["A"], values: [1], colors: [good] });
    assert.ok(markup.join("").includes("fill:" + good + ";"), `${good} lost: ${markup.join("").slice(0, 300)}`);
  }
  const { Bip, markup } = kit();
  Bip.donut("#c", { labels: ["A", "B"], values: [1, 2], colors: [PAYLOAD, "#e66"] });
  assert.ok(markup.join("").includes("fill:var(--c1);"), "a bad colour gets the kit's own");
  Bip.spark("#s", [1, 2], { color: PAYLOAD });
  assert.ok(markup.join("").includes("stroke:var(--accent);"), "a bad spark colour gets the kit's own");
});

test("P1: labels, titles, units and centre text are text in the chart, never markup", () => {
  const { Bip, markup } = kit();
  const t = '<img src=x onerror="window.__pwned=1">';
  Bip.donut("#c", { labels: [t, t], values: [1, 2], center: t, unit: t });
  Bip.bars("#c", { labels: [t], values: [1], unit: t, series: [{ name: t, values: [1] }, { name: t, values: [2] }] });
  Bip.line("#c", { labels: [t, t], values: [1, 2], unit: t, series: [{ name: t, values: [1, 2] }, { name: t, values: [2, 1] }] });
  Bip.donut("#c", { labels: ["a"], values: [t], height: t });
  Bip.bars("#c", { labels: ["a"], values: [t], goal: t, height: t, highlight: t });
  Bip.line("#c", { labels: ["a", "b"], values: [t, 1], goal: t, height: t });
  Bip.spark("#c", [t, 1], { height: t });
  const all = markup.join("\n");
  assert.ok(!/<img|onerror="/.test(all), all.slice(0, 400));
});
