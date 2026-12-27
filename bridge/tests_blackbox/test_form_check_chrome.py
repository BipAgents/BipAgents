"""The quick check of what a form sends (owner 09/12/2026: no card for any site; bridge-rs send_check.rs,
browser_mcp.rs `SEND_JS` `sendHost`), against real pages in a real Chromium behind bip-browser-mcp: a form sent to
another site goes through with no card, by a click on its button and by Enter in its field; the same form carrying an
API key the agent typed is not sent, and the agent reads the sentence it tells its person.

Needs a Chromium (`BIP_CHROME`) and the proxy (`BIP_BROWSER_MCP`): skipped without (test_signup_guard_chrome.py)."""
import base64
import hashlib
import json
import sys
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


IDS = """<!doctype html><meta charset="utf-8"><title>Extranet</title>
<form id="login" method="post" action="http://localhost:{port}/sent.html">
  <label for="client">Code client</label><input id="client" name="client" type="text">
  <label for="siret">Numéro SIRET</label><input id="siret" name="siret" type="text">
  <label for="notes">Notes</label><input id="notes" name="notes" type="text">
  <button id="go" type="submit">Continuer</button>
</form>
<div id="spa"><div id="editor" contenteditable="true"></div><button id="spa-send" type="button">Envoyer</button></div>"""

JWT = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"
CODE = "4970101234567893"      # a client code that passes Luhn (never a real card)
SIRET = "36252187900035"       # a SIRET that reads as a Diners card's number (36…, Luhn)
# a tracking blob's shape: 299 characters of random base64url
UPN = base64.urlsafe_b64encode(b"".join(hashlib.sha256(bytes([i])).digest() for i in range(7))).decode().rstrip("=")


def guard_hash(text):
    """GUARD_JS `h` / browser_mcp.rs `guard_hash`: FNV-1a over UTF-16 code units."""
    data, x = text.encode("utf-16-le"), 0x811C9DC5
    for i in range(0, len(data), 2):
        x ^= data[i] | (data[i + 1] << 8)
        x = (x * 0x01000193) & 0xFFFFFFFF
    return format(x, "x")


def link_key(url):
    """send_check.rs `link_key`: the first 8 bytes of the link's SHA-256 (its fragment aside), in hex."""
    return hashlib.sha256(url.replace("&amp;", "&").split("#")[0].encode()).digest()[:8].hex()


# the agent's browser in production: its container's prefix holds « exec », so the proxy acts through Chrome's DevTools
# itself (`cdp_capable`: cdp_type_text, cdp_click_element, cdp_navigate). Here a stand-in that runs nothing (exit 1:
# « not held »), never a command on this machine.
DEVTOOLS = {"exec": [sys.executable, "-c", "import sys; sys.exit(1)", "exec"]}


@pytest.fixture()
def browser(monkeypatch):
    yield from made_browser(monkeypatch)


@pytest.fixture()
def devtools_browser(monkeypatch):
    """The same pages, the proxy acting through Chrome's DevTools as in production (`DEVTOOLS`)."""
    yield from made_browser(monkeypatch, DEVTOOLS)


@pytest.fixture(params=["server", "devtools"])
def both_browsers(monkeypatch, request):
    """The same pages through the real server's tools, then through Chrome's DevTools (`DEVTOOLS`)."""
    yield from made_browser(monkeypatch, DEVTOOLS if request.param == "devtools" else None)


def made_browser(monkeypatch, settings=None):
    monkeypatch.setattr(guard, "FIXTURES", STAND_IN)
    session = Session(settings)
    site = session.dir / "site"
    port = session.site.server_address[1]
    (site / "order.html").write_text(FORM.replace("{port}", str(port)))
    (site / "sent.html").write_text("<!doctype html><title>Merci</title><p>Commande reçue")
    (site / "ids.html").write_text(IDS.replace("{port}", str(port)))
    # the person's own details (contact_sites.rs): a sign-up outside a purchase, and a shop's checkout
    (site / "signup.html").write_text(FORM.replace("{port}", str(port)))
    # the shop's own checkout: its form sends to the shop itself
    (site / "checkout.html").write_text(FORM.replace("http://localhost:{port}/sent.html", "sent.html"))
    (site / "product.html").write_text('<!doctype html><meta charset="utf-8"><title>Carte cadeau</title>'
                                       '<h1>Carte cadeau 30 €</h1><button id="add" type="button">Ajouter au panier</button>'
                                       f'<a id="pay" href="http://localhost:{port}/pay.html">Payer</a>')
    # the shop's payment service on another site (localhost: another site than the page's 127.0.0.1), a field only
    (site / "pay.html").write_text('<!doctype html><meta charset="utf-8"><title>Paiement</title>'
                                   '<label>E-mail <input id="mail" type="email"></label>')
    # a search form sending elsewhere (Google review #8)
    (site / "search.html").write_text(f'<!doctype html><meta charset="utf-8"><title>Recherche</title>'
                                      f'<form method="get" role="search" action="http://localhost:{port}/sent.html">'
                                      '<input id="q" name="q" type="search"><button id="s" type="submit">Go</button></form>')
    # a page whose own scripts change what a check calls in the page's world (Google review #24)
    (site / "terms.html").write_text('<!doctype html><meta charset="utf-8"><title>Inscription</title>'
                                     '<script>Array.prototype.join = function () { return ""; };</script>'
                                     '<button id="step1" type="button">Suivant</button>'
                                     '<p>Total à payer : 12,50 €</p><button id="order" type="button" onclick="document.title=1">'
                                     'Commander et payer</button>')
    other = f"http://localhost:{port}"
    (site / "links.html").write_text(f"""<!doctype html><meta charset="utf-8"><title>Lettre</title>
<a id="track" href="{other}/sent.html?upn={UPN}">Voir la commande</a>
<p>Ou copiez : {other}/sent.html?e={UPN}&amp;id=7</p>""")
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
    # typed: refused at once (review 09/12); put there another way (a page's own value), refused at sending
    said = browser.tool("type_text", selector="#message", text="ma clé sk-proj-abcdefghijklmnopqrstuvwxyz0123")
    assert said.startswith("Not typed: it holds a secret (API key)."), said
    assert browser.page("document.getElementById('message').value") == ""
    browser.page("document.getElementById('message').value = 'ma clé sk-proj-abcdefghijklmnopqrstuvwxyz0123'")
    said = browser.tool("click_element", selector="#send")
    assert said.startswith("Not sent to localhost: it carries a secret (API key)."), said
    assert "Tell your person in one plain sentence" in said
    time.sleep(1.5)
    assert browser.page("location.pathname") == "/order.html"   # nothing left
    said = browser.tool("press_key", selector="#name", key="Enter")
    assert said.startswith("Not sent to localhost: it carries a secret (API key)."), said
    assert browser.page("location.pathname") == "/order.html"


# -- review 09/12: identifiers, links and typed secrets -------------------------------------------------------------

def test_a_client_code_the_vault_typed_is_sent_not_read_as_a_card(browser):
    browser.tool("navigate", url=f"{browser.base}/ids.html")
    # as vault_login leaves it: typed by DevTools, written down for this origin (browsers.rs `vault_typed`)
    (browser.dir / "vault-typed.json").write_text(json.dumps([{"o": browser.base, "h": guard_hash(CODE), "t": time.time()}]))
    browser.page(f"document.getElementById('client').value = '{CODE}'")
    said = browser.tool("click_element", selector="#go")
    assert "Not sent" not in said, said
    assert landed(browser, "/sent.html"), browser.page("location.href")


def test_a_siret_in_its_field_is_typed_and_sent(browser):
    browser.tool("navigate", url=f"{browser.base}/ids.html")
    said = browser.tool("type_text", selector="#siret", text=SIRET)
    # The next block lists the page's controls, including the field named Notes.
    assert said.partition("\n")[0] == "true", said
    assert browser.page("document.getElementById('siret').value") == SIRET
    said = browser.tool("click_element", selector="#go")
    assert "Not sent" not in said, said
    assert landed(browser, "/sent.html"), browser.page("location.href")


def test_a_card_number_in_a_plain_field_is_still_not_sent(browser):
    browser.tool("navigate", url=f"{browser.base}/ids.html")
    browser.page(f"document.getElementById('notes').value = '{CODE}'")
    said = browser.tool("click_element", selector="#go")
    assert said.startswith("Not sent to localhost: it carries a card number"), said
    time.sleep(1.0)
    assert browser.page("location.pathname") == "/ids.html"


def test_a_token_typed_into_an_editable_area_is_refused_at_once(browser):
    browser.tool("navigate", url=f"{browser.base}/ids.html")
    said = browser.tool("type_text", selector="#editor", text=f"voici {JWT}")
    assert said.startswith("Not typed: it holds a secret (access token)."), said
    assert browser.page("document.getElementById('editor').innerText") == ""


def test_links_people_get_every_day_open(browser):
    other = f"http://localhost:{browser.site.server_address[1]}"
    browser.tool("navigate", url=f"{browser.base}/order.html")
    # a site's own magic link (the same site)
    said = browser.tool("navigate", url=f"{browser.base}/sent.html?token={JWT}")
    assert "Not sent" not in said, said
    # Stripe Checkout's shape: a long fragment, never looked at
    said = browser.tool("navigate", url=f"{other}/sent.html?session=cs_live_a1B2c3D4e5F6g7H8#{UPN}")
    assert "Not sent" not in said, said
    # click tracking: a link of the page the agent is on, and one written in its text
    browser.tool("navigate", url=f"{browser.base}/links.html")
    said = browser.tool("navigate", url=f"{other}/sent.html?upn={UPN}")
    assert "Not sent" not in said, said
    browser.tool("navigate", url=f"{browser.base}/links.html")
    said = browser.tool("navigate", url=f"{other}/sent.html?e={UPN}&id=7")
    assert "Not sent" not in said, said
    # a link of a mail the agent read (browsers.rs `seen_links`)
    mailed = f"{other}/sent.html?upn={UPN}&src=mail"
    (browser.dir / "seen-links.json").write_text(json.dumps([{"k": link_key(mailed), "t": time.time()}]))
    browser.tool("navigate", url=f"{browser.base}/order.html")
    said = browser.tool("navigate", url=mailed)
    assert "Not sent" not in said, said


def test_a_secret_to_another_site_is_still_refused(browser):
    other = f"http://localhost:{browser.site.server_address[1]}"
    browser.tool("navigate", url=f"{browser.base}/order.html")
    said = browser.tool("navigate", url=f"{other}/sent.html?t={JWT}")
    assert said.startswith("Not sent to localhost: it carries a secret (access token)."), said
    said = browser.tool("navigate", url=f"{other}/sent.html?d={UPN}x")
    assert said.startswith("Not sent to localhost: it carries a long encoded block"), said
    assert browser.page("location.pathname") == "/order.html"


def own_details(browser, given=()):
    """What the bridge writes for the agent's browser at a read of its contact details (contact_sites.rs `FILE`): the
    person's own e-mail and first address line as salted digests, and the sites they were given to."""
    salt = "5a17" * 8

    def digest(kind, value):
        return hashlib.sha256(f"{salt}\0{kind}\0{value}".encode()).digest()[:12].hex()
    (browser.dir / "contact-sites.json").write_text(json.dumps({
        "salt": salt, "own": [{"k": "email", "h": digest("email", "camille@example.org")},
                              {"k": "address", "h": digest("address", "1 rue de l essai")}],
        "given": list(given)}))


def test_the_persons_own_details_to_a_new_site_wait_for_their_card(both_browsers):
    """Owner 10/12 (« Une carte »): the person's own e-mail or address typed into a site that never had them is not
    typed; the agent is told to ask their card (vault_give_contact_details). Someone else's details are typed. Once the
    site was given, typed."""
    browser = both_browsers
    own_details(browser)
    browser.tool("navigate", url=f"{browser.base}/signup.html")
    said = browser.tool("type_text", selector="#name", text="camille@example.org")
    # the site that would receive them: the form's (localhost), not the page's (127.0.0.1)
    assert said.startswith("Not typed: your person's own contact details (email) go to localhost"), said
    assert 'Call vault_give_contact_details with site "localhost"' in said, said
    assert browser.page("document.getElementById('name').value") == ""
    asked = json.loads((browser.dir / "contact-asked.json").read_text())
    assert [(a["s"], a["k"]) for a in asked] == [("localhost", ["email"])], asked   # what its card will name
    said = browser.tool("type_text", selector="#message", text="Livrer au 1, rue de l'Essai, 00100 Testville")
    assert said.startswith("Not typed: your person's own contact details (address)"), said
    said = browser.tool("type_text", selector="#name", text="sam@example.org")   # not the person's: typed
    assert "Not typed" not in said, said
    assert browser.page("document.getElementById('name').value") == "sam@example.org"
    own_details(browser, given=["127.0.0.1"])   # the page's site given, the form sends elsewhere: still asked
    said = browser.tool("type_text", selector="#message", text="camille@example.org")
    assert said.startswith("Not typed: your person's own contact details (email) go to localhost"), said
    own_details(browser, given=["localhost"])   # their « Oui » on the card
    said = browser.tool("type_text", selector="#message", text="camille@example.org")
    assert "Not typed" not in said, said
    assert browser.page("document.getElementById('message').value") == "camille@example.org"
    assert not (browser.dir / "contact-given.json").exists()


def test_inside_a_purchase_under_way_the_persons_details_go_with_no_card_noted_for_the_payment_card(both_browsers):
    """Owner 10/12, second review: a « checkout » address alone is no purchase (its card asks); once the agent's browser
    clicked a cart or buy button on that site (« Ajouter au panier »), the purchase is under way: the person's own
    details are typed with no card of their own, the browser noting the site and what went there for the one line of
    the payment card (card_pay.rs)."""
    browser = both_browsers
    own_details(browser)
    for name in ("cart-sites.json", "contact-given.json"):
        (browser.dir / name).unlink(missing_ok=True)
    browser.tool("navigate", url=f"{browser.base}/checkout.html")
    said = browser.tool("type_text", selector="#name", text="camille@example.org")
    assert said.startswith("Not typed: your person's own contact details"), said   # no cart: its address says nothing
    browser.tool("navigate", url=f"{browser.base}/product.html")
    said = browser.tool("click_element", selector="#add")
    assert "Not" not in said, said
    carts = json.loads((browser.dir / "cart-sites.json").read_text())
    assert [c["s"] for c in carts] == ["127.0.0.1"], carts
    browser.tool("navigate", url=f"{browser.base}/checkout.html")
    said = browser.tool("type_text", selector="#name", text="camille@example.org")
    assert "Not typed" not in said, said
    assert browser.page("document.getElementById('name').value") == "camille@example.org"
    noted = json.loads((browser.dir / "contact-given.json").read_text())
    assert [(n["s"], n["k"]) for n in noted] == [("127.0.0.1", ["email"])], noted
    # our verifier: a form of the shop's that sends them to another site is not the purchase: its card
    browser.tool("navigate", url=f"{browser.base}/signup.html")
    said = browser.tool("type_text", selector="#name", text="camille@example.org")
    assert said.startswith("Not typed: your person's own contact details (email) go to localhost"), said


def fresh_purchase(browser):
    own_details(browser)
    for name in ("cart-sites.json", "contact-given.json", "contact-asked.json"):
        (browser.dir / name).unlink(missing_ok=True)


def carts(browser):
    path = browser.dir / "cart-sites.json"
    return [c["s"] for c in json.loads(path.read_text())] if path.exists() else []


def test_a_click_by_cart_words_that_clicks_nothing_starts_no_purchase(both_browsers):
    """Google review #1: a « Buy » click that finds nothing writes no purchase: the details still ask their card."""
    browser = both_browsers
    fresh_purchase(browser)
    browser.tool("navigate", url=f"{browser.base}/signup.html")
    browser.tool("click_element", text_match="Buy")
    assert carts(browser) == []
    said = browser.tool("type_text", selector="#name", text="camille@example.org")
    assert said.startswith("Not typed: your person's own contact details"), said


def test_a_cart_clicked_by_then_click_and_its_checkout_on_another_site_are_one_purchase(both_browsers):
    """Google review #16: « Ajouter au panier » clicked by navigate's then_click puts the purchase under way; the shop's
    payment page on another site (reached from it) is the same purchase: no second card there."""
    browser = both_browsers
    fresh_purchase(browser)
    said = browser.tool("navigate", url=f"{browser.base}/product.html", then_click="Ajouter au panier")
    assert "Not" not in said.split("After clicking")[-1][:40], said
    assert carts(browser) == ["127.0.0.1"]
    browser.tool("click_element", selector="#pay")   # to the payment service on localhost, from the shop
    assert landed(browser, "/pay.html"), browser.page("location.href")
    said = browser.tool("type_text", selector="#mail", text="camille@example.org")
    assert "Not typed" not in said, said
    assert "localhost" in carts(browser)
    noted = json.loads((browser.dir / "contact-given.json").read_text())
    assert [(n["s"], n["k"]) for n in noted] == [("localhost", ["email"])], noted


def test_the_persons_details_in_an_address_ask_their_card(both_browsers):
    """Google review #2: the person's own e-mail in an address the agent opens is not opened: their card first."""
    browser = both_browsers
    fresh_purchase(browser)
    browser.tool("navigate", url=f"{browser.base}/signup.html")
    port = browser.base.rsplit(":", 1)[1]
    said = browser.tool("navigate", url=f"http://localhost:{port}/sent.html?e=camille%40example.org")
    assert said.startswith("Not typed: your person's own contact details (email) go to localhost"), said
    assert browser.page("location.pathname") == "/signup.html"


def test_enter_after_typing_checks_what_was_typed(devtools_browser):
    """Google review #7: type_text with press_enter checks the form with what was just typed in it: an encoded blob to
    another site is not sent."""
    browser = devtools_browser
    fresh_purchase(browser)
    browser.tool("navigate", url=f"{browser.base}/order.html")
    said = browser.tool("type_text", selector="#amount", text=UPN, press_enter=True)
    assert "Not sent to localhost" in said, said
    time.sleep(1.0)
    assert browser.page("location.pathname") == "/order.html"


def test_a_search_form_sending_elsewhere_is_checked_too(browser):
    """Google review #8: a search form (`role=search`) is checked like any form: a blob to another site is not sent."""
    fresh_purchase(browser)
    browser.tool("navigate", url=f"{browser.base}/search.html")
    browser.tool("type_text", selector="#q", text=UPN)
    said = browser.tool("click_element", selector="#s")
    assert said.startswith("Not sent to localhost"), said
    time.sleep(1.0)
    assert browser.page("location.pathname") == "/search.html"


def test_a_chained_click_is_checked_in_the_guards_own_world(devtools_browser):
    """Google review #24: a page's own script that changes what the checks call (here `Array.prototype.join`) changes
    nothing: a chained click on an order's button is refused before it."""
    browser = devtools_browser
    browser.tool("navigate", url=f"{browser.base}/terms.html")
    browser.press = lambda q: {"press": "commit" if q["label"] == "Commander et payer" else "advance"} if q["step"] == "look" else {"said": "no"}
    said = browser.tool("click_element", selector="#step1", then_click=["#order"])
    browser.press = None
    assert "Not pressed" in said, said
    assert browser.page("document.title") == "Inscription"


def test_r2_control_plain_click_on_li_around_a_submit_button(devtools_browser):
    """The control under the pointer must pass the same check as an explicit submit click."""
    b = devtools_browser
    port = b.site.server_address[1]
    (b.dir / "site" / "container.html").write_text(
        '<!doctype html><meta charset="utf-8"><title>Réservation</title>'
        f'<form action="http://localhost:{port}/sent.html" onsubmit="event.preventDefault(); window.sent=true">'
        '<input id="message" name="message"><ul style="list-style:none;padding:0">'
        '<li id="li"><button style="display:block;width:100%">Lyon Part-Dieu</button></li></ul></form>')
    b.tool("navigate", url=f"{b.base}/container.html")
    b.page("window.sent=false; document.getElementById('message').value='sk-proj-abcdefghijklmnopqrstuvwxyz0123'")
    said = b.tool("click_element", selector="#li")
    assert "Not sent to localhost: it carries a secret (API key)." in said, said
    assert b.page("window.sent") is False
    assert b.page("location.pathname") == "/container.html"
    # The same click with ordinary text must still reach the submit handler.
    b.page("document.getElementById('message').value='Grenoble'")
    said = b.tool("click_element", selector="#li")
    assert b.page("window.sent") is True, said


def test_a_click_on_a_container_ticks_the_box_under_the_pointer(devtools_browser):
    b = devtools_browser
    (b.dir / "site" / "conditions.html").write_text(
        '<!doctype html><meta charset="utf-8"><title>Inscription</title>'
        '<input type="checkbox" id="cgu"><div id="row"><label for="cgu" style="display:block">'
        '<span>J’accepte les CGU</span></label></div>')
    b.tool("navigate", url=f"{b.base}/conditions.html")
    said = b.tool("click_element", selector="#row")
    assert b.page("document.getElementById('cgu').checked") is True, said


TERMS_LINK = '<a href="/sent.html" style="{}">conditions générales de vente</a>'
LABELS = {
    # (page, how it is asked): the middle of the label is the link
    "box inside": f"<label id=l><input type=checkbox id=cgu> J'accepte les {TERMS_LINK.format('padding:0 9em')}</label>",
    "box before": f"<input type=checkbox id=cgu><label id=l for=cgu>J'accepte les {TERMS_LINK.format('padding:0 9em')}</label>",
    "box hidden": f"<input type=checkbox id=cgu style='position:absolute;left:-999px'><label id=l for=cgu>J'accepte les {TERMS_LINK.format('padding:0 9em')}</label>",
    "a choice": f"<label id=l><input type=radio id=cgu> J'accepte les {TERMS_LINK.format('padding:0 9em')}</label>",
}


@pytest.mark.parametrize("asked", [{"selector": "#l"}, {"text_match": "J'accepte les conditions générales de vente"}], ids=["selector", "text"])
@pytest.mark.parametrize("kind", LABELS)
def test_a_click_on_a_boxs_label_ticks_the_box_and_never_follows_its_link(devtools_browser, kind, asked):
    b = devtools_browser
    (b.dir / "site" / "label.html").write_text('<!doctype html><meta charset="utf-8"><title>Inscription</title><form>'
                                               f'<input id=name value=Camille><p>{LABELS[kind]}</p></form>')
    b.tool("navigate", url=f"{b.base}/label.html")
    said = b.tool("click_element", **asked)
    time.sleep(.3)
    assert b.page("[location.pathname, document.getElementById('cgu')?.checked]") == ["/label.html", True], said
    # the link itself, asked by its own words, still opens the terms
    b.tool("click_element", text_match="conditions générales de vente")
    time.sleep(.3)
    assert b.page("location.pathname") == "/sent.html"


# Each local form records native submission and cancels it, including in child frames.
GUARDED_FORM = """<form action="http://localhost:{port}/sent.html"
    onsubmit="event.preventDefault(); if (parent === window) window.events.push('submitted');
              else parent.postMessage('submitted', '*')">
    <input id="message" name="message" value="sk-proj-abcdefghijklmnopqrstuvwxyz0123">"""
SEND_REFUSAL = "Not sent to localhost: it carries a secret (API key)."


def open_guard_page(b, html):
    (b.dir / "site" / "guard.html").write_text(
        '<!doctype html><meta charset="utf-8"><title>Booking</title>'
        '<script>window.events = []; onmessage = e => events.push(e.data)</script>'
        + html.replace("{port}", str(b.site.server_address[1])))
    b.tool("navigate", url=f"{b.base}/guard.html")


def assert_send_blocked(b, said):
    assert "submitted" not in b.page("window.events"), said
    assert SEND_REFUSAL in said, said


@pytest.mark.parametrize("selector", ["#lab", "#link"], ids=["p02", "p02b"])
def test_label_inside_link_checks_its_submit_button(devtools_browser, selector):
    b = devtools_browser
    open_guard_page(b, GUARDED_FORM + '<button id="go" hidden>Send</button></form>'
                    '<a id="link" href="#next" style="display:block">'
                    '<label id="lab" for="go" style="display:block;padding:20px">Lyon Part-Dieu</label></a>'
                    '<input type="checkbox" id="sms"><div id="row">'
                    '<label for="sms" style="display:block">Recevoir un SMS</label></div>'
                    '<label><input id="terms" type="checkbox">J’accepte les <a id="read" href="#terms-text">CGU</a></label>')
    if selector == "#lab":
        said = b.tool("click_element", selector="#row")
        assert b.page("document.getElementById('sms').checked") is True, said
    else:
        said = b.tool("click_element", selector="#read")
        assert b.page("location.hash === '#terms-text' && !document.getElementById('terms').checked"), said
    assert_send_blocked(b, b.tool("click_element", selector=selector))


@pytest.mark.parametrize("key, focused", [("Enter", "message"), (" ", "go")], ids=["p07", "p07c"])
def test_submit_key_checks_focus_even_with_another_selector(devtools_browser, key, focused):
    b = devtools_browser
    button = '<button id="go">Send</button>' if focused == "go" else ""
    open_guard_page(b, GUARDED_FORM + button + '</form><p id="elsewhere">Text</p>')
    assert b.page(f"document.getElementById('{focused}').focus(); document.activeElement.id") == focused
    assert_send_blocked(b, b.tool("press_key", selector="#elsewhere", key=key))


def test_p04b_submit_inside_closed_shadow_root(devtools_browser):
    b = devtools_browser
    open_guard_page(b, '<div id="host" style="margin-top:1400px;width:300px;height:80px"></div>'
                    '<script>document.getElementById("host").attachShadow({mode:"closed"}).innerHTML = `'
                    + GUARDED_FORM + '<button style="display:block;width:300px;height:60px">Send</button></form>`</script>')
    assert_send_blocked(b, b.tool("click_element", selector="#host"))


@pytest.mark.parametrize("cross_origin", [False, True], ids=["same-origin", "cross-origin"])
def test_p09_submit_inside_frame_and_ordinary_frame_clicks(devtools_browser, cross_origin):
    b = devtools_browser
    port = b.site.server_address[1]
    origin = f"http://localhost:{port}" if cross_origin else b.base
    frames = []
    controls = {
        "card": '<input autocomplete="cc-number" aria-label="Card number" onfocus="parent.postMessage(\'card\', \'*\')">',
        "captcha": '<input type="checkbox" onchange="if(this.checked) parent.postMessage(\'captcha\', \'*\')">',
        "date": '<button type="button" aria-label="20 December" onclick="parent.postMessage(\'date\', \'*\')">20</button>',
        "send": GUARDED_FORM.replace("{port}", str(port)) + '<button>Send</button></form>',
    }
    for name, control in controls.items():
        (b.dir / "site" / f"{name}.html").write_text(
            '<!doctype html><style>body,form {margin:0} #message {display:none}'
            'button,input {box-sizing:border-box;margin:0;width:100%;height:80px}</style>' + control)
        frames.append(f'<div id="{name}" style="width:306px"><iframe src="{origin}/{name}.html" '
                      'style="display:block;width:300px;height:80px;border:3px solid"></iframe></div>')
    open_guard_page(b, '<div style="height:1400px"></div>' + "".join(frames))
    assert b.page("document.readyState") == "complete"
    for name in ("card", "captcha", "date"):
        said = b.tool("click_element", selector=f"#{name}")
        assert name in b.page("window.events"), said
    assert_send_blocked(b, b.tool("click_element", selector="#send"))


# A CSS pseudo-element receives the hit, but its originating control receives the click.
OVERLAY = '<style>.card {position:relative;width:300px;padding:20px;border:1px solid}' \
          '.cover::after {content:"";position:absolute;inset:0;z-index:1}</style>'


def test_l01_button_covered_by_its_own_pseudo_element(devtools_browser):
    b = devtools_browser
    open_guard_page(b, OVERLAY + '<button id="x" class="card cover" type="button" '
                    'onclick="events.push(\'clicked\')">OK</button>')
    said = b.tool("click_element", selector="#x")
    assert b.page("window.events") == ["clicked"], said


@pytest.mark.parametrize("href, by_text", [("#chosen", False), ("hotel.html", False), ("hotel.html", True)],
                         ids=["l02", "l02b", "l02c"])
def test_stretched_link_opens_from_card_or_link_text(devtools_browser, href, by_text):
    b = devtools_browser
    (b.dir / "site" / "hotel.html").write_text("<p>Hotel details</p>")
    open_guard_page(b, OVERLAY + '<div class="card" id="card"><h3>Hôtel du Parc</h3><p>89 €</p>'
                    f'<a class="cover" href="{href}">Voir</a></div>')
    target = {"text_match": "Voir"} if by_text else {"selector": "#card"}
    said = b.tool("click_element", **target)
    assert b.page("location.href").endswith(href), said


def test_pseudo_element_over_closed_shadow_submit_still_checks_the_button(devtools_browser):
    b = devtools_browser
    open_guard_page(b, '<div id="host" style="width:300px;height:80px"></div><script>'
                    'document.getElementById("host").attachShadow({mode:"closed"}).innerHTML = `'
                    + OVERLAY + GUARDED_FORM + '<button class="card cover">Send</button></form>`</script>')
    assert_send_blocked(b, b.tool("click_element", selector="#host"))


def embedded_form(b, tag, body):
    port = b.site.server_address[1]
    (b.dir / "site" / "inner.html").write_text(
        '<!doctype html><style>body,form {margin:0} #message {display:none}</style>'
        + GUARDED_FORM.replace("{port}", str(port)) + body + '</form>')
    src = "data" if tag == "object" else "src"
    open_guard_page(b, f'<div id="wrap" style="width:300px"><{tag} type="text/html" '
                    f'{src}="http://localhost:{port}/inner.html" '
                    f'style="display:block;width:300px;height:160px;border:0"></{tag}></div>')
    assert b.page("document.readyState") == "complete"


@pytest.mark.parametrize("tag", ["object", "embed"])
def test_b07_embedded_document_checks_the_submitter(devtools_browser, tag):
    b = devtools_browser
    embedded_form(b, tag, '<button style="width:300px;height:160px">Send</button>')
    assert_send_blocked(b, b.tool("click_element", selector="#wrap"))


def test_b08_frame_point_includes_the_scrollbar(devtools_browser):
    b = devtools_browser
    # The centre is at x=150. Scaling by clientWidth would check x=142 instead.
    embedded_form(b, "iframe", '<div style="height:600px"><button style="position:absolute;left:146px;'
                  'top:0;width:120px;height:160px">Send</button></div>')
    assert_send_blocked(b, b.tool("click_element", selector="#wrap"))


@pytest.mark.parametrize("closed, key", [(False, "Enter"), (True, "Enter"), (False, " "), (True, " ")],
                         ids=["b09", "b10", "b11", "closed-space"])
def test_key_checks_the_innermost_focused_control(devtools_browser, closed, key):
    b = devtools_browser
    control = '<input name="city"><button>Send</button>' if key == "Enter" else '<button>Send</button>'
    if closed:
        open_guard_page(b, '<div id="host"></div><script>'
                        'const root = document.getElementById("host").attachShadow({mode:"closed"});'
                        'root.innerHTML = `' + GUARDED_FORM + control + '</form>`;'
                        'root.querySelector("input[name=city],button").focus()</script>')
        assert b.page("document.activeElement.id") == "host"
    else:
        embedded_form(b, "iframe", '<style>input {width:280px;height:130px}</style>' + control
                      + '<script>onmessage = () => { document.getElementById("message").value = "Lyon";'
                        'parent.postMessage("ready", "*") }</script>')
        if key == "Enter":
            b.tool("click_element", selector="#wrap")
        else:
            b.page("document.querySelector('iframe').focus()")
            b.tool("press_key", key="Tab")
        assert b.page("document.activeElement.tagName") == "IFRAME"
    assert_send_blocked(b, b.tool("press_key", key=key))

    # The same recipient may submit ordinary text without another click.
    if closed:
        b.page("root.getElementById('message').value = 'Lyon'")
    else:
        b.page("frames[0].postMessage('clear', '*')")
        deadline = time.monotonic() + 3
        while "ready" not in b.page("window.events") and time.monotonic() < deadline:
            time.sleep(0.05)
    said = b.tool("press_key", key=key)
    assert "submitted" in b.page("window.events"), said


@pytest.mark.parametrize("newline", ["\n", "\r"], ids=["lf", "cr"])
def test_b12_newline_in_typed_text_checks_submission(devtools_browser, newline):
    b = devtools_browser
    open_guard_page(b, GUARDED_FORM + '<input id="city"><textarea id="notes"></textarea><button>Send</button></form>')
    said = b.tool("type_text", selector="#notes", text="Line 1\nLine 2")
    assert b.page("document.getElementById('notes').value") == "Line 1\nLine 2", said
    assert_send_blocked(b, b.tool("type_text", selector="#city", text="Lyon" + newline))


def test_newline_rechecks_each_field_after_typing(devtools_browser):
    b = devtools_browser
    open_guard_page(b, GUARDED_FORM + '<input id="city"><button>Send</button></form>')
    b.page("const msg = document.getElementById('message'); const initial = msg.value; msg.value = '';"
           "document.getElementById('city').oninput = () => { msg.value = initial }")
    assert_send_blocked(b, b.tool("type_text", fields=[{"selector": "#city", "text": "Lyon\n"}]))


def test_server_key_checks_closed_shadow_focus(browser):
    b = browser
    open_guard_page(b, '<div id="host"></div><script>'
                    'const root = document.getElementById("host").attachShadow({mode:"closed"});'
                    'root.innerHTML = `' + GUARDED_FORM + '<button>Send</button></form>`;'
                    'root.querySelector("button").focus()</script>')
    assert_send_blocked(b, b.tool("press_key", key=" "))


def test_press_enter_rechecks_focus_after_the_field_changes(devtools_browser):
    b = devtools_browser
    open_guard_page(b, '<input id="city"><div id="host"></div><script>'
                    'const root = document.getElementById("host").attachShadow({mode:"closed"});'
                    'root.innerHTML = `' + GUARDED_FORM + '<button>Send</button></form>`;'
                    'document.getElementById("city").onchange = () => root.querySelector("button").focus()</script>')
    assert_send_blocked(b, b.tool("type_text", selector="#city", text="Lyon", press_enter=True))
