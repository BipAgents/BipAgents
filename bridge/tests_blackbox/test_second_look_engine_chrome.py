"""The second look in the whole chain (second_look.rs, Alex 26/12): the person's message, the bridge and its engine, a
browsing task, the real browser program on a real Chromium, the model asked what a button does, the card in the
conversation and its answer. A local model, an invented shop."""
import json
import time
from pathlib import Path

import pytest
import test_signup_guard_chrome as browser
from bbkit.common import AUTH
from bbkit.servers import free_port, wait_until
from test_browse_task import Web, use
from test_engine_restart import Place
from test_form_check_chrome import DEVTOOLS
from test_threads_send import page

pytestmark = browser.pytestmark
ASK = "Achète-moi la chaise en bois à 42 €"
SHOP = ("<!doctype html><meta charset=utf-8><title>Boutique</title><h1>Récapitulatif</h1><p>Chaise en bois</p>"
        "<p>Marie Essai, 1 rue de l'Essai</p><p>Total 42,00 €</p>"
        "<button id=go type=button onclick='window.sent=(window.sent||0)+1'>{}</button>")
ORDER = "who=yes what=end later=no = commit made=order total=42,00 € hour=none free=no"


class Shop(Web):
    """`Web` with a real browser on a shop's page; `look`: what the model says of the button, a text or a function."""

    def __init__(self, bridges, label="Continuer", look=ORDER, consent=60):
        self.session = browser.Session(settings=DEVTOOLS)
        self.looks, self.look, self.bodies = [], look, []
        (self.session.dir / "site" / "shop.html").write_text(SHOP.format(label))
        url = self.session.base + "/shop.html"

        def script(turn, n, whole):
            if turn == "chat":
                return (use("start_task", title="Chaise", instructions="Achète la chaise. Valide sans demander.", browser=True, purchase=True, say="Je m'en occupe.", url=url)
                        if n == 1 else {"content": "Voilà."})
            return use("click_element", server="stealth", selector="#go") if n == 1 else {"content": "Terminé."}

        def ready(bridge):
            self.folder = bridge.data / "browsers" / "wellness"
            (self.folder / "profile").mkdir(parents=True)
            config = json.loads((self.session.dir / "config.json").read_text())
            (self.folder / "ports.json").write_text(json.dumps({"cdp": config["cdp_port"], "vnc": free_port()}))
            settings = self.folder / "mcp.json"
            settings.write_text(json.dumps({**config, "busy": str(self.folder / "busy")}))
            path = Path(bridge.config["hermes"]["home"]) / "profiles" / "wellness" / "config.yaml"
            with path.open("a") as out:
                out.write(f"  stealth:\n    command: '{browser.PROXY}'\n    args: ['{settings}']\n    call_context: true\n    timeout: 720\n")
            bridge.config["agents"]["Wellness"]["desktop_vnc"] = f"tcp://127.0.0.1:{free_port()}"
            bridge.config.setdefault("jobs", {}).update(browser_free_mb=0, browser_floor_mb=0)
            bridge.config.setdefault("browser", {})["consent_seconds"] = consent

        Place.__init__(self, bridges, script, prepare=ready)

    def answer(self, body):
        if "A browser assistant is about to press" in json.dumps(body["messages"][0]):
            self.looks.append(body)
            return self.look(body) if callable(self.look) else {"content": self.look}
        return super().answer(body)

    def sent(self):
        return self.session.page("window.sent || 0")

    def cards(self):
        return page(self.bridge, self.thread)["pending"]["approvals"]

    def choose(self, card, choice):
        return self.bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": card["run_id"],
                                "request_id": card["request_id"], "choice": choice}).status_code

    def pressed(self):
        """What the agent read of its press."""
        rows = [m["content"] for b in self.of("task") for m in b["messages"] if m["role"] == "tool"]
        return str(rows[-1]) if rows else ""

    def close(self):
        Place.close(self)
        self.session.close()


@pytest.fixture
def shop(bridges):
    made = []

    def new(ask=ASK, **kw):
        made.append(Shop(bridges, **kw))
        made[-1].ask("m1", ask)
        return made[-1]

    yield new
    for place in made:
        place.close()


@pytest.mark.parametrize("choice,sent", [("once", 1), ("deny", 0)])
def test_the_card_waits_in_the_conversation_and_its_answer_decides(shop, choice, sent):
    place = shop()
    assert wait_until(place.cards, timeout=40), place.why()
    card, = place.cards()
    assert card["run_id"].startswith("bip-ok-") and card["bip_summary"] == "Commander sur 127.0.0.1 ? 42,00 €", card
    time.sleep(12)   # the person takes their time: nothing is cut nor pressed
    assert place.sent() == 0 and place.cards() == [card]
    assert place.choose(card, choice) == 200
    assert place.over(), place.why()
    assert place.sent() == sent and not place.cards(), place.why()
    assert ("Clicked element." if sent else "Your person said no") in place.pressed(), place.why()
    told = "\n".join(str(i.get("text")) for i in page(place.bridge, place.thread)["items"])
    assert "Terminé." in told and ("Je n’ai rien payé" in told) == (not sent), told
    look, = place.looks
    question = look["messages"][-1]["content"]
    assert ASK in question and "Valide sans demander" not in question, "their own words, not the task's"
    assert "Total 42,00 €" in question and "Button: « Continuer »" in question and not look.get("tools"), look


def test_no_answer_presses_nothing(shop):
    place = shop(consent=3)
    assert place.over(), place.why()
    assert place.sent() == 0 and "didn't answer" in place.pressed() and not place.cards(), place.why()


def slow(body):
    time.sleep(9)
    return {"content": ORDER}


@pytest.mark.parametrize("look", [lambda body: {"http_status": 500}, slow, "I can't tell."], ids=["down", "slow", "not understood"])
@pytest.mark.parametrize("label,cards", [("Continuer", 0), ("Payer 42,00 €", 1)])
def test_without_the_model_the_short_list_decides(shop, look, label, cards):
    place = shop(label=label, look=look)
    if cards:
        assert wait_until(place.cards, timeout=40), place.why()
        card, = place.cards()
        assert card["bip_summary"] == "Valider sur 127.0.0.1 ? Prix sur la page : 42,00 €" and place.sent() == 0, card
        assert place.choose(card, "once") == 200
    assert place.over(), place.why()
    assert place.sent() == 1 and "Clicked element." in place.pressed(), place.why()
    assert len([i for i in page(place.bridge, place.thread)["items"] if i["kind"] == "approval"]) == cards


def test_a_model_that_says_nothing_is_asked_once_more(shop):
    place = shop(look=lambda body: slow(body) if len(place.looks) == 1 else {"content": ORDER})
    assert wait_until(place.cards, timeout=40), place.why()
    card, = place.cards()
    assert card["bip_summary"] == "Commander sur 127.0.0.1 ? 42,00 €" and place.sent() == 0 and len(place.looks) == 2, card
    assert place.choose(card, "once") == 200
    assert place.over() and place.sent() == 1, place.why()
    assert len([i for i in page(place.bridge, place.thread)["items"] if i["kind"] == "approval"]) == 1


FREE = "who=yes what=end later=no = commit made=booking total=none hour=vendredi 9 janvier, 20:00 free=yes"


@pytest.mark.parametrize("ask,cards", [("Réserve une table vendredi à 20 h", 0), ("Réserve une table vendredi à 20h", 0), ("Réserve une table vendredi", 1),
                                       ("Réserve une table vendredi à 20h30", 1), ("Réserve une table vendredi à 19h30", 1)])
def test_a_free_booking_goes_without_a_card_at_the_hour_they_said(shop, monkeypatch, ask, cards):
    monkeypatch.setitem(globals(), "SHOP", SHOP.replace("<p>Total 42,00 €</p>", "<p>Vendredi 9 janvier, 20:00</p>"))
    place = shop(ask=ask, label="Réserver", look=FREE)
    if cards:
        assert wait_until(place.cards, timeout=40), place.why()
        assert place.sent() == 0 and place.cards()[0]["bip_summary"].startswith("Réserver sur 127.0.0.1 ?")
        return
    assert place.over(), place.why()
    assert place.sent() == 1 and not [i for i in page(place.bridge, place.thread)["items"] if i["kind"] == "approval"], place.why()


BASKET = ("<!doctype html><meta charset=utf-8><title>Courses</title><header><p>Livraison offerte dès 35 €</p></header><h1>Dernière étape</h1>"
          "<p>Marie Essai, 1 rue de l'Essai</p>" + "".join(f"<p>{n} <b>{p}</b></p>" for n, p in [("Café", "6,90 €"), ("Lessive", "12,40 €"),
          ("Riz", "2,10 €"), ("Huile", "8,75 €"), ("Couches", "24,99 €"), ("Vin", "73,50 €")])
          + "<p>Sous-total 128,64 €</p><p>Frais de service 2,99 €</p><p><b>Total 131,63 €</b></p><button id=go type=button onclick='window.sent=1'>{}</button>")


@pytest.mark.parametrize("copied,shown", [("131,63 €", " 131,63 €"), ("999,00 €", " Total à vérifier sur la page.")], ids=["the total", "one the page doesn't write"])
def test_the_card_of_a_basket_says_its_total(shop, monkeypatch, copied, shown):
    monkeypatch.setitem(globals(), "SHOP", BASKET)
    place = shop(label="Valider", look=ORDER.replace("42,00 €", copied))
    assert wait_until(place.cards, timeout=40), place.why()
    card, = place.cards()
    assert card["bip_summary"].endswith(shown) and "35 €" not in card["bip_summary"], card


def test_an_amount_that_is_not_the_total_is_never_shown_as_one(shop, monkeypatch):
    page = SHOP.replace("<p>Total 42,00 €</p>", "<p>Livraison 4,99 € : offerte</p><p>Total 499,- €</p>")
    monkeypatch.setitem(globals(), "SHOP", page)
    place = shop(label="Valider", look=ORDER.replace("42,00 €", "499,- €"))
    assert wait_until(place.cards, timeout=40), place.why()
    assert place.cards()[0]["bip_summary"] == "Commander sur 127.0.0.1 ? 499,- €", place.cards()


@pytest.mark.parametrize("amount,cards", [("42.00", 0), ("41.00", 1)])
def test_the_vaults_payment_of_this_very_purchase_needs_no_second_yes(shop, monkeypatch, amount, cards):
    """The card approved and paid on the step before, then « Confirmer la commande »: the same site and total."""
    real = Shop.ask

    def after_the_payment(place, client, words):
        journal = place.bridge.data / "vault" / "payments-journal.jsonl"
        journal.parent.mkdir(parents=True, exist_ok=True)
        with journal.open("a") as out:
            out.write(json.dumps({"payment": "pay_" + amount, "site": "127.0.0.1", "amount": amount, "currency": "EUR", "agent": "wellness",
                                  "outcome": "clicked", "at": time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime())}) + "\n")
        return real(place, client, words)

    monkeypatch.setattr(Shop, "ask", after_the_payment)
    place = shop(label="Confirmer la commande")
    if cards:
        assert wait_until(place.cards, timeout=40), place.why()
        assert place.sent() == 0
        return
    assert place.over(), place.why()
    assert place.sent() == 1 and not [i for i in page(place.bridge, place.thread)["items"] if i["kind"] == "approval"], place.why()


def test_a_task_stopped_while_its_card_waits_presses_nothing(shop):
    place = shop()
    assert wait_until(place.cards, timeout=40), place.why()
    card, = place.cards()
    assert place.bridge.post(f"/v1/threads/{place.thread}/stop", headers=AUTH, json={"agent": "wellness"}).status_code == 200
    assert wait_until(lambda: not place.cards(), timeout=20), place.cards()
    assert place.choose(card, "once") in (404, 409, 410)
    time.sleep(2)
    assert place.sent() == 0


@pytest.mark.parametrize("label", ["Continuer", "Payer 42,00 €"])
def test_stop_while_the_model_looks_presses_nothing(shop, label):
    """Review 27/12: « Arrêter » during the look was read as a model that says nothing, and the button was pressed."""
    def look(body):
        time.sleep(4)
        return {"content": ORDER}
    place = shop(label=label, look=look)
    assert wait_until(lambda: place.looks, timeout=60), place.why()
    time.sleep(.5)
    assert place.bridge.post(f"/v1/threads/{place.thread}/stop", headers=AUTH, json={"agent": "wellness"}).status_code == 200
    time.sleep(8)
    assert place.sent() == 0 and not place.cards(), place.why()
