"""Regression guards from the independent review of fix-13-navigation-vite-neon, checked in a real Chromium."""
import time

import pytest

import test_form_check_chrome as fc
from test_signup_guard_chrome import pytestmark  # noqa: F401  (the same skip)

KEY = "sk-proj-abcdefghijklmnopqrstuvwxyz0123"


@pytest.fixture()
def devtools_browser(monkeypatch):
    yield from fc.made_browser(monkeypatch, fc.DEVTOOLS)


def test_a_click_whose_page_loads_after_300_ms_reads_the_new_page(devtools_browser):
    b = devtools_browser
    (b.dir / "site" / "late.html").write_text(
        '<!doctype html><meta charset="utf-8"><title>Panier</title><h1>Panier</h1>'
        '<button id="next" type="button" onclick="setTimeout(() => location.href = \'sent.html\', 320)">Continuer</button>')
    b.tool("navigate", url=f"{b.base}/late.html")
    said = b.tool("click_element", selector="#next")
    assert "/sent.html" in said, said


def test_the_date_step_never_sends_a_form_the_click_would_refuse(devtools_browser):
    b = devtools_browser
    port = b.site.server_address[1]
    (b.dir / "site" / "wizard.html").write_text(
        f'<!doctype html><meta charset="utf-8"><title>Réservation</title>'
        f'<div role="dialog"><form method="get" action="http://localhost:{port}/sent.html">'
        f'<input id="message" name="message"><input id="when" name="when" type="text">'
        f'<button id="go" type="submit" aria-label="Étape suivante">Suivant</button></form></div>')
    b.tool("navigate", url=f"{b.base}/wizard.html")
    b.page(f"document.getElementById('message').value = '{KEY}'")
    plain = b.tool("click_element", selector="#go")
    assert plain.startswith("Not sent to localhost"), plain
    time.sleep(1.0)
    assert b.page("location.pathname") == "/wizard.html"
    said = b.tool("click_element", actions=[{"action": "date", "selector": "#when", "text": "2026-12-20"}])
    time.sleep(1.5)
    assert b.page("location.pathname") == "/wizard.html", (said, b.page("location.href"))
