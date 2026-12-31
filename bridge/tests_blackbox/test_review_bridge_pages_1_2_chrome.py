"""Permanent real-Chromium regression tests for the independent security review of bridge-pages-1-2."""
import contextlib
import http.server
import threading
import time

import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, media_of, not_done
from bbkit.page_app import CHROME, Chrome, Door, wait_until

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


def test_d5a_execcommand_inserttext_cannot_fake_user_gesture(bridge, chrome):
    html = """<html lang="fr"><textarea id="t"></textarea><script>
      localStorage.setItem("opened", String(Date.now()));
      const t = document.getElementById("t");
      t.focus();
      window.__execOk = document.execCommand("insertText", false, "a");
      window.__ua = navigator.userActivation ? navigator.userActivation.hasBeenActive : null;
    </script>"""
    path = made(bridge, html, "ExecCmd")
    door = Door(bridge.url, AUTH, path)
    tab = chrome.tab(door)
    tab.open(wait=2.5)
    exec_ok = tab.eval("window.__execOk")
    ua = tab.eval("window.__ua")
    val = tab.eval("document.getElementById('t').value")
    writes = door.writes()
    assert writes == [], f"execCommand('insertText') bypassed gesture gate! execOk={exec_ok} ua={ua} val={val!r} writes={writes}"


def test_d5b_user_activation_override_cannot_fake_user_gesture(bridge, chrome):
    html = """<html lang="fr"><p>Test</p><script>
      if (window.UserActivation) {
        Object.defineProperty(UserActivation.prototype, "hasBeenActive", { get: () => true, configurable: true });
      }
      if (navigator.userActivation) {
        Object.defineProperty(navigator.userActivation, "hasBeenActive", { value: true, configurable: true });
      }
      Object.defineProperty(navigator, "userActivation", { value: { hasBeenActive: true, isActive: true }, configurable: true });
      localStorage.setItem("opened", "spoofed");
    </script>"""
    path = made(bridge, html, "SpoofUA")
    door = Door(bridge.url, AUTH, path)
    tab = chrome.tab(door)
    tab.open(wait=2.5)
    writes = door.writes()
    assert writes == [], f"userActivation override bypassed gesture gate! writes={writes}"


# 03/12 (Alex: pages are free): these pages were refused by create_page until then; now they are made, and what one
# person typed, put in with innerHTML in another person's page, runs nothing (the kit's guard.js)
def test_d8_fields_only_page_stored_xss_never_runs(bridge, chrome):
    html = """<html lang="fr"><input id="note" placeholder="Note"><div id="out"></div>
    <script>document.getElementById("out").innerHTML = document.getElementById("note").value;</script>"""
    status, _, keys, xss = _run_d8b2_xss_check(bridge, chrome, html, "FieldsXSS")
    assert status == "accepted" and "onerror" in str(keys) and xss is None, (status, keys, xss)


def test_d6_input_switched_to_password_or_sensitive_is_not_kept(bridge, chrome):
    html = """<html lang="fr">
    <input id="dyn" type="text" placeholder="Champ">
    <input id="pin" type="text" placeholder="PIN">
    <script>document.addEventListener("DOMContentLoaded", () => { document.getElementById("dyn").type = "password"; });</script>"""
    path = made(bridge, html, "DynPass")
    door = Door(bridge.url, AUTH, path)
    tab = chrome.tab(door)
    tab.open()
    tab.tap("#dyn")
    tab.type("987654")
    tab.tap("#pin")
    tab.type("123456")
    time.sleep(1.2)
    keys = kept(bridge, path)
    assert "987654" not in str(keys), f"Dynamic password field was saved to store! keys={keys}"
    assert "123456" not in str(keys), f"Sensitive PIN field was saved to store! keys={keys}"


def test_d12_2_restored_radio_dispatches_change_on_checked_button(bridge, chrome):
    html = """<html lang="fr">
    <label><input type="radio" name="repas" value="viande"> Viande</label>
    <label><input type="radio" name="repas" value="vege"> Végé</label>
    <script>
      window.__picked = [];
      document.addEventListener("change", (e) => { if (e.target && e.target.name === "repas") window.__picked.push(e.target.value); });
    </script>"""
    path = made(bridge, html, "Radios")
    door = Door(bridge.url, AUTH, path)
    tab = chrome.tab(door)
    tab.open()
    tab.tap("input[value=vege]")
    time.sleep(1.2)
    # Reopen via door without seed (triggers remote firstLoad restore -> told(f) after opening)
    # Also simulate a second viewer receiving a live radio update from another person
    tab2 = chrome.tab(Door(bridge.url, AUTH, path))
    tab2.open()
    assert tab2.eval("document.querySelector('input[name=repas]:checked')?.value") == "vege"
    # Live update from tab -> tab2: switch back to viande, then to vege, check e.target.value on tab2
    tab.tap("input[value=viande]")
    time.sleep(1.0)
    tab2.focus() if hasattr(tab2, "focus") else None
    deadline = time.time() + 10
    picked = []
    while time.time() < deadline:
        picked = tab2.eval("window.__picked") or []
        if "viande" in picked:
            break
        time.sleep(0.3)
    tab.tap("input[value=vege]")
    deadline = time.time() + 10
    while time.time() < deadline:
        picked = tab2.eval("window.__picked") or []
        if "vege" in picked:
            break
        time.sleep(0.3)
    assert "vege" in picked, f"told(f) dispatched change on wrong radio button! picked={picked}"


def test_d12_2_chunk_split_seeded_radio_restores_and_respects_user_choice(bridge, chrome):
    # 1. Seeded page where an inline <script> deterministically splits two radios of the same name across
    # parser chunks / MutationObserver microtasks (both with and without defaultChecked on the first radio).
    for label, checked_attr in (("default_checked", " checked"), ("unchecked", "")):
        html_split = f"""<html lang="fr">
        <script>
          window.__picked = [];
          document.addEventListener("change", (e) => {{
            if (e.target && e.target.name === "repas") window.__picked.push(e.target.value);
          }});
        </script>
        <label><input type="radio" name="repas" value="viande"{checked_attr}> Viande</label>
        <script>document.body.offsetHeight;</script>
        <label><input type="radio" name="repas" value="vege"> Végé</label>"""
        path = made(bridge, html_split, f"RadiosChunkSplit_{label}")
        tab1 = chrome.tab(Door(bridge.url, AUTH, path))
        tab1.open()
        tab1.tap("input[value=vege]")
        time.sleep(1.2)
        keys = kept(bridge, path)
        assert any(v.get("value") == {"f": "@repas", "v": "vege"} for v in keys.values()), f"vege not saved ({label}): {keys}"

        door2 = Door(bridge.url, AUTH, path)
        tab2 = chrome.tab(door2)
        tab2.open()
        state = tab2.eval("""({
          checked: document.querySelector('input[name=repas]:checked')?.value || null,
          vege: document.querySelector('input[name=repas][value=vege]').checked,
          viande: document.querySelector('input[name=repas][value=viande]').checked,
          picked: window.__picked,
        })""")
        assert state["vege"] is True and state["viande"] is False and state["checked"] == "vege", (
            f"chunk-split seeded radio failed to restore vege ({label}): {state}"
        )
        assert state["picked"] == ["vege"], f"change did not fire once on restored vege radio ({label}): {state}"
        assert door2.writes() == [], f"restoring chunk-split radio triggered spurious writes ({label}): {door2.writes()}"

    # 2. Reverse case: on a seeded page ("vege"), if the person already chose viande before vege arrives in the next
    # chunk, late-arriving vege must NOT clobber it. The person's choice is a real click (DevTools input, trusted)
    # while the page is cut in two (served in two parts, the second held until after the click): since the personal
    # review's P4 (fix-perso-pages, 30/11) only the person's own events mark a field as chosen here, never the page's.
    for label, checked_attr in (("unchecked", ""), ("default_checked", " checked")):
        html_user = f"""<html lang="fr">
        <script>
          window.__picked = [];
          document.addEventListener("change", (e) => {{
            if (e.target && e.target.name === "repas") window.__picked.push(e.target.value);
          }});
        </script>
        <label><input type="radio" name="repas" value="viande"{checked_attr}> Viande</label>
        <p>{"Choisis ton repas. " * 60}</p>
        <label><input type="radio" name="repas" value="vege"> Végé</label>"""
        path_u = made(bridge, html_user, f"RadiosUserChoice_{label}")
        t1 = chrome.tab(Door(bridge.url, AUTH, path_u))
        t1.open()
        t1.tap("input[value=vege]")
        time.sleep(1.2)
        keys_u = kept(bridge, path_u)
        assert any(v.get("value") == {"f": "@repas", "v": "vege"} for v in keys_u.values()), keys_u

        door_u = Door(bridge.url, AUTH, path_u)
        t2 = chrome.tab(door_u)
        html = door_u.html()
        cut = html.index('<label><input type="radio" name="repas" value="vege"')
        with two_parts(t2, html[:cut], html[cut:]) as rest:
            wait_until(lambda: t2.eval("!!document.querySelector('input[name=repas][value=viande]')"), 10)
            assert t2.eval("!!document.querySelector('input[name=repas][value=vege]')") is False, "the page came whole"
            time.sleep(0.5)
            assert t2.tap("input[name=repas][value=viande]"), "no viande to click"
            time.sleep(0.6)
            rest.set()
            wait_until(lambda: t2.eval("document.readyState === 'complete' && !!document.querySelector('input[value=vege]')"), 10)
        time.sleep(1.0)
        state_u = t2.eval("""({
          checked: document.querySelector('input[name=repas]:checked')?.value || null,
          vege: document.querySelector('input[name=repas][value=vege]').checked,
          viande: document.querySelector('input[name=repas][value=viande]').checked,
          picked: window.__picked,
        })""")
        assert state_u["viande"] is True and state_u["vege"] is False and state_u["checked"] == "viande", (
            f"late-arriving vege clobbered earlier user choice ({label}): {state_u}"
        )
        # a click on the radio already checked fires no change; on the other one, once
        want = [] if checked_attr else ["viande"]
        assert state_u["picked"] == want, f"unexpected change events ({label}): {state_u}"


# A field cut between two chunks (31/12, seen once in the public CI: the parser stopped inside a <select>, « L » came
# back as « S »): what was kept is put back once the field is whole, before the page's next script reads it, as on a page
# that came in one piece; a tap elsewhere never erases it, and what the person chose meanwhile wins.
TOLD = """<script>window.__told = []; document.addEventListener("change", (e) => { window.__told.push(e.target.id); });</script>"""
READ = "[...document.getElementById('taille').options].filter(o => o.selected).map(o => o.value)"


def sizes(default="", many=False, kept_too=""):
    options = "".join(f"<option{' selected' if size == default else ''}>{size}</option>" for size in "SML")
    return f"""<html lang="fr"><h1>Tailles</h1>{TOLD}<p>{"Choisis ta taille. " * 60}</p>
    <label>Taille <select id="taille"{" multiple" if many else ""}>{options}</select></label>{kept_too}
    <script>window.__read = {READ};</script><button id="autre">Autre</button>"""


def opened_cut(chrome, door, before, meanwhile=None):
    """The page opened with a first chunk that stops at `before` (after the fields begin), `meanwhile` then the rest."""
    tab, whole = chrome.tab(door), door.html()
    cut = whole.index(before, whole.index('<label>Taille <select id="taille"'))
    with two_parts(tab, whole[:cut], whole[cut:]) as rest:
        assert wait_until(lambda: tab.eval("!!document.getElementById('taille')"), 10), "the first part never came"
        assert not tab.eval("!!document.getElementById('autre')"), "the page came whole"
        time.sleep(0.5)
        if meanwhile:
            meanwhile(tab)
        rest.set()
        assert wait_until(lambda: tab.eval("document.readyState === 'complete' && !!document.getElementById('autre')"), 10)
    time.sleep(0.6)
    return tab


def choose(bridge, chrome, path, script, value):
    """`script` run as the page's own just after a real touch (the app's door takes a write only then), and kept."""
    tab = chrome.tab(Door(bridge.url, AUTH, path))
    tab.open()
    assert tab.tap("#autre")
    tab.eval(script)
    assert wait_until(lambda: any(v.get("value") == value for v in kept(bridge, path).values())), kept(bridge, path)


@pytest.mark.parametrize("cut_at", ["S", "M", "L"])
@pytest.mark.parametrize("want, default", [("L", ""), ("L", "M"), ("S", "M"), (["S", "L"], ""), (["S", "L"], "M"), (["S"], "M")])
def test_a_list_cut_between_two_chunks_gets_its_choice_back(bridge, chrome, want, default, cut_at):
    path = made(bridge, sizes(default, isinstance(want, list)), f"Tailles {''.join(want)} {default or 'rien'} {cut_at}")
    value = {"f": "#taille", "v": want}
    choose(bridge, chrome, path, f"""(() => {{ const s = document.getElementById('taille'); const want = {list(want)};
      [...s.options].forEach(o => {{ o.selected = want.includes(o.value); }});
      s.dispatchEvent(new Event('change', {{bubbles: true}})); }})()""", value)
    door = Door(bridge.url, AUTH, path)
    tab = opened_cut(chrome, door, f"<option{' selected' if cut_at == default else ''}>{cut_at}</option>")
    assert tab.eval(READ) == list(want)
    assert tab.eval("window.__read") == list(want), "the page's next script reads the kept choice"
    assert tab.eval("window.__told") == []
    assert tab.tap("#autre")
    time.sleep(1.0)
    assert tab.eval(READ) == list(want)
    assert door.writes() == [] and any(v.get("value") == value for v in kept(bridge, path).values()), door.writes()


@pytest.mark.parametrize("cut_at", ["Texte d", "par d"])
def test_a_text_emptied_stays_empty_on_a_page_cut_in_the_middle_of_it(bridge, chrome, cut_at):
    path = made(bridge, sizes(kept_too='<textarea id="mot">Texte de base par défaut</textarea>'), f"Mot {len(cut_at)}")
    value = {"f": "#mot", "v": ""}
    choose(bridge, chrome, path, """(() => { const t = document.getElementById('mot'); t.value = '';
      t.dispatchEvent(new Event('input', {bubbles: true})); })()""", value)
    door = Door(bridge.url, AUTH, path)
    tab = opened_cut(chrome, door, cut_at)
    assert tab.eval("document.getElementById('mot').value") == ""
    assert tab.tap("#autre")
    time.sleep(1.0)
    assert tab.eval("document.getElementById('mot').value") == "" and door.writes() == [], door.writes()


def test_the_choice_made_while_the_list_was_still_coming_wins(bridge, chrome):
    path = made(bridge, sizes(), "Tailles pendant")
    choose(bridge, chrome, path, """(() => { const s = document.getElementById('taille'); s.value = 'L';
      s.dispatchEvent(new Event('change', {bubbles: true})); })()""", {"f": "#taille", "v": "L"})

    def down(tab):
        tab.eval("document.getElementById('taille').focus()")
        tab.key("ArrowDown")
        assert wait_until(lambda: tab.eval(READ) == ["M"], 3), tab.eval(READ)

    tab = opened_cut(chrome, Door(bridge.url, AUTH, path), "<option>L</option>", down)
    assert tab.eval(READ) == ["M"]
    assert wait_until(lambda: {"f": "#taille", "v": "M"} in [v.get("value") for v in kept(bridge, path).values()]), kept(bridge, path)


@contextlib.contextmanager
def two_parts(tab, first: str, rest: str):
    """The page opened in `tab` from a local server that sends `first`, then `rest` only once the yielded event is set
    (the browser parses and shows the first part meanwhile: the page cut between two chunks)."""
    go = threading.Event()

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if not self.path.startswith("/page.html"):
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(first.encode())
            self.wfile.flush()
            go.wait(30)
            self.wfile.write(rest.encode())
            self.wfile.flush()

        def log_message(self, *args):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        tab.send("Page.navigate", {"url": f"http://127.0.0.1:{server.server_address[1]}/page.html"})
        yield go
    finally:
        go.set()
        server.shutdown()
        server.server_close()


def test_d8a_whitespace_padded_input_type_stored_xss_never_runs(bridge, chrome):
    html = """<html lang="fr"><input type=" range " id="note"><div id="out"></div>
    <script>document.getElementById("out").innerHTML = document.getElementById("note").value;</script>"""
    status, _, keys, xss = _run_d8b2_xss_check(bridge, chrome, html, "D8A")
    assert status == "accepted" and xss is None, (status, keys, xss)


def test_d8b_html_comment_quoted_attr_cannot_hide_text_input(bridge, chrome):
    html = """<html lang="fr"><!-- <input type="range" a=" --><input id="note"><div id="out"></div><!-- "> -->
    <script>document.getElementById("out").innerHTML = document.getElementById("note").value;</script>"""
    status, _, keys, xss = _run_d8b2_xss_check(bridge, chrome, html, "D8B")
    assert status == "accepted" and xss is None, (status, keys, xss)


def test_d8c_range_switched_to_text_and_document_write_are_blocked(bridge, chrome):
    # 1. document.write on a range-only page (which receives store.js): made since 03/12, the field it writes is the
    # script's (store.js marks it, through the guard), never kept as the page's
    docwrite_html = """<html lang="fr"><input type="range" id="r" min="0" max="10">
    <script>document.write('<in' + 'put id="note">');</script>"""
    wpath = made(bridge, docwrite_html, "D8CWrite")
    wtab = chrome.tab(Door(bridge.url, AUTH, wpath))
    wtab.open()
    wtab.tap("#note")
    wtab.type("ecrit-par-write")
    time.sleep(1.2)
    assert "ecrit-par-write" not in str(kept(bridge, wpath)), kept(bridge, wpath)

    # 2. Range input mutated to text (both id'd and anonymous) must NEVER persist free text,
    # while a genuine range input keeps numeric values and ignores poisoned non-numeric values.
    html = """<html lang="fr">
    <input type="range" id="r1" min="0" max="10" value="3">
    <input type="range" min="0" max="10" value="4" aria-label="Curseur">
    <input type="range" id="good" min="0" max="10" value="3">
    <script>
      document.querySelector('input[aria-label="Curseur"]').type = "text";
      document.addEventListener("DOMContentLoaded", () => {
        document.getElementById("r1").type = "text";
      });
    </script>"""
    path = made(bridge, html, "D8CRange")
    door = Door(bridge.url, AUTH, path)
    tab = chrome.tab(door)
    tab.open()
    tab.tap("#r1")
    tab.type("<img src=x onerror=window.__xss=1>")
    tab.tap('input[aria-label="Curseur"]')
    tab.type("<img src=x onerror=window.__xss=2>")
    tab.eval("""(() => {
      const g = document.getElementById("good");
      g.value = "8";
      g.dispatchEvent(new Event("change", { bubbles: true }));
    })()""")
    time.sleep(1.2)
    keys = kept(bridge, path)
    assert "<img" not in str(keys), f"D8-C mutated range persisted free text! keys={keys}"
    good_entries = [(k, v) for k, v in keys.items() if v.get("value", {}).get("f") == "#good"]
    assert good_entries and good_entries[0][1]["value"]["v"] == "8", f"valid range not kept: {keys}"

    # Inject a poisoned non-numeric string into #good's store key and reload
    good_key = good_entries[0][0]
    r = bridge.post(
        "/v1/page-store",
        headers=AUTH,
        json={"path": path, "op": "set", "key": good_key, "value": {"f": "#good", "v": "<img src=x>"}, "a": "poison-1"},
    )
    assert r.status_code == 200, r.text
    tab2 = chrome.tab(Door(bridge.url, AUTH, path))
    tab2.open()
    assert tab2.eval("document.getElementById('good').value") == "3", "poisoned non-numeric value altered range"


def test_d6_sensitive_accents_and_remote_update_recheck(bridge, chrome):
    # 1. Liban / dépassé must NOT be dropped as false positives; IBAN must still be dropped
    html = """<html lang="fr">
    <input id="trip" type="text" placeholder="Voyage au Liban">
    <input id="over" type="text" placeholder="Budget dépassé">
    <input id="bankIban" type="text" placeholder="IBAN">
    <input id="live" type="text" placeholder="Note">"""
    path = made(bridge, html, "D6Minors")
    tab1 = chrome.tab(Door(bridge.url, AUTH, path))
    tab2 = chrome.tab(Door(bridge.url, AUTH, path))
    tab1.open()
    tab2.open()

    tab1.tap("#trip")
    tab1.type("Beyrouth")
    tab1.tap("#over")
    tab1.type("150 euros")
    tab1.tap("#bankIban")
    tab1.type("FR7630006000011234567890189")
    time.sleep(1.2)
    keys = kept(bridge, path)
    fields = {v["value"]["f"]: v["value"]["v"] for k, v in keys.items() if k.startswith("bip.f.")}
    assert fields.get("#trip") == "Beyrouth", f"D6 false positive dropped 'Voyage au Liban': {fields}"
    assert fields.get("#over") == "150 euros", f"D6 false positive dropped 'Budget dépassé': {fields}"
    assert "#bankIban" not in fields and "FR76" not in str(keys), f"IBAN leaked into store: {keys}"

    # 2. Live remote update (!firstLoad) must NOT overwrite a field switched to password after load
    # Keep value unchanged ("") so canon(read(f)) == canon(f.last) and !firstLoad reaches put(f, v) unless re-checked.
    tab2.eval('document.getElementById("live").type = "password";')
    tab1.tap("#live")
    tab1.type("remote-overwrite")
    time.sleep(1.2)
    tab2.focus() if hasattr(tab2, "focus") else None
    time.sleep(6.0)
    assert tab2.eval("document.getElementById('live').value") == "", (
        "D6 remote live update (!firstLoad) overwrote a field switched to password!"
    )


def _run_d8b2_xss_check(bridge, chrome, html, title):
    give_token(bridge)
    res = call(bridge, "create_page", {"html": html, "title": title})
    text = res["content"][0]["text"]
    if not_done(res) and "No page:" in text and "MEDIA:" not in text:
        return "refused", None, {}, None
    path = media_of(res)
    t1 = chrome.tab(Door(bridge.url, AUTH, path))
    t1.open()
    input_type = t1.eval("document.getElementById('note')?.type")
    t1.tap("#note")
    t1.type('<img src=x onerror="window.__xss=\'pwned\'">')
    time.sleep(1.5)
    keys = kept(bridge, path)
    t2 = chrome.tab(Door(bridge.url, AUTH, path))
    t2.open(wait=1.5)
    xss = t2.eval("window.__xss || null")
    return "accepted", input_type, keys, xss


@pytest.mark.parametrize("label,html", [
    (
        "svg_script",
        '<html lang="fr"><svg><script><div title="</script><!-- "><input id="note"><div id="out"></div>'
        '<script>document.getElementById("out").innerHTML = document.getElementById("note").value;</script>'
        '<div title="-->">',
    ),
    (
        "svg_script_selfclose",
        '<html lang="fr"><svg><script/><div title="</script><!-- "><input id="note"><div id="out"></div>'
        '<script>document.getElementById("out").innerHTML = document.getElementById("note").value;</script>'
        '<div title="-->">',
    ),
    (
        "svg_style",
        '<html lang="fr"><svg><style><div title="</style><!-- "><input id="note"><div id="out"></div>'
        '<script>document.getElementById("out").innerHTML = document.getElementById("note").value;</script>'
        '<div title="-->">',
    ),
    (
        "svg_title",
        '<html lang="fr"><svg><title><div title="</title><!-- "><input id="note"><div id="out"></div>'
        '<script>document.getElementById("out").innerHTML = document.getElementById("note").value;</script>'
        '<div title="-->">',
    ),
    (
        "math_style",
        '<html lang="fr"><math><style><div title="</style><!-- "><input id="note"><div id="out"></div>'
        '<script>document.getElementById("out").innerHTML = document.getElementById("note").value;</script>'
        '<div title="-->">',
    ),
])
def test_d8b2_foreign_content_desync_stored_xss_never_runs(bridge, chrome, label, html):
    status, input_type, keys, xss = _run_d8b2_xss_check(bridge, chrome, html, f"D8B2_{label}")
    assert status == "accepted" and xss is None, (
        f"D8-B2 ({label}): {status} input_type={input_type!r} xss={xss!r} keys={keys}"
    )


@pytest.mark.parametrize("label,mutator", [
    ("removeAttributeNS", 'r.removeAttributeNS(null, "type");'),
    ("toggleAttribute", 'r.toggleAttribute("type", false);'),
    ("removeNamedItem", 'r.attributes.removeNamedItem("type");'),
    ("attrNodeValue", 'r.getAttributeNode("type").value = "text";'),
    ("propType_control", 'r.type = "text";'),
])
def test_d8c2_template_unhooked_type_mutation_stored_xss_is_blocked(bridge, chrome, label, mutator):
    html = f'''<html lang="fr"><template id="t"><input type="range" id="r" value="50"></template><div id="out"></div>
<script>
  const t = document.getElementById("t");
  const r = t.content.querySelector("#r");
  {mutator}
  document.body.appendChild(t.content);
  document.addEventListener("DOMContentLoaded", () => {{
    document.getElementById("out").innerHTML = document.getElementById("r").value;
  }});
</script>'''
    give_token(bridge)
    res = call(bridge, "create_page", {"html": html, "title": f"D8C2_{label}"})
    assert not not_done(res), f"unexpectedly refused: {res}"
    path = media_of(res)
    t1 = chrome.tab(Door(bridge.url, AUTH, path))
    t1.open()
    input_type = t1.eval("document.getElementById('r')?.type")
    t1.tap("#r")
    t1.type('<img src=x onerror="window.__xss=\'pwned\'">')
    time.sleep(1.5)
    keys = kept(bridge, path)
    t2 = chrome.tab(Door(bridge.url, AUTH, path))
    t2.open(wait=1.5)
    xss = t2.eval("window.__xss || null")
    assert xss is None and "<img" not in str(keys), (
        f"D8-C2 ({label} via <template>) persisted free text and executed stored XSS! "
        f"input_type={input_type!r} xss={xss!r} keys={keys}"
    )
