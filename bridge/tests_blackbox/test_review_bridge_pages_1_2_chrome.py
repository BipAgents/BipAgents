"""Permanent real-Chromium regression tests for the independent security review of bridge-pages-1-2."""
import time

import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, media_of, not_done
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


def test_d8_fields_only_page_stored_xss_is_refused(bridge, chrome):
    html = """<html lang="fr"><input id="note" placeholder="Note"><div id="out"></div>
    <script>document.getElementById("out").innerHTML = document.getElementById("note").value;</script>"""
    give_token(bridge)
    result = call(bridge, "create_page", {"html": html, "title": "FieldsXSS"})
    text = result["content"][0]["text"]
    assert not_done(result) and "No page:" in text and "MEDIA:" not in text, (
        f"fields-only innerHTML page was accepted by create_page: {result}"
    )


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
