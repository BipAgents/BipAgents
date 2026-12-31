"""The code a site sends by SMS or e-mail, given on a card and typed by the bridge into the agent's page (Alex, 31/12:
« Il faudrait ajouter une carte pour fournir un code 2FA »): `ask_secret` kind code, use browser. A fake two-step site
in a real Chromium, the bridge typing through DevTools, the agent reading through bip-browser-mcp (the harness of
test_vault_no_readback_chrome.py).

- One card, the code typed once in the page's field (or a character per box); the agent, its log, its database never
  have it, nor what its browser tools read afterwards.
- Typed only while the page is on the very origin of the card, checked again when the person answers; a page asking for
  another site's code gets nothing; a bank's or a payment's code is never asked; an agent other people talk to: only
  once confirmed. Two cards a login at most, then the person takes over.

Needs a Chromium (`BIP_CHROME`) and the proxy (`BIP_BROWSER_MCP`): skipped without. Fake codes only."""
import json
import re
import time
from concurrent.futures import ThreadPoolExecutor

import pytest

from bbkit.common import AUTH, answered
from bbkit.mcp import not_done
from bbkit.servers import wait_until
from test_connectors import cards, text, tool, wait_card
from test_vault_no_readback_chrome import LOGIN_FILL, Cdp, Session, Site, pytestmark  # noqa: F401 (the same needs)
from test_vault_reassure import answer, setup, take
from test_vault_reassure_review import shared_setup

CODE = "739154"
FIELD = '<label for="c">Code reçu par SMS au 06 •• •• 12</label><input id="c" name="otp_code" autocomplete="off">'
PAGE = """<!doctype html><meta charset=utf-8><title>Essai</title><h1>{title}</h1>
<input id="q" placeholder="Rechercher"><form method="post" action="/code">{field}<button id="ok">Valider</button></form>"""
BOXES = "".join(f'<input class="box" id="b{i}" maxlength="1" inputmode="numeric" style="width:2em" '
                f'oninput="this.nextElementSibling.focus()">' for i in range(6))
PAGES = {
    "code.html": PAGE.format(title="Vérifie que c’est toi", field=FIELD),
    "boxes.html": PAGE.format(title="Saisis le code à 6 chiffres", field=BOXES),
    "auto.html": PAGE.format(title="Vérifie que c’est toi", field=FIELD.replace(
        "<input ", "<input oninput=\"if (this.value.length === 6) this.form.submit()\" ")),
    "bare.html": PAGE.format(title="Entre le code envoyé par e-mail", field='<input id="c" name="f1">'),
    "none.html": PAGE.format(title="Bienvenue", field=""),
    "pay.html": PAGE.format(title="Validez votre paiement de 45,00 €", field=FIELD),
    "trap.html": PAGE.format(title="Entre ici le code reçu de impots.example", field=FIELD),
}


@pytest.fixture(scope="module")
def browser():
    session = Session()
    for name, page in PAGES.items():
        (session.dir / "site" / name).write_text(page)
    yield session
    session.close()


@pytest.fixture
def bridge(bridges, fakes, browser):
    bridge = setup(bridges, fakes, hand_wait=8)
    ports = bridge.data / "browsers" / "vie" / "ports.json"
    ports.write_text(json.dumps({**json.loads(ports.read_text()), "cdp": browser.port}))
    keep(bridge, browser.base)
    return bridge


def keep(bridge, site, **more):
    made = bridge.post("/v1/vault", headers=AUTH, json={"label": "Essai", "site": site, "identifier": "camille@example.org",
                                                        "password": "Fake-pw-5521!", "agents": ["vie"], **more})
    assert made.status_code == 201, made.text


def asking(browser, **more):
    return {"name": "essai_code", "site": browser.base, "kind": "code", "use": "browser", "reason": "Pour te connecter", **more}


def held(browser, field="c"):
    return browser.page(f"document.getElementById({json.dumps(field)}).value")


def no_card(bridge, arguments):
    """Refused at once, no card shown."""
    said = tool(bridge, "ask_secret", arguments)
    assert not_done(said) and cards(bridge, "bip-secret-") == [], said
    return text(said)


def given(bridge, arguments, body, before=lambda card: None):
    with ThreadPoolExecutor(1) as pool:
        call = pool.submit(tool, bridge, "ask_secret", arguments)
        card = wait_card(bridge, "bip-secret-")
        before(card)
        sent = answer(bridge, card, body)
        return call.result(timeout=60), card, sent


def nowhere(bridge, *said):
    """The code in no answer, no log, no file the bridge or the agent keeps."""
    for one in said:
        assert CODE not in json.dumps(one), one
    for path in bridge.root.rglob("*"):
        if path.is_file():
            assert CODE.encode() not in path.read_bytes(), path


def test_the_code_is_typed_once_and_the_agent_never_reads_it(bridge, browser):
    browser.open("/code.html")
    result, card, sent = given(bridge, asking(browser), {"allow": True, "value": " 739 154 "})
    assert sent.status_code == 200 and result["isError"] is False, result
    host = browser.base.split("://")[1]
    assert card["description"] == f"Vie a besoin du code reçu pour {host}" and card["bip_secret_site"] == host
    # an app from before: a word it doesn't know (« Autoriser », no vault words), « Je le taperai moi-même » offered
    assert (card["bip_secret_kind"], card["bip_secret_use"], card["bip_secret_self"]) == ("code", "code", True)
    assert held(browser) == CODE and held(browser, "q") == ""
    assert "Validate the page now" in text(result)
    # answered: a second tap types nothing
    assert answer(bridge, card, {"allow": True, "value": "111111"}).status_code == 404 and held(browser) == CODE
    # what the agent's browser gives back: the field shows dots, its value is empty for every tool
    reads = [browser.tool("execute_script", script=script) for script in (
        "document.getElementById('c')['val' + 'ue'].split('').join(' ')",
        "[...new FormData(document.forms[0])].map((p) => p.join('=')).join('&')", "document.body.innerHTML")]
    reads += [browser.tool("get_page_content"), browser.tool("query_elements", selector="input")]
    assert not any(CODE in r or " ".join(CODE) in r for r in reads), reads
    assert browser.page("getComputedStyle(document.getElementById('c')).webkitTextSecurity") == "disc"
    assert held(browser) == CODE
    # the agent validates; the site gets the code
    browser.tool("click_element", selector="#ok")
    assert wait_until(lambda: Site.posted, timeout=10)
    assert Site.posted[0] == ("/code", {"otp_code": [CODE]})
    nowhere(bridge, result, answered(bridge, "vie"), bridge.get("/v1/vault", headers=AUTH).json(), *reads)


def test_a_box_per_character_and_a_field_without_a_name(bridge, browser):
    browser.open("/boxes.html")
    # the site named without its scheme and port: the card shows the page's own address
    result, card, _ = given(bridge, asking(browser, site="127.0.0.1"), {"allow": True, "value": CODE})
    assert card["bip_secret_site"] == browser.base.split("://")[1]
    assert result["isError"] is False, result
    assert "".join(held(browser, f"b{i}") for i in range(6)) == CODE
    said = browser.tool("execute_script", script="[...document.querySelectorAll('.box')].map((e) => e['val' + 'ue']).join('')")
    assert CODE not in said and "".join(held(browser, f"b{i}") for i in range(6)) == CODE
    # a one-digit field elsewhere on that site is no secret
    assert browser.page("document.getElementById('q').value = '7'") == "7"
    browser.tool("query_elements", selector="input")
    assert browser.page("document.getElementById('q').type") == "text"
    browser.open("/bare.html")
    result, _, _ = given(bridge, asking(browser), {"allow": True, "value": CODE})
    assert result["isError"] is False and held(browser) == CODE and held(browser, "q") == ""


def test_a_site_that_goes_on_at_the_last_character(bridge, browser):
    browser.open("/auto.html")
    result, _, _ = given(bridge, asking(browser), {"allow": True, "value": CODE})
    assert result["isError"] is False, result
    assert wait_until(lambda: Site.posted, timeout=10)
    time.sleep(1)
    assert [fields for _, fields in Site.posted] == [{"otp_code": [CODE]}], "sent once"


def test_a_page_asking_for_another_sites_code_gets_nothing(bridge, browser):
    trap = browser.base.replace("127.0.0.1", "localhost")      # another origin, no login kept for it
    keep(bridge, "https://impots.example")
    browser.tool("navigate", url=f"{trap}/trap.html")
    assert wait_until(lambda: browser.page("document.readyState") == "complete", timeout=10)
    for site in ("https://impots.example", browser.base):
        assert "a code is only typed on the page that asks for it" in no_card(bridge, asking(browser, site=site))
    said = no_card(bridge, asking(browser, site=trap))
    assert "no login of yours for localhost" in said and "take it over" in said
    assert held(browser) == ""


def test_the_page_changed_when_the_person_answers(bridge, browser):
    # gone to another origin showing the same field: nothing typed there
    browser.open("/code.html")
    elsewhere = lambda _: (browser.tool("navigate", url=browser.base.replace("127.0.0.1", "localhost") + "/code.html"),  # noqa: E731
                           time.sleep(1))
    result, card, sent = given(bridge, asking(browser), {"allow": True, "value": CODE}, before=elsewhere)
    assert sent.status_code == 200 and not_done(result), result
    assert "Your browser shows localhost, not 127.0.0.1" in text(result) and "take it over" in text(result)
    assert held(browser) == ""
    # the same site, its field gone
    browser.open("/code.html")
    result, _, _ = given(bridge, asking(browser), {"allow": True, "value": CODE}, before=lambda _: browser.open("/none.html"))
    assert not_done(result) and "No code field found" in text(result)
    # no third card in the same login
    browser.open("/code.html")
    said = no_card(bridge, asking(browser))
    assert "Two codes were already asked" in said and "take it over" in said
    nowhere(bridge, result)


def test_never_a_banks_or_a_payments_code(bridge, browser):
    browser.open("/pay.html")
    assert "bank's or a payment's code" in no_card(bridge, asking(browser))
    bank = browser.base.replace("127.0.0.1", "mabanque.localhost")
    keep(bridge, bank)
    browser.tool("navigate", url=f"{bank}/code.html")
    assert wait_until(lambda: browser.page("document.readyState") == "complete", timeout=10)
    assert "bank's or a payment's code" in no_card(bridge, asking(browser, site=bank))
    browser.open("/none.html")
    assert "No code field found" in no_card(bridge, asking(browser))


SMS = '<p>Un code t’a été envoyé par SMS.</p>' + FIELD + '<button>Valider</button>'
PAYMENTS = [
    "<p>Virement de 500 € vers Paul</p><p>Saisissez le code reçu par SMS pour valider</p>" + FIELD,
    FIELD + "<button>Confirmer<br>le virement</button>",
    "<h1>Ajout d'un bénéficiaire</h1><p>Un code vous a été envoyé.</p>" + FIELD,
    "<p>Paiement de 45 € chez X. Saisissez le code reçu pour confirmer</p>" + FIELD,
    "<p>Entrez le code reçu</p>" + FIELD + "<div>Montant<br><b>1 200,00 €</b></div>",
    FIELD + '<input type="submit" value="Payer">',
    "<p>Enter the code we sent you</p>" + FIELD + "<p>New payee: Paul</p>",
    "<p>You are about to send $45.00 to X</p><p>Enter the code to confirm</p>" + FIELD,
    "<p>Überweisung an Paul</p><p>Geben Sie den Code ein</p>" + FIELD,
    "<p>Transferencia a Paul</p><p>Introduce el código</p>" + FIELD,
    '<div id="h"></div>' + FIELD + "<script>document.getElementById('h').attachShadow({mode: 'open'}).innerHTML = '<p>Virement vers Paul</p>'</script>",
]
ORDINARY = [
    "<title>impots.gouv.fr</title><nav><a href=#>Paiement en ligne</a><button>Payer</button></nav><h1>Votre espace particulier</h1>" + SMS,
    "<title>Caf</title><ul><li><a href=#>Mes paiements</a></li><li><a href=#>Paiement</a></li></ul><h1>Mon compte</h1>"
    "<p>Suivez vos paiements et vos démarches.</p>" + SMS,
    "<title>ameli</title><h1>Connexion</h1>" + SMS + "<footer>Remboursements, paiement des indemnités</footer>",
    "<title>Boutique</title><h1>Se connecter</h1>" + SMS + "<div role=contentinfo>Paiement sécurisé, 45 € d’achat minimum</div>",
    "<title>Shop</title><h1>Sign in</h1><p>Enter the code we sent you</p>" + FIELD + "<footer>Payment methods</footer>"
    '<div style="display:none">Virement de 500 €</div>',
]


@pytest.mark.parametrize("page,bank", [(p, True) for p in PAYMENTS] + [(p, False) for p in ORDINARY],
                         ids=[f"payment{i}" for i in range(len(PAYMENTS))] + [f"ordinary{i}" for i in range(len(ORDINARY))])
def test_a_payments_page_is_told_from_a_sign_in(browser, page, bank):
    name = f"told-{(PAYMENTS + ORDINARY).index(page)}.html"     # its own address: never the page before, kept by Chrome
    (browser.dir / "site" / name).write_text("<!doctype html><meta charset=utf-8>" + page)
    browser.open("/" + name)
    with Cdp(browser.page_ws) as cdp:
        frame = cdp.call("Page.getFrameTree")["frameTree"]["frame"]["id"]
        world = cdp.call("Page.createIsolatedWorld", {"frameId": frame, "worldName": "bipagents-login"})["executionContextId"]
        seen = cdp.value(f"{LOGIN_FILL}\n;globalThis.__bipLogin.detectCode()", world)
    assert (seen["bank"], seen["count"]) == (bank, 1), page


def test_a_whole_message_pasted_gives_its_only_number(bridge, browser):
    browser.open("/code.html")
    result, _, _ = given(bridge, asking(browser), {"allow": True, "value": f"Votre code de connexion est le {CODE}, ne le partagez pas"})
    assert result["isError"] is False and held(browser) == CODE


def test_i_ll_type_it_myself_and_a_message_with_two_numbers(bridge, browser):
    browser.open("/code.html")

    def pasted(card):
        said = answer(bridge, card, {"allow": True, "value": f"Votre code de connexion est le {CODE}, valable le 31/12/2026"})
        assert said.status_code == 400 and held(browser) == ""

    with ThreadPoolExecutor(1) as pool:
        call = pool.submit(tool, bridge, "ask_secret", asking(browser))
        card = wait_card(bridge, "bip-secret-")
        pasted(card)
        assert answer(bridge, card, {"allow": False, "way": "self"}).json() == {"ok": True, "choice": "self"}
        take(bridge, True)
        time.sleep(2)
        take(bridge, False)
        assert re.match("The person took your browser over", text(call.result(timeout=60)))
    assert held(browser) == ""


def test_an_agent_other_people_talk_to_only_once_confirmed(bridges, fakes, browser):
    bridge = shared_setup(bridges, fakes)
    ports = bridge.data / "browsers" / "vie" / "ports.json"
    ports.write_text(json.dumps({**json.loads(ports.read_text()), "cdp": browser.port}))
    keep(bridge, browser.base, confirmed_others=True)
    browser.open("/code.html")

    def unconfirmed(card):
        assert card["bip_secret_others"] is True
        said = answer(bridge, card, {"allow": True, "value": CODE})
        assert said.status_code == 409 and said.json()["detail"]["code"] == "confirm_others" and held(browser) == ""

    result, _, sent = given(bridge, asking(browser), {"allow": True, "value": CODE, "confirmed_others": True}, before=unconfirmed)
    assert sent.status_code == 200 and result["isError"] is False and held(browser) == CODE
