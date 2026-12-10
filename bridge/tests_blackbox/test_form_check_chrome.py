"""The quick check of what a form sends (owner 09/12/2026: no card for any site; bridge-rs send_check.rs,
browser_mcp.rs `SEND_JS` `sendHost`), against real pages in a real Chromium behind bip-browser-mcp: a form sent to
another site goes through with no card, by a click on its button and by Enter in its field; the same form carrying an
API key the agent typed is not sent, and the agent reads the sentence it tells its person.

Needs a Chromium (`BIP_CHROME`) and the proxy (`BIP_BROWSER_MCP`): skipped without (test_signup_guard_chrome.py)."""
import base64
import hashlib
import json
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


@pytest.fixture()
def browser(monkeypatch):
    monkeypatch.setattr(guard, "FIXTURES", STAND_IN)
    session = Session()
    site = session.dir / "site"
    port = session.site.server_address[1]
    (site / "order.html").write_text(FORM.replace("{port}", str(port)))
    (site / "sent.html").write_text("<!doctype html><title>Merci</title><p>Commande reçue")
    (site / "ids.html").write_text(IDS.replace("{port}", str(port)))
    # the person's own details (contact_sites.rs): a sign-up outside a purchase, and a shop's checkout
    (site / "signup.html").write_text(FORM.replace("{port}", str(port)))
    (site / "checkout.html").write_text(FORM.replace("{port}", str(port)))
    (site / "product.html").write_text('<!doctype html><meta charset="utf-8"><title>Carte cadeau</title>'
                                       '<h1>Carte cadeau 30 €</h1><button id="add" type="button">Ajouter au panier</button>')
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
    assert "Not" not in said, said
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


def test_the_persons_own_details_to_a_new_site_wait_for_their_card(browser):
    """Owner 10/12 (« Une carte »): the person's own e-mail or address typed into a site that never had them is not
    typed; the agent is told to ask their card (vault_give_contact_details). Someone else's details are typed. Once the
    site was given, typed."""
    own_details(browser)
    browser.tool("navigate", url=f"{browser.base}/signup.html")
    said = browser.tool("type_text", selector="#name", text="camille@example.org")
    assert said.startswith("Not typed: your person's own contact details (email) go to 127.0.0.1"), said
    assert "vault_give_contact_details" in said and "Donner tes coordonnées à 127.0.0.1 ?" in said, said
    assert browser.page("document.getElementById('name').value") == ""
    said = browser.tool("type_text", selector="#message", text="Livrer au 1, rue de l'Essai, 00100 Testville")
    assert said.startswith("Not typed: your person's own contact details (address)"), said
    said = browser.tool("type_text", selector="#name", text="sam@example.org")   # not the person's: typed
    assert "Not typed" not in said, said
    assert browser.page("document.getElementById('name').value") == "sam@example.org"
    own_details(browser, given=["127.0.0.1"])   # their « Oui » on the card
    said = browser.tool("type_text", selector="#message", text="camille@example.org")
    assert "Not typed" not in said, said
    assert browser.page("document.getElementById('message').value") == "camille@example.org"
    assert not (browser.dir / "contact-given.json").exists()


def test_inside_a_purchase_under_way_the_persons_details_go_with_no_card_noted_for_the_payment_card(browser):
    """Owner 10/12, second review: a « checkout » address alone is no purchase (its card asks); once the agent's browser
    clicked a cart or buy button on that site (« Ajouter au panier »), the purchase is under way: the person's own
    details are typed with no card of their own, the browser noting the site and what went there for the one line of
    the payment card (card_pay.rs)."""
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
