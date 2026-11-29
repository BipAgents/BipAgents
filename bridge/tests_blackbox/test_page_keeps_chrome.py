"""Pages keep their data by default (1.2, Alex 29/11: « une page devrait être persistante par défaut »): the model writes
its page as it likes — localStorage, fields — and what it keeps is kept by the bridge beside it, there when the page
opens again (its store put in the page before its scripts), seen by everyone who sees it; a write made when the page
opens waits for the person's first touch, and a refusal shows. In a real Chromium, the page opened as the apps open it
(bbkit/page_app.py: its HTML from /v1/media, its door answered as Android's PageStoreDoor answers it), the person's
taps and typing as the browser's own input events.

Needs a Chromium (`BIP_CHROME`, else one where it usually is): skipped without."""
import time

import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, media_of
from bbkit.page_app import CHROME, Chrome, Door, wait_until

pytestmark = pytest.mark.skipif(CHROME is None, reason="no Chromium on this machine")

# A counter as a model writes one, nothing of the kit's: its number read from localStorage when the page opens.
COUNTER = """<html lang="fr"><h1>Verres d'eau</h1><p class="big" id="n"></p><button id="plus">+1</button>
<script>let n = parseInt(localStorage.getItem('verres') || '0');
function draw() { document.getElementById('n').textContent = n; }
document.getElementById('plus').onclick = () => { n++; localStorage.setItem('verres', n); draw(); };
draw();</script>"""

# A shopping list: its lines under one key, drawn with createElement, a « storage » listener for the others' lines.
LIST = """<html lang="fr"><h1>Courses</h1><input id="what" placeholder="Article"><button id="add">Ajouter</button>
<ul id="l"></ul><script>let items = JSON.parse(localStorage.getItem('courses') || '[]');
function draw() { const ul = document.getElementById('l'); ul.innerHTML = '';
  items.forEach(i => { const li = document.createElement('li'); li.textContent = i; ul.appendChild(li); }); }
document.getElementById('add').onclick = () => { const f = document.getElementById('what');
  if (!f.value) return; items.push(f.value); localStorage.setItem('courses', JSON.stringify(items)); f.value = ''; draw(); };
window.addEventListener('storage', () => { items = JSON.parse(localStorage.getItem('courses') || '[]'); draw(); });
draw();</script>"""

# Fields only: no script of the page keeps anything.
FIELDS = """<html lang="fr"><h1>Inscription</h1>
<input id="nom" placeholder="Nom"><textarea name="mot"></textarea>
<select id="taille"><option>S</option><option>M</option><option>L</option></select>
<label><input type="radio" name="repas" value="viande"> Viande</label><label><input type="radio" name="repas" value="vege"> Végé</label>
<ul><li><input type="checkbox"> Lait</li><li><input type="checkbox"> Pain</li></ul>
<input type="password" id="secret" placeholder="Mot de passe"><div id="mine"></div>
<script>const made = document.createElement('input'); made.type = 'checkbox'; made.id = 'made';
document.getElementById('mine').appendChild(made);</script>"""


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


def test_a_counter_written_with_localstorage_keeps_its_count(bridge, chrome):
    path = made(bridge, COUNTER, "Verres")
    door = Door(bridge.url, AUTH, path)
    tab = chrome.tab(door)
    tab.open()
    assert tab.eval("document.getElementById('n').textContent") == "0"
    for _ in range(3):
        assert tab.tap("#plus")
    assert tab.eval("document.getElementById('n').textContent") == "3"
    assert wait_until(lambda: kept(bridge, path).get("verres", {}).get("value") == 3), kept(bridge, path)
    # opened again: the count is there when its script reads it (the store in the page, before any read)
    tab.open(wait=0)
    assert tab.eval("document.getElementById('n').textContent") == "3"
    assert tab.eval("window.localStorage.getItem('verres')") == "3"
    assert tab.errors() == []


def test_nothing_leaves_the_page_before_the_person_touches_it(bridge, chrome):
    page = COUNTER.replace("draw();</script>", "localStorage.setItem('opened', String(Date.now())); draw();</script>")
    path = made(bridge, page, "Ouverte")
    door = Door(bridge.url, AUTH, path)
    tab = chrome.tab(door)
    tab.open(wait=7)   # a read through the door at least (every 5 s)
    assert any(o["op"] == "get" for o in door.ops), door.ops
    assert door.writes() == [] and "opened" not in kept(bridge, path)
    assert tab.eval("localStorage.getItem('opened')"), "kept in the page meanwhile"
    assert tab.note() == ""
    # the first touch: what the page wrote when it opened goes, with what the touch did
    tab.tap("#plus")
    assert wait_until(lambda: {"opened", "verres"} <= set(kept(bridge, path))), kept(bridge, path)


def test_the_fields_of_a_page_are_kept_and_put_back_never_a_password(bridge, chrome):
    path = made(bridge, FIELDS, "Inscription")
    door = Door(bridge.url, AUTH, path)
    tab = chrome.tab(door)
    tab.open()
    tab.tap("#nom")
    tab.type("Léa <img src=x onerror=window.hacked=1>")
    tab.tap("textarea")
    tab.type("Sans gluten")
    tab.eval("(() => { const s = document.getElementById('taille'); s.value = 'L'; s.dispatchEvent(new Event('change', {bubbles: true})); })()")
    tab.tap("input[value=vege]")
    tab.tap("li:nth-child(2) input")
    tab.tap("#secret")
    tab.type("hunter2")
    tab.tap("#made")
    time.sleep(1.5)
    keys = kept(bridge, path)
    fields = {v["value"]["f"]: v["value"]["v"] for k, v in keys.items() if k.startswith("bip.f.")}
    assert fields.get("#nom") == "Léa <img src=x onerror=window.hacked=1>", fields
    assert fields.get("@mot") == "Sans gluten" and fields.get("#taille") == "L" and fields.get("@repas") == "vege", fields
    assert any(f.startswith("%") and v is True for f, v in fields.items()), fields
    assert "hunter2" not in str(keys) and "#secret" not in fields and "#made" not in fields, fields
    # opened again: put back as text, the password empty, the script's own box as the script made it
    tab.open()
    got = tab.eval("""({nom: nom.value, mot: document.querySelector('textarea').value, taille: taille.value,
        repas: (document.querySelector('input[name=repas]:checked') || {}).value,
        boxes: [...document.querySelectorAll('li input')].map(b => b.checked), secret: secret.value,
        made: document.getElementById('made').checked, img: document.querySelectorAll('img').length, hacked: !!window.hacked})""")
    assert got == {"nom": "Léa <img src=x onerror=window.hacked=1>", "mot": "Sans gluten", "taille": "L", "repas": "vege",
                   "boxes": [False, True], "secret": "", "made": False, "img": 0, "hacked": False}, got


def test_two_people_on_a_shared_list_both_lines_stay_and_the_other_s_shows_live(bridge, chrome):
    path = made(bridge, LIST, "Courses")
    alex, lea = chrome.tab(Door(bridge.url, AUTH, path)), chrome.tab(Door(bridge.url, AUTH, path))
    alex.open()
    lea.open()   # both opened on an empty list
    alex.tap("#what")
    alex.type("Lait")
    alex.tap("#add")
    lea.tap("#what")
    lea.type("Pain")
    lea.tap("#add")   # her page had no « Lait » yet when she wrote her list
    assert wait_until(lambda: sorted(kept(bridge, path).get("courses", {}).get("value") or []) == ["Lait", "Pain"], 10), kept(bridge, path)
    # Alex's open page hears her line (the « storage » event), no reload
    assert wait_until(lambda: "Pain" in alex.text(), 12), alex.text()
    for tab in (alex, lea):
        tab.open()
        assert "Lait" in tab.text() and "Pain" in tab.text(), tab.text()


def test_a_refusal_shows_in_the_page(bridge, chrome):
    big = COUNTER.replace("localStorage.setItem('verres', n)", "localStorage.setItem('verres', 'x'.repeat(40000))")
    path = made(bridge, big, "Trop")
    tab = chrome.tab(Door(bridge.url, AUTH, path))
    tab.open()
    tab.tap("#plus")
    assert wait_until(lambda: tab.note().startswith("Pas enregistré"), 5), tab.note()
    assert tab.eval("Bip.store.refusals") == ["too_big"]
    assert tab.eval("document.getElementById('n').textContent") == "1", "the page goes on"
    # a share that can't be written: said, the page goes on in itself, nothing written
    path2 = made(bridge, COUNTER, "Lecture")
    door = Door(bridge.url, AUTH, path2, readonly=True)
    ro = chrome.tab(door)
    ro.open()
    ro.tap("#plus")
    assert wait_until(lambda: ro.note().startswith("Lecture seule"), 5), ro.note()
    assert ro.eval("document.getElementById('n').textContent") == "1"
    assert "verres" not in kept(bridge, path2)
