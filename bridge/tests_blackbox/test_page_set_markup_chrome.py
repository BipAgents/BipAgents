"""Bip.set draws simple markup, safely (Alex 03/12, 1.2 on Android: a Tricount's « Solde de chacun » and « Transferts à
faire » cards showed `<b>Solde de chacun</b><div class="row between">…` as raw text). Since 1.2 a page with fields or
localStorage is refused for innerHTML (pages.rs `draws_typed_html`), so the model passes its HTML to Bip.set, which
wrote text only. Now Bip.set keeps plain elements and their class, and drops whatever could run or load, whoever typed
it. In a real Chromium, through the app's door."""
import time

import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, media_of
from bbkit.page_app import CHROME, Chrome, Door

pytestmark = pytest.mark.skipif(CHROME is None, reason="no Chromium on this machine")


@pytest.fixture
def chrome():
    browser = Chrome()
    yield browser
    browser.close()


# The shape of Alex's page: fields, localStorage, the balances built as an HTML string and given to Bip.set; the
# expense's label (typed by anyone) goes into that string as it is.
TRICOUNT = """<html lang="fr"><h1>Tricount — Moi, Fabien, John</h1>
<div class="card"><input id="what" placeholder="Quoi ?"> <input id="amount" inputmode="decimal" placeholder="Montant €">
<button id="add">Ajouter</button></div>
<div class="card" id="solde"></div>
<div class="card" id="last"></div>
<p id="plain"></p><p id="lt"></p>
<script>
  const people = ["Moi", "Fabien", "John"];
  function load() { return JSON.parse(localStorage.getItem("ops") || "[]"); }
  function draw() {
    const ops = load(), share = {};
    people.forEach(p => share[p] = 0);
    ops.forEach(o => { share.Moi += o.cents * 2 / 3; share.Fabien -= o.cents / 3; share.John -= o.cents / 3; });
    let html = "<b>Solde de chacun</b>";
    people.forEach(p => {
      const v = share[p] / 100;
      html += '<div class="row between"><span>' + p + '</span><b class="' + (v < 0 ? "bad" : "good") + '">' +
              Bip.fmt(v, 2, "€") + "</b></div>";
    });
    Bip.set("#solde", html);
    Bip.set("#last", ops.length ? "<b>Dernière :</b> " + ops[ops.length - 1].what : "");
    Bip.set("#plain", 42);
    Bip.set("#lt", "3 < 5 et x<y");
  }
  document.getElementById("add").addEventListener("click", () => {
    const ops = load();
    ops.push({ what: document.getElementById("what").value, cents: Math.round(parseFloat(document.getElementById("amount").value) * 100) });
    localStorage.setItem("ops", JSON.stringify(ops));
    draw();
  });
  addEventListener("storage", draw);
  draw();
</script>"""

PAYLOAD = ('<img src=x onerror="window.__pwned=1"><b class="x" onclick="window.__pwned=2" style="color:red">Resto</b>'
           '<a href="javascript:window.__pwned=3">lien</a><script>window.__pwned=4</script>'
           '<svg><animate onbegin="window.__pwned=5" attributeName="x" dur="1s"/></svg><input id="evil" value="x">'
           '<iframe srcdoc="<script>parent.__pwned=6</script>"></iframe><u class="bad&quot;onmouseover">u</u>')


def made(bridge):
    give_token(bridge)
    result = call(bridge, "create_page", {"html": TRICOUNT, "title": "Tricount"})
    assert result["isError"] is False, result
    return media_of(result)


def test_markup_given_to_bip_set_shows_as_elements_not_raw_tags(bridge, chrome):
    path = made(bridge)
    tab = chrome.tab(Door(bridge.url, AUTH, path))
    tab.open()
    tab.tap("#what")
    tab.type("Taxi")
    tab.tap("#amount")
    tab.type("30")
    tab.tap("#add")
    time.sleep(0.5)
    shown = tab.eval("document.getElementById('solde').innerText")
    assert "<b>" not in shown and "class=" not in shown and "<div" not in shown, shown
    assert "Solde de chacun" in shown and "Fabien" in shown, shown
    got = tab.eval("""(() => { const s = document.getElementById('solde');
      return {rows: s.querySelectorAll('div.row.between').length, bad: s.querySelectorAll('b.bad').length,
              good: s.querySelectorAll('b.good').length, title: s.firstElementChild && s.firstElementChild.tagName}; })()""")
    assert got == {"rows": 3, "bad": 2, "good": 1, "title": "B"}, got
    # a number, and text with « < » but no whole tag: text as before
    assert tab.eval("document.getElementById('plain').textContent") == "42"
    assert tab.eval("document.getElementById('lt').textContent") == "3 < 5 et x<y"


def test_what_one_person_types_never_runs_or_loads_in_another_persons_page(bridge, chrome):
    path = made(bridge)
    alex = chrome.tab(Door(bridge.url, AUTH, path))
    alex.open()
    alex.tap("#what")
    alex.type(PAYLOAD)
    alex.tap("#amount")
    alex.type("12")
    alex.tap("#add")
    time.sleep(1.5)
    lea = chrome.tab(Door(bridge.url, AUTH, path))
    lea.open(wait=2.0)
    for tab in (alex, lea):
        assert not tab.eval("window.__pwned || 0"), "typed text ran as a script"
        last = tab.eval("""(() => { const l = document.getElementById('last');
          return {html: l.innerHTML, bad: l.querySelectorAll('img,a,script,svg,input,iframe,[onclick],[style],[href]').length,
                  text: l.textContent}; })()""")
        assert last["bad"] == 0, last
        assert "Resto" in last["text"] and "lien" in last["text"], last
        # the plain elements stay, with a class only when it is a plain one
        assert '<b class="x">Resto</b>' in last["html"] and "<u>u</u>" in last["html"], last
        assert not tab.eval("document.getElementById('evil')"), "a field typed in became part of the page"
