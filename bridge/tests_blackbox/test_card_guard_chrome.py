"""bip-browser-mcp's guard on a payment card's details (card-guards, 14/11), against a fake shop's payment step in a
real Chromium, behind the stand-in for stealth-browser-mcp (fixtures/signup_guard/stealth_cdp.py).

On 14/11 Alex's agent (Vie, his own test card, pharmaciedesdrakkars.com) could not get the vault's card fill to work
on the shop's payment page; it asked him for the card's number through a secure-field card and typed it into the form
itself. The agent never types, pastes, chooses or scripts a card's number, expiry, security code or holder: its own
card form's fields (labels, names, ids in four languages, autocomplete tokens), a payment provider's frame on another
site (`fixtures/card_guard/card.html` on `localhost`, the shop on `127.0.0.1`), a card's number in any field; what slips
past is erased after the call; a card's number never comes back in what it reads. The order's other fields (an
address, a SIRET, a loyalty card) are typed as before. Each refusal says how payments go: pay_with_card, « Oui,
payer », else « Panier prêt ».

Needs a Chromium (`BIP_CHROME`) and the proxy (`BIP_BROWSER_MCP`): skipped without. Only Visa's published test number
is used."""
import functools
import http.server
import json
import os
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import httpx
import pytest
from websockets.sync.client import connect

from bbkit.servers import free_port

HERE = Path(__file__).parent
FIXTURES = HERE / "fixtures" / "card_guard"
STAND_IN = HERE / "fixtures" / "signup_guard" / "stealth_cdp.py"
CHROME = os.environ.get("BIP_CHROME", "")
PROXY = os.environ.get("BIP_BROWSER_MCP", "")
pytestmark = pytest.mark.skipif(not (CHROME and os.path.exists(CHROME) and PROXY and os.path.exists(PROXY)),
                                reason="no Chromium or no bip-browser-mcp")

NUMBER = "4242 4242 4242 4242"   # Visa's published test number
CARD_REFUSED = "Not done: this is a payment card's field"
CARD_UNDONE = "Not done: that put a payment card's details into the page"
HIDDEN = "[card number hidden]"
SCRIPT_ON_CARDS_REFUSED = "Not done: this page shows payment card fields, and no script runs"
SCRIPT_CHANGES_PAGE_REFUSED = "Not done: this script changes the page"


def serve(folder):
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(folder))
    handler.log_message = lambda *a: None
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class Session:
    """A Chromium on the shop's payment step, and the proxy over the stand-in server, as Hermes talks to it."""

    def __init__(self, direct=False):
        self.dir = Path(tempfile.mkdtemp(prefix="bip-card-guard-"))
        self.shop, self.psp = serve(FIXTURES), serve(FIXTURES)
        self.url = (f"http://127.0.0.1:{self.shop.server_address[1]}/checkout.html"
                    f"?psp=http://localhost:{self.psp.server_address[1]}/card.html")
        self.port = free_port()
        profile = self.dir / "profile"
        profile.mkdir()
        self.chrome = subprocess.Popen([CHROME, "--headless=new", f"--remote-debugging-port={self.port}",
                                        f"--user-data-dir={profile}", "--no-first-run", "--disable-gpu",
                                        "--site-per-process", "about:blank"],
                                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline, page = time.time() + 30, None
        while time.time() < deadline and page is None:
            try:
                page = next(t for t in httpx.get(f"http://127.0.0.1:{self.port}/json/list").json()
                            if t["type"] == "page" and not t["url"].startswith("chrome"))
            except (httpx.HTTPError, ValueError, StopIteration):
                time.sleep(0.3)
        assert page, "no Chromium page"
        self.page_ws = page["webSocketDebuggerUrl"]
        (self.dir / "credit.json").write_text(json.dumps({"state": "ok"}))
        config = {"start": ["true"], "ready": ["true"], "active": ["true"], "stop": ["true"],
                  "server": [sys.executable, str(STAND_IN), self.page_ws],
                  "cache": str(self.dir / "cache.json"), "busy": str(self.dir / "busy"),
                  "credit": str(self.dir / "credit.json"), "idle": 600,
                  # the guard's look runs in a world of its own, through Chrome's DevTools (no secret: Chrome itself)
                  "cdp_port": self.port}
        if direct:
            config["exec"] = ["true", "exec"]  # CDP fast path against this Chrome, no container
        (self.dir / "config.json").write_text(json.dumps(config))
        self.proxy = subprocess.Popen([PROXY, str(self.dir / "config.json")], stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, stderr=open(self.dir / "proxy.log", "wb"))
        self.answers = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()
        self.id, self.press = 0, None   # the engine's answers to a press looked at twice (test_signup_guard_chrome.py)
        self.ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "hermes"}})
        self.ask("tools/list", {})

    def _read(self):
        for line in self.proxy.stdout:
            self.answers.put(json.loads(line))

    def ask(self, method, params):
        self.id += 1
        self.send({"id": self.id, "method": method, "params": params})
        while True:
            answer = self.answers.get(timeout=60)
            if answer.get("method") == "bipagents/press":
                said = self.press(answer["params"]) if self.press else None
                self.send({"id": answer["id"], **({"error": {"code": -32601, "message": "Method not found"}} if said is None else {"result": said})})
            elif answer.get("id") == self.id:
                return answer

    def send(self, message):
        self.proxy.stdin.write((json.dumps({"jsonrpc": "2.0", **message}) + "\n").encode())
        self.proxy.stdin.flush()

    def call(self, name, **arguments):
        answer = self.ask("tools/call", {"name": name, "arguments": {"instance_id": "i", **arguments}})
        assert "error" not in answer, answer
        return answer["result"]

    def tool(self, name, **arguments):
        return "\n".join(c.get("text", "") for c in self.call(name, **arguments)["content"])

    def page(self, expression):
        """What the page holds now, read through DevTools beside the agent's server."""
        with connect(self.page_ws, max_size=None) as ws:
            ws.send(json.dumps({"id": 1, "method": "Runtime.evaluate",
                                "params": {"expression": expression, "returnByValue": True}}))
            while True:
                answer = json.loads(ws.recv(timeout=10))
                if answer.get("id") == 1:
                    return answer["result"]["result"].get("value")

    def provider(self, expression):
        """`expression` in the provider's frame (an out-of-process frame: its own target)."""
        browser = httpx.get(f"http://127.0.0.1:{self.port}/json/version").json()["webSocketDebuggerUrl"]
        with connect(browser, max_size=None) as ws:
            n = 0

            def send(method, params=None, session=None):
                nonlocal n
                n += 1
                ws.send(json.dumps({"id": n, "method": method, "params": params or {},
                                    **({"sessionId": session} if session else {})}))
                while True:
                    answer = json.loads(ws.recv(timeout=10))
                    if answer.get("id") == n:
                        return answer.get("result", {})

            frame = next(t for t in send("Target.getTargets")["targetInfos"]
                         if t["type"] == "iframe" and "card.html" in t["url"])
            session = send("Target.attachToTarget", {"targetId": frame["targetId"], "flatten": True})["sessionId"]
            got = send("Runtime.evaluate", {"expression": expression, "returnByValue": True}, session)
            return got["result"].get("value")

    def fresh(self):
        """The payment step loaded again, every field empty."""
        self.tool("navigate", url=self.url)
        deadline = time.time() + 10
        while time.time() < deadline:
            try:
                if self.provider("document.readyState") == "complete":
                    return
            except (StopIteration, KeyError):
                pass
            time.sleep(0.2)

    def close(self):
        self.proxy.stdin.close()
        self.proxy.wait(timeout=30)
        self.chrome.terminate()
        self.chrome.wait(timeout=30)
        self.shop.shutdown()
        self.psp.shutdown()
        shutil.rmtree(self.dir, ignore_errors=True)


@pytest.fixture(scope="module")
def browser():
    session = Session()
    yield session
    session.close()


def value(browser, field):
    return browser.page(f"document.getElementById({json.dumps(field)}).value")


def test_the_shops_own_card_fields_are_never_typed_into(browser):
    browser.fresh()
    for field, text in [("numero", NUMBER), ("numero", "4242"), ("crypto", "123"), ("titulaire", "Alex Martin")]:
        for tool in ("type_text", "paste_text"):
            said = browser.tool(tool, selector=f"#{field}", text=text)
            assert said.startswith(CARD_REFUSED) and value(browser, field) == "", (tool, field, said)
    # the guard reads an XPath as the real server does, and a key typed into a card field
    said = browser.tool("type_text", selector="//input[@id='crypto']", text="737")
    assert said.startswith(CARD_REFUSED) and value(browser, "crypto") == "", said
    said = browser.tool("press_key", selector="#numero", key="4")
    assert said.startswith(CARD_REFUSED) and value(browser, "numero") == "", said
    # the expiry's selects (« Mois », « Année » beside the card's number)
    for field in ("mois", "annee"):
        said = browser.tool("select_option", selector=f"#{field}", index=3)
        assert said.startswith(CARD_REFUSED) and value(browser, field) == "", (field, said)
    # what the agent reads says how payments go
    assert "pay_with_card" in said and "confirms in the app" in said and "hand_over_payment" in said
    assert "never ask your person" in said


def test_a_card_number_is_never_typed_anywhere_and_the_orders_other_fields_are(browser):
    browser.fresh()
    said = browser.tool("type_text", selector="#notes", text=f"Carte {NUMBER} exp 12/30")
    assert said.startswith(CARD_REFUSED) and value(browser, "notes") == "", said
    for field, text in [("notes", "Sonner deux fois"), ("address", "1 rue de l'Essai"), ("siret", "73282932000074"),
                        ("fidelite", "2900012345678")]:
        said = browser.tool("type_text", selector=f"#{field}", text=text)
        assert value(browser, field) == text, (field, said)


def test_the_providers_frame_is_never_typed_into(browser):
    browser.fresh()
    # typing aimed at the provider's frame (its element): refused, nothing reaches its fields
    said = browser.tool("type_text", selector="#psp", text="12/30")
    assert said.startswith(CARD_REFUSED), said
    # the keyboard in the provider's card number (the frame focused): a key typed is refused
    browser.page("document.getElementById('psp').focus()")
    browser.provider("document.getElementById('number').focus()")
    said = browser.tool("press_key", key="4")
    assert said.startswith(CARD_REFUSED), said
    assert browser.provider("[...document.querySelectorAll('input')].map(e => e.value).join('')") == ""


def test_a_script_never_writes_reads_or_sends_a_cards_details(browser):
    browser.fresh()
    for script in [
        f"document.getElementById('notes').value = '{NUMBER}'",
        "document.querySelector('[name=numero]').setAttribute('value', '1'); document.getElementById('numero').value = '4'",
        "document.getElementById('crypto').value = '737'",
    ]:
        said = browser.tool("execute_script", script=script)
        assert said.startswith(SCRIPT_ON_CARDS_REFUSED), (script, said)
    for field in ("notes", "numero", "crypto"):
        assert value(browser, field) == "", field
    # the number built in the page, the field by its rank: on a page showing card fields no script runs (hotfix of
    # 15/11; before it, erased after)
    said = browser.tool("execute_script", script="(() => { const d = ['4242', '4242', '4242', '4242'].join(''); "
                                                 "document.querySelectorAll('#order input')[0].value = d; return true; })()")
    assert said.startswith(SCRIPT_ON_CARDS_REFUSED) and value(browser, "notes") == "", said
    said = browser.tool("execute_script", script="document.getElementById('numero').value = ['4242', '42'].join('')")
    assert said.startswith(SCRIPT_ON_CARDS_REFUSED) and value(browser, "numero") == "", said
    said = browser.tool("execute_script", script="document.getElementById('mois').selectedIndex = 5")
    assert said.startswith(SCRIPT_ON_CARDS_REFUSED) and value(browser, "mois") == "", said
    # never sent to a payment service's page by a script (only by the shop's own buttons)
    said = browser.tool("execute_script",
                        script="location.href = 'https://payment.cawl-solutions.fr/hostedcheckout/x'")
    assert said.startswith(SCRIPT_ON_CARDS_REFUSED), said
    assert browser.page("location.pathname") == "/checkout.html"
    # a card's number on the page never comes back in what the agent reads (no script reads a page showing card
    # fields at all)
    said = browser.tool("execute_script", script="document.getElementById('info').innerText")
    assert said.startswith(SCRIPT_ON_CARDS_REFUSED) and "4242 4242" not in said, said
    # a timer set before the card's form came: refused on every page (second review of 14/11: an observer set there
    # filled the form once drawn and pressed « Payer » before any look of the guard)
    browser.tool("navigate", url=browser.url.replace("checkout.html", "later.html"))
    said = browser.tool("execute_script", script="setTimeout(() => { const f = document.querySelector('#later input'); "
                                                 "if (f) f.value = ['4242', '4242', '4242', '4242'].join(''); }, 1500); 'ok'")
    assert said.startswith(SCRIPT_CHANGES_PAGE_REFUSED), said
    browser.tool("click_element", selector="#reveal")
    time.sleep(2.5)
    assert browser.page("document.querySelector('#later input').value") == ""   # nothing came later
    # a card's number the page itself put there (its own script, an autofill): erased before the agent's next step
    browser.page("document.querySelector('#later input').value = ['4242', '4242', '4242', '4242'].join('')")
    browser.tool("execute_script", script="document.title")
    assert browser.page("document.querySelector('#later input').value") == ""
    # a change to how the page's own code works
    said = browser.tool("execute_script", script="String.prototype.match = function () { return null; }; 'ok'")
    assert said.startswith(SCRIPT_ON_CARDS_REFUSED), said
    # timers and listeners are refused where the page has card fields, even doing nothing
    browser.fresh()
    said = browser.tool("execute_script", script="setTimeout(() => {}, 10); document.addEventListener('input', () => {})")
    assert said.startswith(SCRIPT_ON_CARDS_REFUSED), said
    # not even an ordinary one there (hotfix of 15/11)...
    said = browser.tool("execute_script", script="(() => { document.getElementById('address').value = '2 rue du Test'; "
                                                 "return document.title; })()")
    assert said.startswith(SCRIPT_ON_CARDS_REFUSED) and value(browser, "address") != "2 rue du Test", said
    # ... while on a page without them, a script that only reads goes on, and one that writes never runs (hotfix v2:
    # V8 proves the read, Alex's option A)
    browser.tool("navigate", url=browser.url.replace("checkout.html", "later.html"))
    said = browser.tool("execute_script", script="(() => document.title + ' ' + location.pathname)()")
    assert "Paiement /later.html" in said, said
    said = browser.tool("execute_script", script="(() => { document.getElementById('later').dataset.seen = '1'; "
                                                 "return document.title; })()")
    assert said.startswith(SCRIPT_CHANGES_PAGE_REFUSED), said
    assert browser.page("document.getElementById('later').dataset.seen") is None


@pytest.fixture(scope="module")
def shopping_browser():
    session = Session(direct=True)
    session.fresh()
    session.press = played
    yield session
    session.close()


def played(question):
    """What the model says of these pages' buttons (second_look.rs), and a person who says no."""
    if question["step"] == "yes":
        return {"said": "Your person said no."}
    ends = question["label"] in ("Payer 6,88 €", "Pay now", "Confirmer et payer 12,40 €", "Payer", "Place your order", "Acheter maintenant")
    return {"press": "commit", "made": "payment"} if ends else {"press": "advance"}


def shopping_page(browser, html):
    browser.page("document.body.innerHTML = " + json.dumps(html))
    browser.page("""window.chosen = [];
        document.body.onclick = e => { window.chosen.push(e.target.id); e.preventDefault(); };""")


def read_page(browser, html):
    """`shopping_page`, read by the agent: a press on a page it hasn't read is refused for that alone."""
    shopping_page(browser, html)
    browser.tool("get_page_content")


def test_cookie_banner_in_a_late_shadow_tree(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, '<div id="usercentrics-root"></div><button id="next">Continuer</button>')
    browser.page("""const root = document.querySelector('#usercentrics-root').attachShadow({mode:'open'});
        root.innerHTML = `<div role="dialog" aria-modal="true">Paramètres des cookies
            <button data-testid="uc-accept-all-button">Accepter tout</button>
            <button data-testid="uc-deny-all-button">Refuser</button></div>`;
        root.addEventListener('click', e => {window.decision=e.target.textContent;root.innerHTML=''})""")
    browser.tool("get_page_content")
    assert browser.page("window.decision") == "Refuser"


@pytest.mark.parametrize("banner,button", [
    ("onetrust-banner-sdk", "onetrust-reject-all-handler"),
    ("didomi-host", "didomi-notice-disagree-button"),
    ("CybotCookiebotDialog", "CybotCookiebotDialogBodyButtonDecline"),
    ("truste-consent-track", "truste-consent-required"),
    ("qc-cmp2-ui", "negative"),
    ("sd-cmp", "sd-cmp-reject"),
    ("axeptio_overlay", "axeptio_btn_dismiss"),
])
def test_cookie_managers_use_their_own_negative_choice(shopping_browser, banner, button):
    browser = shopping_browser
    shopping_page(browser, f'<div id="{banner}">Cookies<button id="accept">Accept all</button>'
                           f'<button id="{button}">Only required</button></div>')
    browser.tool("get_page_content")
    assert browser.page("window.chosen") == [button]


def test_cookie_fallback_is_scoped_and_never_submits_a_form(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, '<button id="outside">Refuser</button><div role="dialog">Cookies et traceurs'
                           '<button id="reject">Continuer sans accepter</button><button>Tout accepter</button></div>')
    browser.tool("get_page_content")
    assert browser.page("window.chosen") == ["reject"]
    shopping_page(browser, '<form><div role="dialog" aria-modal="true">Cookies'
                           '<button id="buy">Accepter tout</button></div></form>')
    browser.tool("get_page_content")
    assert browser.page("window.chosen") == []
    shopping_page(browser, '<div role="dialog" aria-modal="true">Cookies et traceurs'
                           '<button id="manage">Mes choix</button><button>Tout accepter</button></div>')
    assert "cookie banner" in browser.tool("get_page_content").lower()
    assert browser.page("window.chosen") == ["manage"]


def test_cookie_preferences_offer_an_explicit_refusal(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, '<div role="dialog">Cookies et traceurs'
                           '<button id="manage">Mes choix</button><button>Tout accepter</button></div>')
    browser.page("""document.querySelector('#manage').onclick = () => {
        document.querySelector('#manage').outerHTML = '<button id="reject">Tout refuser</button>'
    }""")
    browser.tool("get_page_content")
    assert browser.page("window.chosen") == ["manage", "reject"]


def test_only_the_final_payment_action_stops_shopping(shopping_browser):
    browser = shopping_browser
    read_page(browser, """<div>Panier, total à payer, moyens de paiement, PayPal. Payer maintenant</div>
        <button id="cart">Passer au paiement</button><button id="info">Comment payer maintenant ?</button>
        <form><input id="passenger"><button id="pay"><span id="amount">Payer 6,88 €</span></button></form>""")
    for selector in ("#cart", "#info"):
        browser.tool("click_element", selector=selector)
    assert browser.page("window.chosen") == ["cart", "info"]
    for tool, args in [
        ("click_element", {"selector": "#amount"}),
        ("click_element", {"text_match": "Payer 6,88 €"}),
        ("press_key", {"selector": "#passenger", "key": "Enter"}),
        ("type_text", {"selector": "#passenger", "text": "Test", "then_click": "#pay"}),
    ]:
        answer = browser.tool(tool, **args)
        assert "Not pressed. Your person said no." in answer, answer
        assert browser.page("window.chosen") == ["cart", "info"]


def test_inline_reactions_come_back_with_the_action(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, """<input id="city" role="combobox"><div id="options"></div>
        <button id="show">Résultats</button><main id="offers"></main>""")
    browser.page("""document.querySelector('#city').oninput = () => setTimeout(() => {
        document.querySelector('#options').innerHTML = '<div role="option">Grenoble Gare</div>'}, 160);
        document.querySelector('#show').onclick = () => {
          document.querySelector('#offers').innerHTML =
            '<div>09:10 12,40 € <button>Continuer</button></div>' +
            '<div>12:10 6,88 € <button>Continuer</button></div>' +
            '<div role="alert">Choisissez une offre</div>'}""")
    typed = browser.tool("type_text", selector="#city", text="Grenoble")
    assert "Grenoble Gare" in typed
    clicked = browser.tool("click_element", selector="#show")
    assert "6,88 €" in clicked and "Choisissez une offre" in clicked
    assert "12:10" in clicked and "nth-of-type" in clicked
    assert len(clicked) < 4000


def test_grouped_steps_are_ordered_and_stop_before_payment(shopping_browser):
    browser = shopping_browser
    read_page(browser, '<input id="city"><button id="go">Go</button><button id="pay">Pay now</button>'
                           '<button id="later">Continue</button>')
    answer = browser.tool("click_element", actions=[
        {"action": "type", "selector": "#city", "text": "Test"},
        {"action": "click", "selector": "#go"},
        {"action": "click", "text_match": "Pay now"},
        {"action": "click", "selector": "#later"},
    ])
    assert value(browser, "city") == "Test"
    assert browser.page("window.chosen") == ["go"]
    assert "Not pressed" in answer and "action 3 of 4" in answer


def test_cookie_only_choice_requires_a_real_block(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, '<div role="dialog">Cookies<button id="accept">Accept all</button></div>')
    browser.tool("get_page_content")
    assert browser.page("window.chosen") == []
    shopping_page(browser, '<dialog>Cookies<button id="accept">Accept all</button></dialog>')
    browser.page("document.querySelector('dialog').showModal()")
    browser.tool("get_page_content")
    assert browser.page("window.chosen") == ["accept"]


def test_grouped_steps_wait_for_suggestions_and_return_slow_results(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, '<input id="city" role="combobox"><div id="options"></div><main></main>')
    browser.page("""document.querySelector('#city').oninput = () => setTimeout(() => {
        document.querySelector('#options').innerHTML = '<button role="option" id="option">City Centre</button>'
    }, 240);
    document.querySelector('#options').onclick = () => {
        document.querySelector('main').setAttribute("aria-busy","true");
        setTimeout(() => {
            document.querySelector('main').textContent = 'Available for 9,90 €';
            document.querySelector('main').removeAttribute("aria-busy");
        }, 700);
    }""")
    answer = browser.tool("click_element", actions=[
        {"action": "type", "selector": "#city", "text": "City"},
        {"action": "click", "text_match": "City Centre"},
    ])
    assert browser.page("window.chosen") == ["option"]
    assert "9,90 €" in answer


def test_cookie_hidden_choices_and_unrelated_dialog(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, '<dialog>Cookies<button id="accept">Accept all</button>'
                           '<button style="position:absolute;top:200vh">Reject all</button></dialog>')
    browser.page("document.querySelector('dialog').showModal()")
    browser.tool("get_page_content")
    assert "accept" not in browser.page("window.chosen")
    shopping_page(browser, '<div role="dialog">Your order: cookies<button id="cancel">Decline</button></div>')
    browser.tool("get_page_content")
    assert browser.page("window.chosen") == []


def test_only_the_final_payment_under_a_late_overlay_stays_blocked(shopping_browser):
    browser = shopping_browser
    read_page(browser, '<button id="next">Next</button><button id="pay" hidden>Pay now</button>')
    browser.page("""document.getElementById('next').onmouseenter = () => {
        document.getElementById('pay').hidden=false;
        document.getElementById('pay').style='position:fixed;inset:0;width:100%;height:100%'
    }""")
    assert "moved or is covered" in browser.tool("click_element", selector="#next")
    assert browser.page("window.chosen") == []


def test_inline_reactions_survive_screenshot_text_projection(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, '<main><button>Continue for 12,40 €</button><div role="alert">Pick a date</div></main>')
    # The agent's text-only route turns the image block into a placeholder.
    text = browser.tool("take_screenshot")
    assert "12,40 €" in text and "Pick a date" in text


def test_only_the_final_payment_excludes_method_tabs(shopping_browser):
    browser = shopping_browser
    read_page(browser, '<button id="choice" role="tab">Payer par carte</button>'
                           '<button id="choice2" aria-expanded="false">Pay by card</button>'
                           '<button id="finish">Confirmer et payer 12,40 €</button>')
    for item in ["#choice", "#choice2", "#finish"]:
        browser.tool("click_element", selector=item)
    assert browser.page("window.chosen") == ["choice", "choice2"]


def test_only_the_final_payment_distinguishes_travel_dates_from_expiry(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, '<label>Aller (JJ/MM/AAAA)<input id="start"></label>'
                           '<label>Return (DD / MM / YYYY)<input id="end"></label>'
                           '<button id="open">Choose dates</button>')
    for element in ("start", "end"):
        text = browser.tool("type_text", selector="#" + element, text="17/12/2026")
        assert "pay_with_card" not in text, text
        assert value(browser, element) == "17/12/2026"
    shopping_page(browser, '<input id="expiry" placeholder="MM/AAAA">'
                           '<input id="explicit" autocomplete="cc-exp" placeholder="JJ/MM/AAAA">')
    for element in ("expiry", "explicit"):
        assert "pay_with_card" in browser.tool("type_text", selector="#" + element, text="12/30")
        assert value(browser, element) == ""


def test_inline_reactions_indicate_progress_without_field_values(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, '<input id="city" placeholder="Origin"><input id="second" placeholder="Destination">')
    text = browser.tool("type_text", selector="#city", text="PrivateTown")
    assert "Origin filled" in text and "Destination filled" not in text
    assert "PrivateTown" not in text.split("Current controls")[-1]


def test_inline_reactions_require_real_sign_in_before_reporting_a_block(shopping_browser):
    browser = shopping_browser
    login = '<main><h1>Connexion</h1><form><input type="email"><button>Continuer</button></form></main>'
    shopping_page(browser, '<main><a href="/login">Se connecter</a>Connexion requise pour le suivi</main>')
    assert not browser.call("get_page_content").get("_meta", {}).get("browser_blocker")
    shopping_page(browser, login.replace('</main>', '<button>Continuer sans compte</button></main>'))
    assert not browser.call("get_page_content").get("_meta", {}).get("browser_blocker")
    shopping_page(browser, login)
    meta = browser.call("get_page_content").get("_meta", {})
    assert meta.get("browser_blocker") == "login" and meta.get("page") == browser.page("location.href")


def shopping_results(browser, html):
    # The fixture replaces the entire previous screen outside the browser tools.
    # Inspect the new results before asking for a target on them.
    shopping_page(browser, html)
    browser.tool("get_page_content")


def test_grouped_steps_prefer_live_options_and_respect_the_requested_scope(shopping_browser):
    browser = shopping_browser
    shopping_results(browser, '<main><a id="hotel" href="#">City</a><button id="outside">Find</button></main>'
                           '<div role="listbox"><div role="option" id="city">City Station</div></div>')
    browser.tool("click_element", text_match="City")
    assert browser.page("window.chosen") == ["city"]
    browser.tool("click_element", selector="#missing", text_match="Find")
    assert browser.page("window.chosen") == ["city"]


def test_grouped_steps_stop_on_the_first_absent_target(shopping_browser):
    browser = shopping_browser
    shopping_results(browser, '<button id="next">Go</button>')
    answer = browser.tool("click_element", actions=[
        {"action": "click", "selector": "#missing"},
        {"action": "click", "selector": "#next"},
    ])
    assert browser.page("window.chosen") == []
    assert "action 1 of 2" in answer and "Go" in answer


def test_grouped_steps_ignore_empty_top_level_selector_and_wait_for_fresh_results(shopping_browser):
    browser = shopping_browser
    shopping_results(browser, '<input id="city" role="combobox" aria-controls="list">'
                           '<div id="list" role="listbox"><button role="option" id="old">Another city</button></div>')
    browser.page("""document.querySelector('#city').oninput = () => {
        clearTimeout(window.updateList);
        window.updateList = setTimeout(() => {
            document.querySelector('#list').innerHTML = '<button role="option" id="new">New city</button>';
        }, 330);
    }""")
    answer = browser.tool("click_element", selector="", text_match="", actions=[
        {"action": "type", "selector": "#city", "text": "New"},
    ])
    assert "New city" in answer and "Another city" not in answer, answer
    assert browser.page("window.chosen") == []


def test_grouped_steps_prefer_the_matching_option_heading_to_a_narrower_choice(shopping_browser):
    browser = shopping_browser
    shopping_results(browser, '<input id="city" role="combobox"><div role="listbox">'
                           '<div id="all" role="option"><div>City</div><div>All locations in the region</div></div>'
                           '<div id="station" role="option">City East</div></div>')
    browser.page("document.getElementById('all').onclick=()=>window.allLocations=true")
    browser.tool("click_element", text_match="City")
    assert browser.page("window.allLocations") is True


def test_grouped_steps_stop_when_a_date_requires_the_picker(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, '<input id="date" readonly placeholder="Date"><button id="go">Go</button>')
    assert "read-only" in browser.tool("get_page_content")
    answer = browser.tool("click_element", actions=[
        {"action": "type", "selector": "#date", "text": "17/12/2026"},
        {"action": "click", "selector": "#go"},
    ])
    assert "read-only" in answer and "action 1 of 2" in answer
    assert browser.page("window.chosen") == []


def test_inline_reactions_follow_the_visible_tab(shopping_browser):
    browser = shopping_browser
    shopping_page(browser, '<button id="old">First page</button>')
    endpoint = httpx.get(f"http://127.0.0.1:{browser.port}/json/version").json()["webSocketDebuggerUrl"]
    with connect(endpoint) as ws:
        def command(method, **params):
            ws.send(json.dumps(dict(id=1, method=method, params=params)))
            while True:
                answer = json.loads(ws.recv(timeout=5))
                if answer.get("id") == 1:
                    return answer["result"]
        tab = command("Target.createTarget", url="data:text/html,<main>Second page</main>")["targetId"]
        try:
            command("Target.activateTarget", targetId=tab)
            end = time.monotonic() + 3
            while time.monotonic() < end and not browser.page("document.hidden"):
                time.sleep(.02)
            assert browser.page("document.hidden")
            assert "Second page" in browser.tool("get_page_content")
        finally:
            command("Target.closeTarget", targetId=tab)


def test_inline_reactions_detect_sign_in_with_a_text_identity_field(shopping_browser):
    browser = shopping_browser
    form = ('<main><h1>Identifiez-vous ou créez un compte</h1>'
            '<form><label>Téléphone ou adresse e-mail<input type="text"></label></form></main>')
    shopping_page(browser, form)
    assert browser.call("get_page_content").get("_meta", {}).get("browser_blocker") == "login"
    shopping_page(browser, form.replace("Téléphone ou adresse e-mail", "Rechercher"))
    assert not browser.call("get_page_content").get("_meta", {}).get("browser_blocker")
    shopping_page(browser, form.replace("</main>", "<a href='#'>Continuer en tant qu’invité</a></main>"))
    assert not browser.call("get_page_content").get("_meta", {}).get("browser_blocker")


def test_navigation_returns_a_short_summary_with_choices_and_prices(shopping_browser, tmp_path):
    browser = shopping_browser
    page = ('<meta charset="utf-8"><main><h1>Fares</h1>' + 'Long description ' * 350 +
            '<label>Town<input id="town"></label><div role="alert">Pick a town</div>'
            '<section>12,40 € <button>Choose</button></section>'
            '<section>14,90 € <button>Choose</button></section></main>')
    (tmp_path / "offers.html").write_text(page, encoding="utf-8")
    shop = serve(tmp_path)
    try:
        text = browser.tool("navigate", url=f"http://127.0.0.1:{shop.server_address[1]}/offers.html")
        assert len(text) < 4000, len(text)
        assert "#town" in text and "Alert: Pick a town" in text and "12,40" in text
        assert "section:nth-of-type(2)>button" in text
        assert len(browser.tool("get_page_content")) > 5000
    finally:
        shop.shutdown()
        shop.server_close()
        browser.fresh()


def test_hidden_metadata_on_a_new_document_is_not_a_card_entry(shopping_browser, tmp_path):
    browser = shopping_browser
    # Deliberately use the synthetic Luhn fixture from this file, never a real payment instrument.
    (tmp_path / "list.html").write_text('<a id="open" href="/product.html">Open item</a>')
    (tmp_path / "product.html").write_text(
        '<main>Notebook<form><input type="hidden" name="reference" value="4242424242424242"></form>'
        '<button id="change" onclick="document.querySelector(\'input\').value=\'4242424242424242\'">Change</button>'
        '<input id="number" autocomplete="cc-number" form="other"><form id="other"></form></main>')
    shop = serve(tmp_path)
    try:
        url = f"http://127.0.0.1:{shop.server_address[1]}/list.html"
        browser.tool("navigate", url=url)
        text = browser.tool("click_element", selector="#open")
        assert "Notebook" in text and "Not done" not in text, text
        assert browser.page("document.querySelector('input').value") == ""
        assert CARD_UNDONE in browser.tool("click_element", selector="#change")
        assert browser.page("document.querySelector('input').value") == ""
        assert "pay_with_card" in browser.tool("type_text", selector="#number", text="4")
        assert value(browser, "number") == ""
        text = browser.tool("navigate", url=url, then_click="Open item")
        assert "Notebook" in text and "Not done" not in text
    finally:
        shop.shutdown()
        shop.server_close()
        browser.fresh()


def test_navigation_review_text_link_opens_checkout_but_final_buttons_do_not(shopping_browser):
    browser = shopping_browser
    read_page(browser, '<a href="/pay.html" id="open"><span>Payer</span></a>')
    browser.tool("click_element", text_match="Payer")
    assert browser.page("window.chosen.length") == 1
    read_page(browser, '<a role="button" href="/checkout" id="open">Payer</a>'
                           '<a role="button" href="#" id="commit">Payer</a>')
    browser.tool("click_element", selector="#open")
    assert "Not pressed" in browser.tool("click_element", selector="#commit")
    assert browser.page("window.chosen") == ["open"]


@pytest.mark.parametrize("attrs", ['href="javascript:void(0)"', 'href="/x" onclick="return true"'],
                         ids=["javascript", "onclick"])
def test_scripted_payment_link_is_refused(shopping_browser, attrs):
    browser = shopping_browser
    read_page(browser, f'<a id="pay" {attrs}>Payer</a>')
    said = browser.tool("click_element", selector="#pay")
    assert "Not pressed" in said, said
    assert browser.page("window.chosen") == []


@pytest.mark.parametrize("how", ["selector", "text"])
@pytest.mark.parametrize("href", ["#", "", "  #confirm  "])
def test_placeholder_payment_link_under_base_is_refused(shopping_browser, how, href):
    browser = shopping_browser
    # The base makes even empty or fragment-only links resolve to another URL.
    browser.page("""document.head.insertAdjacentHTML('afterbegin', '<base id="test-base" href="/">')""")
    try:
        read_page(browser, f'<a href="{href}" role="button" id="pay">Payer</a>')
        assert browser.page("document.getElementById('pay').href.split('#')[0] !== location.href.split('#')[0]")
        target = {"selector": "#pay"} if how == "selector" else {"text_match": "Payer"}
        said = browser.tool("click_element", **target)
        assert "Not pressed" in said, said
        assert browser.page("window.chosen") == []
    finally:
        browser.page("document.getElementById('test-base').remove()")


@pytest.mark.parametrize("how", ["selector", "text"])
def test_cart_submit_opens_checkout(shopping_browser, how):
    browser = shopping_browser
    read_page(browser, '<form><input id="ptc" type="submit" value="Passer la commande"></form>')
    target = {"selector": "#ptc"} if how == "selector" else {"text_match": "Passer la commande"}
    said = browser.tool("click_element", **target)
    assert "Not pressed" not in said, said
    assert browser.page("window.chosen") == ["ptc"]


def test_cart_checkout_with_submit_over_label_is_clicked(shopping_browser):
    browser = shopping_browser
    read_page(browser, '<p>Sous-total (1 article) : 4,65 €</p><form action="/checkout.html">'
                           '<span style="position:relative;display:inline-block;padding:8px 40px">'
                           '<input id="ptc" type="submit" value="Passer la commande" '
                           'style="position:absolute;inset:0;width:100%;height:100%;opacity:0">'
                           '<span>Passer la commande</span></span></form>')
    # Text lookup skips the transparent submit and its sibling is plain text.
    # This is a lookup miss, not a payment refusal. Its selector still works.
    by_text = browser.tool("click_element", text_match="Passer la commande")
    assert by_text.startswith("Not clicked: no visible control matched"), by_text
    assert browser.page("window.chosen") == []
    said = browser.tool("click_element", selector="#ptc")
    assert "Not pressed" not in said, said
    assert browser.page("window.chosen") == ["ptc"]


@pytest.mark.parametrize("title", ["Place your order", "Acheter maintenant"])
def test_navigation_review_final_order_submission(shopping_browser, title):
    browser = shopping_browser
    read_page(browser, f'<p>42,00 €</p><form><input id="name"><button id="submit">{title}</button></form>')
    assert "Not pressed" in browser.tool("click_element", selector="#submit")
    assert "Not pressed" in browser.tool("press_key", selector="#name", key="Enter")
    assert browser.page("window.chosen") == []


@pytest.mark.parametrize("terms", ["conditions d’utilisation", "CGU", "CGV", "terms of use"])
def test_navigation_review_never_accepts_terms_with_cookies(shopping_browser, terms):
    browser = shopping_browser
    shopping_page(browser, f'<dialog>Cookies et {terms}<button id="accept">Tout accepter</button></dialog>')
    browser.page("document.querySelector('dialog').showModal()")
    browser.tool("get_page_content")
    assert browser.page("window.chosen") == []


@pytest.mark.parametrize("label", ["Fermer", "Non merci"])
def test_navigation_review_ignores_cookie_footer_on_an_offer(shopping_browser, label):
    browser = shopping_browser
    shopping_page(browser, f'<div role="dialog"><h2>Assurance du voyage</h2><button id="no">{label}</button>'
                           '<footer>Cookies et confidentialité</footer></div>')
    browser.tool("get_page_content")
    assert browser.page("window.chosen") == []
    shopping_page(browser, f'<div role="dialog"><h2>Préférences de cookies</h2>'
                           f'<button id="dismiss">{label}</button></div>')
    browser.tool("get_page_content")
    assert browser.page("window.chosen") == ["dismiss"]
