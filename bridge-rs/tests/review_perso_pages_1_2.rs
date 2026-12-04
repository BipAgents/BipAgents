//! Red tests of the personal account's independent review of `bridge-pages-1-2` (30/11). On 02eed4a4e they fail:
//! see passation-pro/briefs/review-perso-bridge-pages-1-2.md.

use bipbridge::{page_store, pages};
use serde_json::json;

/// P1: a page that keeps typed text (localStorage) and draws it with the kit's charts only. The kit put `spec.colors`
/// raw into SVG markup (kit.js `color()`, `insertAdjacentHTML`). Fixed in the kit itself (fix-perso-pages): a colour
/// passes only in a colour's strict forms, else the kit's own; so the guard, which reads only the agent's code, has
/// nothing to refuse here and such a page is kept. What the kit draws is proved in Chromium
/// (test_review_perso_pages_1_2_chrome.py) and in Node (tests_kit/kit_markup.test.mjs).
#[test]
fn p1_a_page_drawing_typed_text_as_kit_chart_colours_is_safe() {
    let source = r##"<html lang="fr"><input id="cat"><input id="col" placeholder="Couleur">
<button id="add">Ajouter</button><div id="chart"></div>
<script>
  const cats = JSON.parse(localStorage.getItem("cats") || "[]");
  function draw() { Bip.donut("#chart", { labels: cats.map(c => c.name), values: cats.map(() => 1), colors: cats.map(c => c.color) }); }
  document.getElementById("add").addEventListener("click", () => {
    cats.push({ name: document.getElementById("cat").value, color: document.getElementById("col").value });
    localStorage.setItem("cats", JSON.stringify(cats)); draw();
  });
  draw();
</script>"##;
    assert!(pages::draws_typed_link(source).is_none(), "a page drawing with the kit only is no HTML of its own");
    let kit = pages::kit_js();
    assert!(kit.contains("var color = function (spec, i) { return paint(spec.colors && spec.colors[i]"), "kit colours unchecked");
    assert!(kit.contains("paint(spec.color, \"var(--accent)\")"), "spark colour unchecked");
    assert!(!kit.contains("div.innerHTML"), "the legend is made element by element");
}

/// D1, what is left. Alex's decision of 30/11: only ±1 steps add up (a shared counter: two +1 at once give +2),
/// anything else is the last value (the page's). A step 1 -> 2 on both sides IS two +1 (nothing tells it from a
/// counter's), so it gives 3; a rating 3 -> 5 / 3 -> 4, or a step 1 -> 3 / 1 -> 2, is the page's.
#[test]
fn d1_rest_only_steps_of_one_add_up() {
    assert_eq!(page_store::merge3(Some(&json!(1)), Some(&json!(2)), Some(&json!(2))), Some(json!(3)));
    let step = page_store::merge3(Some(&json!(1)), Some(&json!(3)), Some(&json!(2)));
    assert_eq!(step, Some(json!(3)), "step 1 -> 3 here, 1 -> 2 there became {step:?}");
    let rating = page_store::merge3(Some(&json!({"stars": 3})), Some(&json!({"stars": 5})), Some(&json!({"stars": 4})));
    assert_eq!(rating, Some(json!({"stars": 5})), "a 1-5 rating became {rating:?}");
    assert_eq!(page_store::merge3(Some(&json!(5)), Some(&json!(6)), Some(&json!(9))), Some(json!(6)));
    assert_eq!(page_store::merge3(Some(&json!(5)), Some(&json!(4)), Some(&json!(6))), Some(json!(5)));
}
