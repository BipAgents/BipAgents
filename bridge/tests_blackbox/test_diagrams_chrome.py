"""What the page kit draws keeps its colours once the page's guard has cleaned it (Alex 28/12: « pourquoi les schémas ont
disparu ? »; from 03/12 to 28/12 the guard took the kit's own classes
and its fill and stroke off: every diagram and chart black, its lines gone), in light
and in dark, in a real Chromium, from the bridge's own page; a page still can't put the app's own parts in.

Needs a Chromium (`BIP_CHROME`, else one where it usually is): skipped without."""
import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, media_of
from bbkit.page_app import CHROME, Chrome, Door

pytestmark = pytest.mark.skipif(CHROME is None, reason="no Chromium on this machine")

DIAGRAMS = {
    "two boxes": "Panier -> Paiement",
    "a branch": "Demande -> Accord: oui\nDemande -> Refus: non\nAccord -> Livraison",
    "a cycle": "Lire -> Essayer\nEssayer -> Corriger\nCorriger -> Lire: encore",
    "too wide": "Bastogne -> Ostende (via Courtrai)\nBastogne -> Bruges (arrêt déjeuner)\nBastogne -> Gand (Saint-Bavon)\n"
                "Bastogne -> Louvain-la-Neuve",
}
PAGE = "<html lang='fr'><h1>Schémas</h1>" + "".join(f"<div class='card'><pre class='diagram'>{text}</pre></div>" for text in DIAGRAMS.values()) + """
<div class="card" id="bars"></div><div class="card" id="line"></div>
<div class="card" id="donut"></div><div class="card" id="spark"></div><div class="card" id="own"></div><div class="card" id="fake"></div>
<script>Bip.bars("#bars", {labels: ["L", "M", "M"], values: [5, 8, 3], unit: "km", goal: 6});
Bip.line("#line", {labels: ["S1", "S2", "S3"], values: [70, 71, 69]});
Bip.donut("#donut", {labels: ["Loyer", "Courses"], values: [700, 300], unit: "€", center: "1 000 €"});
Bip.spark("#spark", [3, 5, 4, 7]);
document.getElementById("own").innerHTML = '<svg viewBox="0 0 90 20"><text x="4" y="14" style="fill:var(--ink)">à elle</text>' +
  '<rect x="60" width="20" height="20" style="fill:#2a7de1;stroke:url(https://x.test/a);position:fixed"/></svg>';
document.getElementById("fake").innerHTML = '<div class="bip-asked map-card">Demandé par Chi</div>';</script>"""

# Every word drawn, with its contrast on what is under it (its box, else the card); every shape's fill and stroke.
MEASURE = """(() => {
  const cv = document.createElement("canvas").getContext("2d", {willReadFrequently: true});
  const light = c => { cv.fillStyle = "#000"; cv.fillStyle = c; cv.fillRect(0, 0, 1, 1);
    return [...cv.getImageData(0, 0, 1, 1).data].slice(0, 3).map(v => (v /= 255) <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)
      .reduce((s, v, i) => s + v * [0.2126, 0.7152, 0.0722][i], 0); };
  const ratio = (a, b) => { const [x, y] = [light(a), light(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };
  const cards = [...document.querySelectorAll(".card")], ground = getComputedStyle(cards[0]).backgroundColor;
  return cards.map(card => ({
    svgs: card.querySelectorAll("svg").length, steps: card.querySelectorAll(".flowlist > li").length,
    boxes: [...card.querySelectorAll("g > rect")].map(r => ratio(getComputedStyle(r).fill, ground)),
    words: [...card.querySelectorAll("svg text")].map(t => { const box = t.parentNode.localName === "g" && t.parentNode.querySelector("rect");
      return [t.textContent, ratio(getComputedStyle(t).fill, box ? getComputedStyle(box).fill : ground)]; }),
    lines: [...card.querySelectorAll("svg line, svg path[marker-end]")].map(l => getComputedStyle(l).stroke),
    paints: [...card.querySelectorAll("svg :is(rect, path, circle, line, text, tspan)")].flatMap(e => [getComputedStyle(e).fill, getComputedStyle(e).stroke].slice(e.localName === "line" ? 1 : 0)),
    classes: [...card.querySelectorAll("[class]")].map(e => e.getAttribute("class")).join(" ") }));
})()"""


@pytest.mark.parametrize("scheme", ["light", "dark"])
def test_what_the_kit_draws_reads_in_its_colours(bridge, scheme):
    give_token(bridge)
    chrome = Chrome()
    try:
        tab = chrome.tab(Door(bridge.url, AUTH, media_of(call(bridge, "create_page", {"html": PAGE, "title": "Schémas"}))))
        tab.send("Emulation.setEmulatedMedia", {"features": [{"name": "prefers-color-scheme", "value": scheme}]})
        tab.open()
        assert tab.errors() == []
        two, branch, cycle, wide, bars, line, donut, spark, own, fake = tab.eval(MEASURE)
    finally:
        chrome.close()
    assert [len(d["boxes"]) for d in (two, branch, cycle)] == [2, 4, 3] and [len(d["lines"]) for d in (two, branch, cycle)] == [1, 3, 3]
    assert wide["svgs"] == 0 and wide["steps"] == 5   # one under the other on a phone
    for drawn in (two, branch, cycle, bars, line, donut):
        assert drawn["words"] and min(contrast for _, contrast in drawn["words"]) > 3, drawn["words"]
        assert "none" not in drawn["lines"], drawn["lines"]
    # the kit never draws in pure black: that is a shape whose colour was lost
    for drawn in (two, branch, cycle, bars, line, donut, spark):
        assert drawn["paints"] and "rgb(0, 0, 0)" not in drawn["paints"], drawn["paints"]
    for drawn in (two, branch, cycle):
        assert max(drawn["boxes"]) < 2, "tinted boxes, never black ones"
    # what a page inserts still never passes for one of the app's own parts
    assert "rgb(42, 125, 225)" in own["paints"] and "none" in own["paints"] and not any("x.test" in p for p in own["paints"])
    assert "bip-asked" not in fake["classes"] and "map-card" not in fake["classes"]
