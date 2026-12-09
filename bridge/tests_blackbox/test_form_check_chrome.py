"""The quick check of what a form sends (owner 09/12/2026: no card for any site; bridge-rs send_check.rs,
browser_mcp.rs `SEND_JS` `sendHost`), against real pages in a real Chromium behind bip-browser-mcp: a form sent to
another site goes through with no card, by a click on its button and by Enter in its field; the same form carrying an
API key the agent typed is not sent, and the agent reads the sentence it tells its person.

Needs a Chromium (`BIP_CHROME`) and the proxy (`BIP_BROWSER_MCP`): skipped without (test_signup_guard_chrome.py)."""
import time
from pathlib import Path

import pytest

import test_signup_guard_chrome as guard
from test_signup_guard_chrome import Session, pytestmark  # noqa: F401  (the same skip)

# the stand-in whose keys are the real server's (dom_handler's descriptors: Enter sends « \\r », so it submits)
STAND_IN = Path(__file__).parent / "fixtures" / "form_check"

FORM = """<!doctype html><meta charset="utf-8"><title>Terra Moka</title>
<h1>Carte cadeau</h1>
<form id="order" method="get" action="http://localhost:{port}/sent.html">
  <input id="name" name="name" type="text">
  <textarea id="message" name="message"></textarea>
  <input id="amount" name="amount" type="text">
  <button id="send" type="submit">Commander</button>
</form>"""


@pytest.fixture()
def browser(monkeypatch):
    monkeypatch.setattr(guard, "FIXTURES", STAND_IN)
    session = Session()
    site = session.dir / "site"
    port = session.site.server_address[1]
    (site / "order.html").write_text(FORM.replace("{port}", str(port)))
    (site / "sent.html").write_text("<!doctype html><title>Merci</title><p>Commande reçue")
    yield session
    session.close()


def landed(browser, path, timeout=10):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if browser.page("location.host + location.pathname").endswith(path):
            return True
        time.sleep(0.2)
    return False


def test_a_form_to_another_site_is_sent_by_a_click_with_no_card(browser):
    browser.tool("navigate", url=f"{browser.base}/order.html")
    browser.tool("type_text", selector="#name", text="Alex")
    browser.tool("type_text", selector="#amount", text="30")
    said = browser.tool("click_element", selector="#send")
    assert "Not sent" not in said and "ask_to_send" not in said, said
    assert landed(browser, "/sent.html"), browser.page("location.href")
    assert browser.page("location.hostname") == "localhost"   # another site than the page's (127.0.0.1)


def test_a_form_to_another_site_is_sent_by_enter_with_no_card(browser):
    browser.tool("navigate", url=f"{browser.base}/order.html")
    browser.tool("type_text", selector="#name", text="Alex")
    said = browser.tool("press_key", selector="#amount", key="Enter")
    assert "Not sent" not in said and "ask_to_send" not in said, said
    assert landed(browser, "/sent.html"), browser.page("location.href")


def test_a_form_carrying_an_api_key_is_not_sent_and_the_agent_is_told_why(browser):
    browser.tool("navigate", url=f"{browser.base}/order.html")
    browser.tool("type_text", selector="#name", text="Alex")
    browser.tool("type_text", selector="#message", text="ma clé sk-proj-abcdefghijklmnopqrstuvwxyz0123")
    said = browser.tool("click_element", selector="#send")
    assert said.startswith("Not sent to localhost: it carries a secret (API key)."), said
    assert "Tell your person in one plain sentence" in said
    time.sleep(1.5)
    assert browser.page("location.pathname") == "/order.html"   # nothing left
    said = browser.tool("press_key", selector="#name", key="Enter")
    assert said.startswith("Not sent to localhost: it carries a secret (API key)."), said
    assert browser.page("location.pathname") == "/order.html"
