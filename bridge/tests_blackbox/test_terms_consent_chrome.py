"""A site's terms box, ticked by the bridge with no card (owner 09/12: « 1 carte au maximum et seulement au paiement »;
a card Oui / Non from 13/11 to 09/12): the agent's `accept_terms` on the vault's entry, against the sign-up fixture (fixtures/signup,
modelled on a French pharmacy's page: a newsletter box and a terms box in a folded panel) in a real Chromium the
bridge reaches over DevTools, as in the agent's visible browser.

- that one box is ticked by the bridge, nothing else, and a line kept in « Ce que tes agents font tout seuls »;
- another box (the newsletter) or another site: refused;
- never a card.

Needs a Chromium on this machine (`BIP_CHROME`, else Chrome, Chromium or Brave where they usually are)."""
import functools
import http.server
import json
import threading
from pathlib import Path

from bbkit.common import AUTH
from bbkit.mcp import not_done
from test_card_payments import TOKEN, pay_bridge
from test_card_payments_chrome import Browser, pytestmark  # noqa: F401  (skipped without a Chromium)

FIXTURES = Path(__file__).parent / "fixtures" / "signup"
VAULT = "/v1/agent-tools/vault"
TERMS = "J'accepte les conditions générales de vente"


def site():
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(FIXTURES))
    handler.log_message = lambda *a: None
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def accept(bridge, arguments):
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "accept_terms", "arguments": arguments}}
    resp = bridge.post(VAULT, json=body, headers={"Authorization": f"Bearer {TOKEN}"}, timeout=120)
    return resp.json()["result"]


def terms_cards(bridge):
    items = bridge.get("/v1/approvals", headers=AUTH, params={"agent": "vie"}).json()["items"]
    return [i for i in items if i["run_id"].startswith("bip-terms-")]


def boxes(browser):
    return json.loads(browser.run("JSON.stringify([document.getElementById('cgu').checked, "
                                  "document.getElementById('newsletter').checked])", "signup.html"))


TICKED = ("JSON.stringify((() => { const out = []; const walk = (r, at) => { for (const e of r.querySelectorAll('*')) { "
          "if (e.shadowRoot) walk(e.shadowRoot, at + e.tagName.toLowerCase() + '>'); "
          "if (e.matches('input[type=checkbox]') && e.checked) out.push(at + e.id); } }; walk(document, ''); "
          "return out.sort(); })())")


def ticked(browser, page):
    """The boxes ticked on `page` (their ids; a shadow root's as `host>id`), read in the page itself (review 09/12:
    with no card, which box the bridge ticks has to be proven, not only its answer)."""
    return json.loads(browser.run(TICKED, page))


def test_the_terms_box_is_ticked_with_no_card_and_nothing_else(bridges, fakes):
    shop = site()
    base = f"http://127.0.0.1:{shop.server_port}"
    browser = Browser(f"{base}/signup.html")
    try:
        bridge = pay_bridge(bridges, fakes, browser)
        # the newsletter is no terms box: nothing ticked
        other = accept(bridge, {"site": base, "box": "Je souhaite recevoir la newsletter"})
        assert not_done(other) and "not the site's terms" in other["content"][0]["text"], other
        # another site than the page's: nothing ticked
        elsewhere = accept(bridge, {"site": "https://other.example", "box": TERMS})
        assert not_done(elsewhere) and "not https://other.example" in elsewhere["content"][0]["text"]
        assert boxes(browser) == [False, False]
        # that box ticked by the bridge at once, the newsletter left as it was, no card
        result = accept(bridge, {"site": base, "box": TERMS})
        assert result["isError"] is False and result["content"][0]["text"].startswith(f"Ticked « {TERMS} »"), result
        assert boxes(browser) == [True, False]
        assert not terms_cards(bridge)
        # its line in « Ce que tes agents font tout seuls »
        lines = bridge.get("/v1/approvals/auto", headers=AUTH, params={"agent": "vie"}).json()["items"]
        assert [(l["kind"], l["summary"]) for l in lines] == [
            ("terms_consent", f"Vie a accepté les conditions de 127.0.0.1:{shop.server_port} : « {TERMS} »")]
    finally:
        browser.stop()
        shop.shutdown()
