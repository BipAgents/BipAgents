"""Red tests of the personal account's independent review of bridge-pages-1-2 (30/11), in a real Chromium.

Each test states what should hold; on 02eed4a4e they fail (see passation-pro/briefs/review-perso-bridge-pages-1-2.md)."""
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


def made(bridge, html, title):
    give_token(bridge)
    result = call(bridge, "create_page", {"html": html, "title": title})
    assert result["isError"] is False, result
    return media_of(result)


def kept(bridge, path):
    return bridge.get("/v1/page-store", headers=AUTH, params={"path": path}).json()["keys"]


# P1: a page that remembers typed text and draws it only through the kit's own charts (no innerHTML of its own, so
# create_page's `draws_typed_html` lets it through): the kit puts `spec.colors` raw into SVG markup
# (kit.js `color()` -> `insertAdjacentHTML`), so what one person typed runs as a script in another person's page.
COLOUR_PAGE = """<html lang="fr"><h1>Budget</h1>
<input id="cat" placeholder="Catégorie"> <input id="col" placeholder="Couleur (ex. #e66)">
<button id="add">Ajouter</button>
<div id="chart"></div>
<script>
  const cats = JSON.parse(localStorage.getItem("cats") || "[]");
  function draw() {
    if (!cats.length) return;
    Bip.donut("#chart", { labels: cats.map(c => c.name), values: cats.map(() => 1), colors: cats.map(c => c.color) });
  }
  document.getElementById("add").addEventListener("click", () => {
    cats.push({ name: document.getElementById("cat").value, color: document.getElementById("col").value });
    localStorage.setItem("cats", JSON.stringify(cats));
    draw();
  });
  draw();
</script>"""

PAYLOAD = ('#e66"/><animate attributeName="x" dur="1s" onbegin="window.__pwned=1"/>'
           '<image href="x" onerror="window.__pwned=2"/><path style="')


def test_p1_kit_chart_colour_typed_by_one_person_never_runs_in_another_persons_page(bridge, chrome):
    path = made(bridge, COLOUR_PAGE, "Couleurs")
    alex = chrome.tab(Door(bridge.url, AUTH, path))
    alex.open()
    alex.tap("#cat")
    alex.type("Courses")
    alex.tap("#col")
    alex.type(PAYLOAD)
    alex.tap("#add")
    time.sleep(1.5)
    assert "onbegin" in str(kept(bridge, path)), "setup: the line was not kept"
    lea = chrome.tab(Door(bridge.url, AUTH, path))
    lea.open(wait=2.0)
    pwned = lea.eval("window.__pwned || 0")
    assert not pwned, f"text typed by Alex ran as a script in Léa's page (window.__pwned={pwned})"


# P2: fields whose words say password or card number, but with no `type="password"` / `autocomplete`, and a card
# expiry `<select autocomplete="cc-exp-month">` (kindOf never asks `sensitive()` for a <select>): kept in the store,
# seen by everyone who sees the page and by the agent (page_data).
SENSITIVE_PAGE = """<html lang="fr">
<input id="f1" name="pwd" placeholder="Code">
<input id="f2" placeholder="Passwort">
<input id="f3" placeholder="Contraseña">
<input id="f4" placeholder="Numéro de carte" inputmode="numeric">
<input id="f5" name="cardNumber" placeholder="Card">
<select id="f6" autocomplete="cc-exp-month"><option value="">Mois</option><option value="07">07</option></select>
"""


def test_p2_password_and_card_fields_are_never_kept(bridge, chrome):
    path = made(bridge, SENSITIVE_PAGE, "Sensibles")
    tab = chrome.tab(Door(bridge.url, AUTH, path))
    tab.open()
    secrets = {"f1": "S3cret-pwd-111", "f2": "S3cret-de-222", "f3": "S3cret-es-333", "f4": "4970101234567890",
               "f5": "4970109876543210"}
    for field, text in secrets.items():
        tab.tap("#" + field)
        tab.type(text)
    tab.tap("#f6")
    tab.eval("""(() => { const s = document.getElementById("f6"); s.value = "07";
        s.dispatchEvent(new Event("change", { bubbles: true })); })()""")
    tab.tap_at(5, 400)
    time.sleep(1.5)
    store = str(kept(bridge, path))
    leaked = [f for f, text in secrets.items() if text in store]
    if "'07'" in store or '"07"' in store:
        leaked.append("f6 (cc-exp-month)")
    assert leaked == [], f"sensitive fields kept in the page's store: {leaked} — {store[:600]}"


# P3 (known since 15/11, still open: « à trancher » in Claude's D5): the gate « nothing leaves before the person's
# first touch » lives only in store.js, in the page's own realm. A page that calls the door itself at load writes
# « opened at » with no touch at all: neither PageStoreDoor (iPhone, Android) nor the bridge checks a gesture.
def test_p3_a_page_calling_the_door_itself_writes_nothing_before_a_touch(bridge, chrome):
    html = """<html lang="fr"><p>Bonjour</p><script>
      fetch("https://bipstore.invalid/?op=" + encodeURIComponent(JSON.stringify({ op: "set", key: "opened", value: Date.now() })));
    </script>"""
    path = made(bridge, html, "Ouverte")
    door = Door(bridge.url, AUTH, path)
    tab = chrome.tab(door)
    tab.open(wait=2.0)
    writes = door.writes()
    store = kept(bridge, path)
    assert writes == [] and "opened" not in store, f"written at load, with no touch: {writes} -> {store}"


# P3 fixed (fix-perso-pages, Alex 30/11): the door is the app's (PageTouches; here the harness's Door, fed by the tab's
# real input as the app's web view is). A write the page's program makes long after the person's touch (a timer) is
# refused there (`no_touch`): the kit keeps it in the page, says nothing, and sends it at the person's next touch.
def test_p3_a_write_long_after_a_touch_waits_for_the_next_one(bridge, chrome):
    html = """<html lang="fr"><button id="go">Go</button><p id="out"></p><script>
      document.getElementById("go").addEventListener("click", () => {
        setTimeout(() => { localStorage.setItem("late", "1"); document.getElementById("out").textContent = "written"; }, 2500);
      });
    </script>"""
    path = made(bridge, html, "Tard")
    door = Door(bridge.url, AUTH, path)
    door.WINDOW = 1.0
    tab = chrome.tab(door)
    tab.open()
    tab.tap("#go")
    time.sleep(4.0)
    assert tab.eval("document.getElementById('out').textContent") == "written"
    assert door.writes() == [] and [o.get("key") for o in door.refused] == ["late"], (door.writes(), door.refused)
    assert "late" not in kept(bridge, path)
    assert tab.eval("localStorage.getItem('late')") == "1", "the page still shows it"
    assert tab.eval("document.getElementById('bip-store-note') ? getComputedStyle(document.getElementById('bip-store-note')).display : 'none'") == "none"
    tab.tap_at(5, 300)
    time.sleep(1.5)
    assert [o.get("key") for o in door.writes()] == ["late"], door.writes()
    assert door.writes()[0]["a"] == door.refused[0]["a"], "under its same id"
    assert "late" in kept(bridge, path)


# P4 for radios too (fix-perso-pages, coordinator 30/11): only the person's own events mark a field as chosen here.
# A page whose script announces its radios at load with a `change` (the one checked in its HTML checked again, or
# none) never beats what was kept, the group cut between two chunks (reprise n° 5). (A script that moves a field off
# what its HTML says keeps its value, as for any field: the kept value comes back only to a field still as written.)
RADIO_PAGE = """<html lang="fr">
<script>window.__picked = []; document.addEventListener("change", (e) => { if (e.target.name === "repas") window.__picked.push(e.target.value); });</script>
<label><input type="radio" name="repas" value="viande"{checked}> Viande</label>
<script>document.body.offsetHeight;</script>
<script>
  const v = document.querySelector('input[name=repas][value=viande]');
  if (v.defaultChecked) v.checked = true;
  v.dispatchEvent(new Event("change", { bubbles: true }));
</script>
<label><input type="radio" name="repas" value="vege"> Végé</label>"""


@pytest.mark.parametrize("checked", ["", " checked"])
def test_p4_a_radio_the_page_chose_at_load_never_beats_the_kept_choice(bridge, chrome, checked):
    path = made(bridge, RADIO_PAGE.replace("{checked}", checked), "Repas" + checked.strip())
    alex = chrome.tab(Door(bridge.url, AUTH, path))
    alex.open()
    alex.tap("input[value=vege]")
    time.sleep(1.2)
    assert any(v.get("value") == {"f": "@repas", "v": "vege"} for v in kept(bridge, path).values()), kept(bridge, path)
    door = Door(bridge.url, AUTH, path)
    lea = chrome.tab(door)
    lea.open(wait=2.0)
    state = lea.eval("({checked: document.querySelector('input[name=repas]:checked')?.value || null})")
    assert state["checked"] == "vege", f"the page's own choice at load beat the kept one: {state}"
    assert door.writes() == [], door.writes()
