"""The card typed into real checkout pages (fixtures/checkout) in a real Chromium, through its DevTools protocol, the
way the bridge does in the agent's visible browser: a payment provider's frame on another site (an out-of-process
frame, its fields found by their autocomplete tokens, its formatting running as the card is typed), and a French form
without tokens whose expiry is two selects. Then the bridge clicks the pay button and gives the browser back.

The page is paid as the person approved it (`one-page.html`), the other tabs closed; a payment given up leaves the tab
on an empty page. A card form in a frame of an unknown site ends as a hand-over to the person, nothing typed.

Needs a Chromium on this machine (`BIP_CHROME`, else Chrome, Chromium or Brave where they usually are): skipped
without one. Only Visa's published test number is used."""
import functools
import http.server
import json
import os
import re
import shutil
import subprocess
import tempfile
import threading
import time
import urllib.parse
from pathlib import Path

import httpx
import pytest
from websockets.sync.client import connect

from bbkit.common import AUTH
from bbkit.mcp import not_done
from bbkit.servers import free_port
from bbkit.ws import open_ws
from test_card_payments import (ARGS, CARD, CODE, EXPIRY, EXPIRY_YEAR, NUMBER, control, lifted, pay, pay_bridge,
                                tool, turn_on, with_desktop)
from test_desktop_page import recv_until

FIXTURES = Path(__file__).parent / "fixtures" / "checkout"
CANDIDATES = [os.environ.get("BIP_CHROME", ""),
              "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
              "/Applications/Chromium.app/Contents/MacOS/Chromium",
              "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
              shutil.which("chromium") or "", shutil.which("google-chrome") or ""]
CHROME = next((c for c in CANDIDATES if c and os.path.exists(c)), None)
pytestmark = pytest.mark.skipif(CHROME is None, reason="no Chromium on this machine")


LOOKALIKE = "chrome-untrusted://foo.top-chrome/"   # no page of Chrome behind it: an error page, in a real tab


def tab(target):
    """A tab of the browser: a page target but Chrome's own UI (since Chrome 157 its address bar's suggestion popup,
    chrome://omnibox-popup.top-chrome/, is a page with no window; the bridge leaves those alone)."""
    parts = urllib.parse.urlsplit(target["url"])
    return target["type"] == "page" and not (parts.scheme in ("chrome", "chrome-untrusted")
                                             and (parts.hostname or "").endswith(".top-chrome"))



def site():
    """The fixtures served on a port of their own."""
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(FIXTURES))
    handler.log_message = lambda *a: None
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class Browser:
    def __init__(self, url, wait=1.5):
        self.port = free_port()
        self.profile = tempfile.mkdtemp(prefix="bip-chrome-")
        self.proc = subprocess.Popen(
            [CHROME, "--headless=new", f"--remote-debugging-port={self.port}", f"--user-data-dir={self.profile}",
             "--no-first-run", "--no-default-browser-check", "--site-per-process", "--disable-gpu", url],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.time() + 20
        while time.time() < deadline:
            try:
                devtools = f"http://127.0.0.1:{self.port}/json"
                self.ws_url = httpx.get(f"{devtools}/version").json()["webSocketDebuggerUrl"]
                # its page too, not the blank one before it (public CI, 31/12: « Your browser can't be reached »)
                if any(t["type"] == "page" and t["url"].startswith(url[:4]) for t in httpx.get(devtools).json()):
                    break
            except (httpx.HTTPError, ValueError, KeyError):
                pass
            time.sleep(0.2)
        time.sleep(wait)   # the page and its frames loaded

    def values(self):
        """Each input's value, by target (page, iframe), read through DevTools."""
        out = {}
        with connect(self.ws_url, max_size=None) as ws:
            n = 0

            def call(method, params=None, session=None):
                nonlocal n
                n += 1
                ws.send(json.dumps({"id": n, "method": method, "params": params or {},
                                    **({"sessionId": session} if session else {})}))
                while True:
                    answer = json.loads(ws.recv(timeout=10))   # a DevTools that never answers fails, never hangs
                    if answer.get("id") == n:
                        return answer.get("result", {})

            for target in call("Target.getTargets")["targetInfos"]:
                if not (tab(target) or target["type"] == "iframe"):
                    continue
                session = call("Target.attachToTarget", {"targetId": target["targetId"], "flatten": True})["sessionId"]
                got = call("Runtime.evaluate", {"returnByValue": True, "expression":
                           "Object.fromEntries([...document.querySelectorAll('input,select')].map(e => [e.id, e.value]))"},
                           session)
                out[target["url"].split("?")[0].split("/")[-1]] = got["result"]["value"]
        return out

    def call(self, method, params=None, url=None):
        """One DevTools command, in the page whose address holds `url` when given (the browser's otherwise)."""
        with connect(self.ws_url, max_size=None) as ws:
            n = 0

            def send(method, params=None, session=None):
                nonlocal n
                n += 1
                ws.send(json.dumps({"id": n, "method": method, "params": params or {},
                                    **({"sessionId": session} if session else {})}))
                while True:
                    answer = json.loads(ws.recv(timeout=20))
                    if answer.get("id") == n:
                        assert "error" not in answer, answer
                        return answer.get("result", {})

            session = None
            if url is not None:
                pages = [t for t in send("Target.getTargets")["targetInfos"] if t["type"] == "page" and url in t["url"]]
                session = send("Target.attachToTarget", {"targetId": pages[0]["targetId"], "flatten": True})["sessionId"]
            return send(method, params, session)

    def run(self, expression, url):
        """`expression`'s value in the page's main world, as the agent's execute_script runs it."""
        got = self.call("Runtime.evaluate", {"expression": expression, "returnByValue": True, "awaitPromise": True}, url)
        return got["result"].get("value")

    def pages(self):
        return [t["url"] for t in self.call("Target.getTargets")["targetInfos"] if tab(t)]

    def open(self, url, wait=1.5):
        """The agent's tab (the only one, or the one given) sent to `url`."""
        self.call("Page.navigate", {"url": url}, url=self.pages()[0])
        time.sleep(wait)

    def stop(self):
        self.proc.terminate()
        self.proc.wait(10)
        shutil.rmtree(self.profile, ignore_errors=True)


def test_providers(*hosts):
    """The bridge's settings with fake payment providers (`[vault] test_payment_providers`: loopback names only)."""
    def change(config):
        config.setdefault("vault", {})["test_payment_providers"] = list(hosts)
    return change


def test_a_providers_frame_on_another_site(bridges, fakes):
    shop, provider = site(), site()
    url = (f"http://127.0.0.1:{shop.server_port}/elements.html"
           f"?psp=http://localhost:{provider.server_port}/provider.html")
    browser = Browser(url)
    try:
        # The provider's frame is on another site: a known payment provider's (a test one here, on `localhost`).
        bridge = pay_bridge(bridges, fakes, browser, change=test_providers("localhost"))
        turn_on(bridge)
        sites = ["127.0.0.1"]
        assert bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": sites}).status_code == 201
        # The agent opened another tab of the same site.
        browser.call("Target.createTarget", {"url": f"http://127.0.0.1:{shop.server_port}/done.html?other",
                                             "background": True})
        # and one on an address like Chrome's own UI (review of 13/11): an error page in a real tab, closed all the same
        browser.call("Target.createTarget", {"url": LOOKALIKE, "background": True})
        time.sleep(1)
        targets = browser.call("Target.getTargets")["targetInfos"]
        agents_tab = next(t["targetId"] for t in targets if t["type"] == "page" and "elements.html" in t["url"])
        browser.call("Target.activateTarget", {"targetId": agents_tab})   # the agent's tab is the one shown
        assert len(browser.pages()) == 2
        result, asked = pay(bridge, ARGS)
        assert result["isError"] is False, result
        assert " on 127.0.0.1 with card " in asked
        assert [u.split("?")[0].split("/")[-1] for u in browser.pages()] == ["elements.html"]   # the other tab closed
        assert LOOKALIKE not in [t["url"] for t in browser.call("Target.getTargets")["targetInfos"]]
        values = browser.values()
        assert values["elements.html"] == {"holder": "Alex Martin", "ship": ""}    # the shipping postcode left alone
        assert values["provider.html"].pop("") == ""   # the trap for robots, before the real field
        assert values["provider.html"] == {"number": "4242 4242 4242 4242", "exp": EXPIRY.replace("/", " / "), "cvc": CODE,
                                           "zip": "75011"}
        confirmed = tool(bridge, "confirm_payment", {"button": "Payer 12,50 €"})
        assert "moved on" in confirmed["content"][0]["text"], confirmed
        assert list(browser.values()) == ["done.html"]
        assert NUMBER[-4:] not in json.dumps(browser.values()) and CODE not in json.dumps(browser.values())
        # « Back » never brings the page the card was typed into again (fix review 11/11, B2).
        assert back_finds_nothing(browser, "done.html")
    finally:
        browser.stop()
        shop.shutdown()
        provider.shutdown()


def test_a_french_form_with_selects(bridges, fakes):
    shop = site()
    browser = Browser(f"http://127.0.0.1:{shop.server_port}/selects.html")
    try:
        bridge = pay_bridge(bridges, fakes, browser)
        turn_on(bridge)
        bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]})
        result, _ = pay(bridge, ARGS)
        assert result["isError"] is False, result
        assert browser.values()["selects.html"] == {"numero": NUMBER, "mois": "12", "annee": str(EXPIRY_YEAR), "crypto": CODE,
                                                    "titulaire": "Alex Martin", "nom": ""}
        # Given up: the card erased, the tab left on an empty page, the browser given back.
        assert tool(bridge, "cancel_payment")["content"][0]["text"].startswith("The payment is given up")
        assert browser.pages() == ["about:blank"]
        assert back_finds_nothing(browser, "about:blank")
        # The agent goes back to the page: nothing of the card.
        browser.open(f"http://127.0.0.1:{shop.server_port}/selects.html")
        values = browser.values()["selects.html"]
        assert values["numero"] == "" and values["crypto"] == "" and values["titulaire"] == ""
    finally:
        browser.stop()
        shop.shutdown()


@pytest.mark.parametrize("where", ["page", "frame"])
def test_the_card_never_goes_into_a_gift_or_loyalty_card_s_field(bridges, fakes, where):
    # Hermes comparison, 30/12: « Numéro de carte cadeau » read as a card number, and the first field found won: the
    # shop got the number, and the provider's frame stayed empty.
    shop, provider = site(), site()
    psp = f"?psp=http://localhost:{provider.server_port}/provider.html" if where == "frame" else ""
    browser = Browser(f"http://127.0.0.1:{shop.server_port}/gift.html{psp}")
    try:
        bridge = pay_bridge(bridges, fakes, browser, change=test_providers("localhost"))
        turn_on(bridge)
        bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]})
        result, _ = pay(bridge, ARGS)
        values = browser.values()
        page = values["gift.html"]
        others = {k: page[k] for k in ("gift", "giftcode", "loyal", "plain", "token", "bon", "promo")}
        assert set(others.values()) == {""}, others
        assert result["isError"] is False, result
        if where == "page":
            assert (page["numero"], page["date"], page["crypto"]) == (NUMBER, EXPIRY, CODE)
        else:
            assert values["provider.html"]["number"] == "4242 4242 4242 4242" and values["provider.html"]["cvc"] == CODE
        assert "moved on" in tool(bridge, "confirm_payment", {"button": "Payer 12,50 €"})["content"][0]["text"]
    finally:
        browser.stop()
        shop.shutdown()
        provider.shutdown()


@pytest.mark.parametrize("label", ["", "Numéro de carte bancaire pour payer votre carte cadeau", "Credit card number (gift card order)"])
def test_a_shop_that_sells_gift_cards_is_paid_as_any_other(bridges, fakes, label):
    shop = site()
    browser = Browser(f"http://127.0.0.1:{shop.server_port}/gift-shop.html?" + urllib.parse.urlencode({"label": label}))
    try:
        bridge = pay_bridge(bridges, fakes, browser)
        turn_on(bridge)
        bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]})
        result, _ = pay(bridge, ARGS)
        assert result["isError"] is False, result
        assert browser.values()["gift-shop.html"] == {"pour": "", "numero": NUMBER, "date": EXPIRY, "crypto": CODE,
                                                      "titulaire": "Alex Martin"}
    finally:
        browser.stop()
        shop.shutdown()


LONG = f"12/{EXPIRY_YEAR}"


@pytest.mark.parametrize("dates, typed", [
    ([["exp", "Date", "MM/AA"]], [EXPIRY]),
    ([["exp", "", "MM/YY"]], [EXPIRY]),
    ([["exp", "Date", "MM / YYYY"]], [LONG]),
    ([["exp", "Date d'expiration (mois/année)", ""]], [EXPIRY]),
    ([["card-exp", "Expiry (month / year)", "MM / YY"]], [EXPIRY]),
    ([["exp_mm", "Mois", "MM"], ["exp_yy", "Année", "AA"]], ["12", EXPIRY[-2:]]),
    ([["exp_mm", "Expiration (MM/AA)", ""], ["exp_yy", "Expiration (MM/AA)", ""]], ["12", EXPIRY[-2:]]),
    ([["exp-month", "Expiration : mois / année", ""], ["exp-year", "Expiration : mois / année", "AAAA"]], ["12", str(EXPIRY_YEAR)]),
])
def test_the_expiry_goes_whole_into_one_field_or_in_two(bridges, fakes, dates, typed):
    # 30/12: a field named « exp » with « MM/AA » got the month alone, and the shop refused the card.
    shop = site()
    browser = Browser(f"http://127.0.0.1:{shop.server_port}/expiry.html?" + urllib.parse.urlencode({"dates": json.dumps(dates)}))
    try:
        bridge = pay_bridge(bridges, fakes, browser)
        turn_on(bridge)
        bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]})
        result, _ = pay(bridge, ARGS)
        assert result["isError"] is False, result
        values = browser.values()["expiry.html"]
        assert [values[id] for id, _, _ in dates] == typed and (values["numero"], values["crypto"]) == (NUMBER, CODE), values
    finally:
        browser.stop()
        shop.shutdown()


def back_finds_nothing(browser, shown):
    """The tab on `shown` has no history before it: « back » (the agent's go_back) stays there, and no document the
    browser shows holds the card."""
    if len(browser.call("Page.getNavigationHistory", {}, url=shown)["entries"]) != 1:
        return False
    browser.run("history.back()", shown)
    time.sleep(1.5)
    values = json.dumps(browser.values())
    return (len(browser.pages()) == 1 and shown in browser.pages()[0]
            and NUMBER[-4:] not in values and "4242 4242" not in values and CODE not in values)


def test_the_person_takes_over_during_a_payment_and_the_card_goes_only_with_the_payment(bridges, fakes):
    # Security check 11/11, N1: the person opens the live view during the payment (a bank's code to type): they see
    # and reach the page as it is (not rendered as a phone, which reloads it), the payment's hold is not lifted by
    # their take-over nor their hand-back, and the card leaves the tab with the payment's release only.
    shop = site()
    browser = Browser(f"http://127.0.0.1:{shop.server_port}/selects.html")
    try:
        bridge = pay_bridge(bridges, fakes, browser, change=with_desktop)
        turn_on(bridge)
        bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]})
        result, _ = pay(bridge, ARGS)
        assert result["isError"] is False, result
        data = bridge.post("/v1/agents/vie/desktop", headers=AUTH).json()
        with open_ws(bridge.ws_url("/" + data["page_path"] + "ws?mobile=1&w=390&h=700&dpr=2")) as ws:
            recv_until(ws, lambda m: isinstance(m, bytes))
            assert control(bridge, True).json()["you_hold"] is True
            seen = recv_until(ws, lambda m: isinstance(m, dict) and m.get("holding") is True and m.get("state") == "live")
            assert seen[-1]["mobile"] is False
            recv_until(ws, lambda m: isinstance(m, bytes))   # the page reaches the person's phone
            assert browser.values()["selects.html"]["numero"] == NUMBER   # the page as it was: not reloaded
            assert control(bridge, False).json()["you_hold"] is False
        assert browser.values()["selects.html"]["numero"] == NUMBER     # still the payment's, still held
        assert not any(lifted(c[-1]) for c in bridge.commands.of("podman"))
        assert tool(bridge, "cancel_payment")["content"][0]["text"].startswith("The payment is given up")
        assert browser.pages() == ["about:blank"]
        assert back_finds_nothing(browser, "about:blank")
    finally:
        browser.stop()
        shop.shutdown()


def test_confirm_presses_the_card_form_s_button_never_a_link_and_back_brings_nothing(bridges, fakes):
    # Fix review 11/11, B2: confirm_payment(button="Aide") used to click the page's « Aide » link: the tab went to a
    # new document, kept as the shop's answer (not blanked), and the agent's go_back brought the filled form again.
    shop = site()
    browser = Browser(f"http://127.0.0.1:{shop.server_port}/selects.html")
    try:
        bridge = pay_bridge(bridges, fakes, browser)
        turn_on(bridge)
        bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]})
        result, _ = pay(bridge, ARGS)
        assert result["isError"] is False, result
        assert browser.values()["selects.html"]["numero"] == NUMBER
        confirmed = tool(bridge, "confirm_payment", {"button": "Aide"})["content"][0]["text"]
        # Not the link: the form's own submit button (the only button of the card's form).
        assert "« valider le paiement »" in confirmed and "moved on" in confirmed, confirmed
        assert [u.split("/")[-1] for u in browser.pages()] == ["done.html"]
        assert back_finds_nothing(browser, "done.html")
    finally:
        browser.stop()
        shop.shutdown()


FILL = ("document.getElementById('options').click(); nom.value = 'Marie Test'; mail.value = 'marie@example.org'; compte.click();"
        " [nom.value, compte.checked].join()")


@pytest.mark.parametrize("trap", [False, True])
def test_a_yes_is_never_for_nothing_on_a_checkout_of_one_page(bridges, fakes, trap):
    """Logis (Alex, 26/12): approved, then the page loaded again came back empty, its box open, and the card could not be
    typed. Now it stays as approved; where the card can't be typed all the same, it stays filled for « Prendre la main »."""
    shop = site()
    browser = Browser(f"http://127.0.0.1:{shop.server_port}/one-page.html{'?trap' if trap else ''}")
    try:
        bridge = pay_bridge(bridges, fakes, browser)
        turn_on(bridge)
        bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]})
        assert browser.run(FILL, "one-page.html") == "Marie Test,false"
        result, asked = pay(bridge, ARGS)
        assert "12.50 EUR on 127.0.0.1" in asked, asked
        values = browser.values()["one-page.html"]
        assert (values["nom"], values["mail"]) == ("Marie Test", "marie@example.org")
        assert browser.run("compte.checked", "one-page.html") is False
        if not trap:
            assert result["isError"] is False and values["numero"] == NUMBER and values["cvv"] == CODE, result
            assert "moved on" in tool(bridge, "confirm_payment", {"button": "Confirmer ma réservation"})["content"][0]["text"]
            return
        said = result["content"][0]["text"]
        assert not_done(result) and "would not take the keyboard" in said and re.search("« (Panier prêt|Cart ready) » card now waits", said), said
        assert re.search("La page n’a pas laissé entrer la carte|The page wouldn’t take the card", said), said
        assert values["numero"] == values["cvv"] == ""
        assert bridge.commands.of("podman")[-1][-1].endswith("rm -f /tmp/bipagents-hold; exit 0")
    finally:
        browser.stop()
        shop.shutdown()


def test_a_card_form_in_a_frame_of_an_unknown_site_is_never_typed_into(bridges, fakes):
    shop, provider = site(), site()
    url = (f"http://127.0.0.1:{shop.server_port}/elements.html"
           f"?psp=http://localhost:{provider.server_port}/provider.html")
    browser = Browser(url)
    try:
        bridge = pay_bridge(bridges, fakes, browser)
        turn_on(bridge)
        # Not a known provider's frame, even when it is one of the card's sites (strict: card-guards, 14/11).
        bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1", "localhost"]})
        result, asked = pay(bridge, ARGS)
        assert asked is None and not_done(result), result
        said = result["content"][0]["text"]
        assert "hand_over_payment" in said and "« Cart ready »" in said and "never type" in said, said
        values = browser.values()
        assert values["provider.html"] == {"": "", "number": "", "exp": "", "cvc": "", "zip": ""}
        assert values["elements.html"] == {"holder": "", "ship": ""}
    finally:
        browser.stop()
        shop.shutdown()
        provider.shutdown()


def test_a_providers_frame_inside_another_sites_frame_is_never_typed_into(bridges, fakes):
    # card-guards, 14/11: a known provider's frame counts only embedded in the shop's own page, not inside another
    # site's frame (an ad, a widget) that chose where the card goes
    shop, ad, provider = site(), site(), site()
    url = (f"http://127.0.0.1:{shop.server_port}/nested.html?ad=http://localhost:{ad.server_port}/ad.html"
           f"&psp=http://psp.localhost:{provider.server_port}/provider.html")
    browser = Browser(url, wait=3)
    try:
        bridge = pay_bridge(bridges, fakes, browser, change=test_providers("psp.localhost"))
        turn_on(bridge)
        bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]})
        result, asked = pay(bridge, ARGS)
        assert asked is None and not_done(result), result
        assert "hand_over_payment" in result["content"][0]["text"], result
        assert "4242" not in json.dumps(browser.values())
    finally:
        browser.stop()
        shop.shutdown()
        ad.shutdown()
        provider.shutdown()


def to_hosted_page(browser, how):
    """The agent clicks the shop's « Payer par carte » (a form sent to the provider's page) or « Payer (redirection) »
    (the page sends the tab there): the tab is then on the provider's own payment page."""
    browser.run("document.querySelector('#go button').click()" if how == "form" else
                "document.getElementById('assign').click()", "cart.html")
    deadline = time.time() + 10
    while time.time() < deadline and not any("hosted.html" in u for u in browser.pages()):
        time.sleep(0.2)
    time.sleep(1)


@pytest.mark.parametrize("how", ["form", "assign"])
def test_a_providers_payment_page_the_shop_sent_the_tab_to(bridges, fakes, how):
    # card-guards, 14/11: pharmaciedesdrakkars.com's « Carte bancaire » goes to CAWL's own payment page (Crédit
    # Agricole × Worldline), reached from the shop in the same tab: the card goes there, the person sees the shop.
    shop, provider = site(), site()
    hosted = f"http://psp.localhost:{provider.server_port}/hosted.html"
    browser = Browser(f"http://127.0.0.1:{shop.server_port}/cart.html?psp={hosted}")
    try:
        bridge = pay_bridge(bridges, fakes, browser, change=test_providers("psp.localhost"))
        turn_on(bridge)
        assert bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]}).status_code == 201
        to_hosted_page(browser, how)
        result, asked = pay(bridge, ARGS)
        assert result["isError"] is False, (how, result)
        assert " on 127.0.0.1 with card " in asked and "Payment page of test (psp.localhost)." in asked, asked
        assert browser.values()["hosted.html"] == {"number": NUMBER, "exp": EXPIRY, "cvc": CODE,
                                                   "holder": "Alex Martin"}, how
        confirmed = tool(bridge, "confirm_payment", {"button": "Payer 12,50 €"})
        assert "moved on" in confirmed["content"][0]["text"], confirmed
        assert [u.split("/")[-1] for u in browser.pages()] == ["hosted-done.html"]
        journal = bridge.get("/v1/vault/payments", headers=AUTH).json()
        assert "psp.localhost" in json.dumps(journal) and NUMBER not in json.dumps(journal)
    finally:
        browser.stop()
        shop.shutdown()
        provider.shutdown()


def test_a_providers_payment_page_not_reached_from_the_cards_site_is_never_typed_into(bridges, fakes):
    # the agent sent straight to a provider's page (another merchant's, a page or a message told it to): nothing asked
    shop, provider = site(), site()
    hosted = f"http://psp.localhost:{provider.server_port}/hosted.html"
    browser = Browser(hosted)
    try:
        bridge = pay_bridge(bridges, fakes, browser, change=test_providers("psp.localhost"))
        turn_on(bridge)
        bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]})
        result, asked = pay(bridge, ARGS)
        assert asked is None and not_done(result), result
        said = result["content"][0]["text"]
        assert "did not come to it from 127.0.0.1" in said and "hand_over_payment" in said, said
        # another shop sent the tab there: not this card's site
        browser.open(f"http://127.0.0.1:{shop.server_port}/cart.html?psp={hosted}")
        to_hosted_page(browser, "form")
        bridge.post("/v1/vault", headers=AUTH, json={**CARD, "label": "Autre", "sites": ["shop.example"]})
        result, asked = pay(bridge, {**ARGS, "card": "autre"})
        assert asked is None and not_done(result), result
        assert "did not come to it from shop.example" in result["content"][0]["text"], result
        assert browser.values()["hosted.html"] == {"number": "", "exp": "", "cvc": "", "holder": ""}
    finally:
        browser.stop()
        shop.shutdown()
        provider.shutdown()
