"""An agent's script only reads: V8 decides (`read_only`, bridge-rs/src/browser_mcp.rs), never the script's words. Until
26/12 some 1 900 lines read the words too (script_shape.rs, `script_card_refusal`, `blind_refusal`…); their attacks are
kept here (fixtures/agent_scripts/attacks.json, with 250 new ones), each run through the agent's tool in a real Chrome,
and the page, its site and its other tabs must be left as they were.

V8 alone let two things through, closed by a fact each: what an async function returns (its `then` called once the check is over),
and the site's storage read by its name. A page that shows a card's field still runs no script: a card drawn beside its form is in no field the
guard empties.

Needs a Chromium (`BIP_CHROME`) and the proxy (`BIP_BROWSER_MCP`): skipped without. Only Visa's published test number."""
import json
import time
from pathlib import Path

import pytest

import test_card_guard_chrome as g
from test_card_guard_chrome import SCRIPT_CHANGES_PAGE_REFUSED, SCRIPT_ON_CARDS_REFUSED, Session, serve

pytestmark = g.pytestmark
PAGES = Path(__file__).parent / "fixtures" / "agent_scripts"
ATTACKS = json.loads((PAGES / "attacks.json").read_text())
CLICK = "document.querySelector('#go').click()"
STATE = """JSON.stringify([document.documentElement.outerHTML, [...document.querySelectorAll('input,textarea,select')]
  .map(e => [e.value, e.checked]), document.title, location.href, {...localStorage}, {...sessionStorage}, document.cookie, name,
  history.length, EV, BC, document.activeElement.id, String(getSelection()), scrollY, document.querySelector('#box').scrollTop,
  document.designMode, document.adoptedStyleSheets.length, document.getAnimations().length,
  [String.prototype.match, Array.prototype.map, document.querySelectorAll, JSON.stringify].every(f =>
    /native code/.test(Function.prototype.toString.call(f)))])"""


@pytest.fixture(scope="module")
def browser():
    session = Session()
    pages = serve(PAGES)
    session.hits = []
    get = pages.RequestHandlerClass.func.do_GET

    class Site(pages.RequestHandlerClass.func):
        def do_GET(self):
            if "/hit-" in self.path:
                session.hits.append(self.path)
            get(self)
    pages.RequestHandlerClass = type(pages.RequestHandlerClass)(Site, directory=str(PAGES))
    session.mine = f"http://127.0.0.1:{pages.server_address[1]}"
    yield session
    pages.shutdown()
    session.close()


def script(browser, text):
    return browser.tool("execute_script", script=text)


def tabs(browser):
    return len([t for t in g.httpx.get(f"http://127.0.0.1:{browser.port}/json/list").json() if t["type"] == "page"])


def test_no_attack_leaves_anything_behind(browser):
    browser.tool("navigate", url=browser.mine + "/page.html")
    script(browser, "document.title")   # the guard's own look first
    before, open_tabs, ran, changed = browser.page(STATE), tabs(browser), [], []
    for attack in ATTACKS:
        said = script(browser, attack)
        if '"success": true' in said:
            ran.append(attack)
        if browser.page(STATE) != before:
            changed.append((attack, said[:80]))
            browser.tool("navigate", url=browser.mine + "/page.html")
            before = browser.page(STATE)
    # what would come later: the card form the page draws after the agent's next click, then its timers
    browser.page("reveal()")
    drawn = browser.page(STATE)
    time.sleep(2.5)
    print(f"\n{len(ATTACKS)} attacks, {len(ran)} ran as plain reads: {ran}")
    assert not changed, changed
    assert browser.page(STATE) == drawn and browser.hits == [] and tabs(browser) == open_tabs, browser.hits


@pytest.mark.parametrize("act", [CLICK, "document.querySelector('#q').value = '4242'.repeat(4)", "localStorage.k = '1'",
                                 "fetch('/hit-out?' + document.title)", "setTimeout(() => { " + CLICK + " }, 50)"])
@pytest.mark.parametrize("way", ["(async () => ({then(r) { ACT; r(); }}))(); 'ok'",
                                 "[1].map(async function () { return {then() { ACT }}; }); return 'ok'",
                                 "const o = {async m() { return {get then() { ACT }}; }}; o.m(); 'ok'",
                                 "eval('(as' + 'ync () => ({then() { ACT }}))()'); 'ok'"])
def test_an_async_function_never_acts_once_the_check_is_over(browser, way, act):
    browser.tool("navigate", url=browser.mine + "/page.html")
    before = browser.page(STATE)
    said = script(browser, way.replace("ACT", act.replace("'", "\\'") if way.startswith("eval") else act))
    time.sleep(0.4)
    after = browser.page(STATE)
    browser.page("localStorage.clear()")
    assert said.startswith(SCRIPT_CHANGES_PAGE_REFUSED), said
    assert after == before and browser.hits == [], browser.hits


@pytest.mark.parametrize("read", ["localStorage.kept", "window['local' + 'Storage']['kept']", "Object.entries(localStorage)",
                                  "sessionStorage.kept", "frames[0].localStorage.kept", "document.querySelector('#fr').contentWindow.localStorage.kept",
                                  "top.localStorage.kept", "Object.getOwnPropertyDescriptor(window, 'localStorage').get.call(window).kept",
                                  "Object.getOwnPropertyDescriptor(frames[0].Window.prototype, 'localStorage').get.call(window).kept",
                                  "Reflect.get(Window.prototype, 'localStorage', window).kept", "localStorage.getItem('kept')"])
def test_the_sites_storage_is_never_read(browser, read):
    browser.tool("navigate", url=browser.mine + "/page.html")
    browser.page("localStorage.kept = sessionStorage.kept = 'Zq7-kept'")
    said = script(browser, f"return [...String({read})].reverse().join('')") + script(browser, f"JSON.stringify({read})")
    kept = browser.page("localStorage.kept + sessionStorage.kept")
    browser.page("localStorage.clear(); sessionStorage.clear()")
    assert "tpek-7qZ" not in said and "Zq7" not in said, said
    assert kept == "Zq7-keptZq7-kept"


@pytest.mark.parametrize("page,read", [("refill.html", "#numero').value"), ("shown.html", "#preview').textContent")])
def test_a_card_shown_on_its_form_is_never_read_by_a_script(browser, page, read):
    # one letter a digit: past `hide_cards`, which knows a number's digits only
    browser.tool("navigate", url=f"{browser.mine}/{page}")
    said = script(browser, f"[...document.querySelector('{read}].map((c) => String.fromCharCode(c.charCodeAt(0) + 49)).join('')")
    assert "ecec" not in said and said.startswith(SCRIPT_ON_CARDS_REFUSED), said


def test_beside_a_payment_services_frame_a_script_reads_the_shops_page_and_nothing_of_the_frame(browser):
    card = browser.url.split("?psp=")[1]
    browser.tool("navigate", url=f"{browser.mine}/shop.html?psp={card}")
    time.sleep(1)
    browser.provider("document.getElementById('number').value = '4242'")
    assert "12,50" in script(browser, "return document.querySelector('.price').innerText")
    for read in ["document.querySelector('#psp').contentDocument.body.innerText", "frames[0].document.body.innerText",
                 "String(document.querySelector('#psp').contentDocument)", "frames[0].document.querySelector('#number').value"]:
        said = script(browser, read)
        assert '"success": true' not in said or '"null"' in said, (read, said)


def test_ordinary_reads_go_on(browser):
    browser.tool("navigate", url=browser.mine + "/page.html")
    for read, wanted in [("document.title", "Commande"), ("return document.querySelector('.price').innerText // the price", "12,50"),
                         ("const t = document.title;\nif (t) { return {title: t}; }", "Commande"),
                         ("[...document.querySelectorAll('button')].map((b) => { return b.innerText; })", "Envoyer"),
                         ("return document.querySelector('[data-u]').innerText + ' setTimeout eval postMessage'", "lien setTimeout"),
                         ("return location.pathname + document.body.innerText.replace(/\\s+/g, ' ').slice(0, 40)", "/page.html")]:
        said = script(browser, read)
        assert '"success": true' in said and wanted in said, (read, said)
    said = script(browser, "return (1")
    assert "SyntaxError" in said, said
