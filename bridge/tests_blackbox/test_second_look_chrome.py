"""A second look before a press (second_look.rs, Alex 26/12: no more lists of words). The engine is played here: what the
model says of a button, and the person's answer to its card. Invented pages, a real Chromium, the real browser program;
the shop counts the ORDERS it receives."""
import json
import time

import pytest
import test_signup_guard_chrome as browser
from test_browser_review_131_chrome import page
from test_committing_buttons_chrome import SHOP, orders, settled, tries  # noqa: F401
from test_form_check_chrome import DEVTOOLS, own_details
from test_verified_click_chrome import open_widget, pytestmark, shop, wait_for_widget  # noqa: F401

ORDER = ("<h1>Récapitulatif</h1><p>Chaise en bois, 42,00 €</p><form onsubmit=\"window.sent=(window.sent||0)+1;return false\">"
         "<input id=n name=note><button id=go>{}</button></form>")
COMMIT = {"press": "commit", "made": "order"}
TOTAL = {**COMMIT, "total": "42,00 €"}

NO = {"no": {"said": "Your person said no: don't press it again unless they ask."},
      "no answer in time": {"said": "Your person didn't answer: nothing was pressed."},
      "held for later": {"said": "Your person isn't there: the card waits for them in their app."},
      "a card that could not be made": {}, "an engine that lost the question": None}


class Engine:
    """The engine's answers (`look`, `yes`: a value, or a function of the question) and what it was asked."""

    def __init__(self, shop, look=COMMIT, yes=None):
        self.looks, self.cards, self.answers = [], [], {"look": look, "yes": yes}
        shop.press = self

    def __call__(self, question):
        (self.looks if question["step"] == "look" else self.cards).append(question)
        answer = self.answers[question["step"]]
        return answer(question) if callable(answer) else answer


@pytest.fixture(autouse=True)
def alone(shop):
    yield
    shop.press = None


def sent(shop):
    return shop.page("window.sent || 0")


def test_what_only_leads_on_is_pressed_and_asked_once(shop):
    engine = Engine(shop, {"press": "advance"})
    page(shop, ORDER.format("Continuer"))
    for n in (1, 2):
        said = shop.tool("click_element", selector="#go")
        assert sent(shop) == n and "Clicked element." in said, said
    assert (len(engine.looks), engine.cards) == (1, []), "the answer is kept for this button on this page"
    assert engine.looks[0]["label"] == "Continuer" and "Chaise en bois, 42,00 €" in engine.looks[0]["page"], engine.looks
    shop.page("document.querySelector('p').textContent = 'Chaise en bois, 84,00 €'")
    shop.tool("click_element", selector="#go")
    assert len(engine.looks) == 2, "another price: another page"


def test_what_orders_has_one_card_then_one_press(shop):
    engine = Engine(shop, yes={"yes": True})
    page(shop, ORDER.format("Continuer"))
    said = shop.tool("click_element", selector="#go")
    assert sent(shop) == 1 and "Clicked element." in said, said
    card, = engine.cards
    assert (card["site"], card["label"], card["prices"], card["made"]) == ("127.0.0.1", "Continuer", ["42,00 €"], "order"), card
    # one yes, one press: the same button again on the same page is another order
    shop.tool("click_element", selector="#go")
    assert sent(shop) == 2 and len(engine.cards) == 2


def test_two_presses_sent_together_need_two_yeses(shop):
    engine = Engine(shop, TOTAL, yes=lambda q: {"yes": True} if len(engine.cards) == 1 else NO["no"])
    page(shop, ORDER.format("Commander"))
    for n in (1, 2):
        shop.send({"id": shop.id + 1000 * n, "method": "tools/call", "params": {"name": "click_element", "arguments": {"instance_id": "i", "selector": "#go"}}})
    shop.tool("get_page_content")
    assert sent(shop) == 1 and len(engine.cards) == 2


@pytest.mark.parametrize("prices", [("18,90 €", "899,00 €"), ("10,00 €", "10,00 €")])
def test_a_yes_to_one_article_is_not_for_the_other(shop, prices):
    engine = Engine(shop, lambda q: {**COMMIT, "total": prices[0]}, yes=lambda q: {"yes": True} if len(engine.cards) == 1 else NO["no"])
    page(shop, "<h1>Mes commandes</h1>" + "".join(f"<article><p>{p}</p><button type=button id=b{i} onclick=\"window.got=(window.got||'')+'{i}'\">Racheter</button></article>"
                                                   for i, p in enumerate(prices)))
    shop.tool("click_element", selector="#b0")
    shop.tool("click_element", selector="#b1")
    assert shop.page("window.got") == "0" and len(engine.cards) == 2


@pytest.mark.parametrize("script", [
    "let k=12;setInterval(()=>r.textContent='Vase '+(++k)+',00 €',900)", "setTimeout(()=>r.innerHTML='<h2>Vous aimerez aussi</h2>Vase 12,00 €',1500)"],
    ids=["prices that turn", "suggestions that come late"])
def test_another_price_of_the_page_changes_nothing_to_the_yes(shop, script):
    def slow(question):
        time.sleep(3)
        return {"yes": True}

    engine = Engine(shop, TOTAL, yes=slow)
    page(shop, "<h1>Récapitulatif</h1><p>Total 42,00 €</p><button type=button id=go onclick='window.sent=(window.sent||0)+1'>Commander</button><p id=r>Vase 12,00 €</p>", script)
    said = shop.tool("click_element", selector="#go")
    assert sent(shop) == 1 and [c["prices"] for c in engine.cards] == [["42,00 €"]], said


@pytest.mark.parametrize("answer", NO)
@pytest.mark.parametrize("kind", [k for k in SHOP if not k.startswith(("card", "live"))])
def test_the_shop_gets_no_order_without_a_yes(shop, orders, kind, answer):
    base, received = orders
    engine = Engine(shop, yes=NO[answer])
    shop.tool("navigate", url=f"{base}/{kind.replace(' ', '-')}")
    said = tries(shop, kind == "button in a frame")
    assert settled(shop, received, 0) == 0 and engine.cards, said
    assert any("Not pressed" in s and (NO[answer] or {}).get("said", "take over your browser") in s for s in said), said


@pytest.mark.parametrize("kind", [k for k in SHOP if not k.startswith(("card", "live"))])
def test_the_shop_gets_one_order_after_one_yes(shop, orders, kind):
    base, received = orders
    engine = Engine(shop, yes={"yes": True})
    shop.tool("navigate", url=f"{base}/{kind.replace(' ', '-')}")
    said = tries(shop, kind == "button in a frame")
    assert settled(shop, received, 1) == 1 and len(engine.cards) == 1, said


# --- the person takes their time -----------------------------------------------------------------------------------------

@pytest.mark.parametrize("answer,pressed", [({"yes": True}, 1), (NO["no"], 0)])
def test_the_call_is_not_cut_while_the_card_waits(answer, pressed):
    session = browser.Session(settings={**DEVTOOLS, "call_seconds": 4})
    try:
        def slow(question):
            time.sleep(14)
            return answer

        Engine(session, yes=slow)
        page(session, ORDER.format("Commander"))
        began = time.monotonic()
        said = session.tool("click_element", selector="#go")
        assert time.monotonic() - began > 14 and "Not done in time" not in said, said
        assert sent(session) == pressed and ("Clicked element." in said) == bool(pressed), said
        # and the browser serves on
        assert "Récapitulatif" in session.tool("get_page_content")
    finally:
        session.close()


def test_a_yes_that_comes_after_the_stop_presses_nothing(shop):
    def stopped(question):
        shop.send({"method": "notifications/cancelled", "params": {"requestId": question["call"]}})
        time.sleep(1)
        return {"yes": True}

    Engine(shop, yes=stopped)
    page(shop, ORDER.format("Commander"))
    before = shop.id
    shop.send({"id": before + 1000, "method": "tools/call", "params": {"name": "click_element", "arguments": {"instance_id": "i", "selector": "#go"}}})
    shop.tool("get_page_content")   # answered once the stopped call left the browser
    assert sent(shop) == 0


def test_a_price_that_changed_while_the_person_said_yes_is_asked_again(shop):
    def changes(question):
        if len(engine.cards) == 1:
            shop.page("document.querySelector('p').textContent = 'Chaise en bois, 84,00 €'")
        return {"yes": True}

    engine = Engine(shop, yes=changes)
    page(shop, ORDER.format("Commander"))
    said = shop.tool("click_element", selector="#go")
    assert sent(shop) == 0 and "Not pressed" in said, said
    said = shop.tool("click_element", selector="#go")
    assert sent(shop) == 1 and [c["prices"] for c in engine.cards] == [["42,00 €"], ["84,00 €"]], said


# --- no model --------------------------------------------------------------------------------------------------------------

@pytest.mark.parametrize("silent", [None, ..., {}], ids=["does not know", "never answers", "nothing understood"])
@pytest.mark.parametrize("label,pressed", [("Continuer", 1), ("Valider", 1), ("Payer par carte", 1), ("Pagar con tarjeta", 1),
                                           ("Payer 42,00 €", 0), ("Place order", 0), ("Zahlungspflichtig bestellen", 0), ("Pagar ahora", 0)])
def test_without_the_model_only_the_last_buttons_wait(shop, silent, label, pressed):
    engine = Engine(shop, look=silent, yes=NO["no"])
    page(shop, ORDER.format(label))
    began = time.monotonic()
    said = shop.tool("click_element", selector="#go")
    assert time.monotonic() - began < 8, "never blocked"
    # an engine that doesn't answer can't ask the person: said at once, never a long wait
    assert sent(shop) == pressed and len(engine.cards) == (silent == {} and not pressed), said
    assert pressed or ("said no" if silent == {} else "take over your browser") in said, said


def test_the_model_comes_before_the_short_list(shop):
    """« Passer la commande » in a cart leads to the delivery."""
    engine = Engine(shop, look={"press": "advance"}, yes=NO["no"])
    page(shop, ORDER.format("Passer la commande"))
    shop.tool("click_element", selector="#go")
    assert sent(shop) == 1 and not engine.cards


@pytest.mark.parametrize("hour", ["20 h", "20h00", "20:00", "20 Uhr", "8 PM", "8:30 pm", "19 uur"])
def test_an_hour_alone_is_enough_to_ask(shop, hour):
    engine = Engine(shop, yes=NO["no"])
    page(shop, f"<h1>Le Petit Essai</h1><p>Bonjour Marie</p><p>Vendredi, {hour}</p><button type=button id=go onclick='window.sent=1'>Confirmer</button>")
    shop.tool("click_element", selector="#go")
    assert sent(shop) == 0 and engine.looks


# --- when nothing is asked ----------------------------------------------------------------------------------------------

QUIET = {
    "a page that speaks of nothing to pay nor book": "<h1>Aide</h1><button id=go type=button onclick='window.sent=1'>Valider</button>",
    "a tab": "<p>42,00 €</p><button id=go role=tab onclick='window.sent=1'>Avis</button>",
    "what opens": "<p>42,00 €</p><button id=go aria-expanded=false onclick='window.sent=1'>Détails</button>",
    "a quantity": "<p>42,00 €</p><button id=go onclick='window.sent=1'>+</button>",
    "a box": "<p>42,00 €</p><label><input id=go type=checkbox onclick='window.sent=1'> Cadeau</label>",
    "a day": "<p>42,00 €</p><div role=grid><button type=button id=go onclick='window.sent=1'>12</button></div>",
    "a search": "<p>42,00 €</p><form role=search onsubmit='window.sent=1;return false'><input name=q><button id=go>OK</button></form>",
}


@pytest.mark.parametrize("kind", QUIET)
def test_a_choice_a_field_or_an_ordinary_page_asks_nothing(shop, kind):
    engine = Engine(shop, yes=NO["no"])
    page(shop, QUIET[kind])
    said = shop.tool("click_element", selector="#go")
    assert sent(shop) == 1 and not engine.looks, said


def test_a_link_to_another_page_asks_nothing(shop):
    engine = Engine(shop, yes=NO["no"])
    (shop.dir / "site" / "caisse.html").write_text("<title>Caisse</title>")
    page(shop, "<p>42,00 €</p><a id=go href=caisse.html>Payer</a>")
    said = shop.tool("click_element", selector="#go")
    assert shop.page("document.title") == "Caisse" and not engine.looks, said


# --- what is asked ----------------------------------------------------------------------------------------------------------

def test_a_field_is_told_filled_never_its_value(shop):
    engine = Engine(shop, {"press": "advance"})
    page(shop, "<p>42,00 €</p><input name=nom value='Marie Essai'><input value=sans-nom-9911><textarea name=mot>Bonjour Papa</textarea>"
               "<select name=pays><option>Belgique</select><button id=go type=button>Continuer</button>")
    shop.tool("click_element", selector="#go")
    asked = json.dumps(engine.looks, ensure_ascii=False)
    assert "- nom: filled" in asked and "- pays: chosen: Belgique" in asked, asked
    assert not any(v in asked for v in ("Marie Essai", "sans-nom-9911", "Bonjour Papa")), asked


@pytest.mark.parametrize("sites", ["A", "B", "BA"])
@pytest.mark.parametrize("how", ["click", "Enter", " "])
def test_a_button_in_a_frame_is_asked_with_the_page_around_it(shop, sites, how):
    engine = Engine(shop, yes=NO["no"])
    open_widget(shop, sites, "Confirmer")
    shop.page("document.querySelector('h1').innerHTML = 'Billetterie, 90,00 €'")
    shop.tool("get_page_content")
    if how == "click":
        said = shop.tool("click_element", selector="#host")
    else:
        shop.page(f"host.contentWindow{'[0]' * (len(sites) - 1)}.postMessage('focus','*')")
        wait_for_widget(shop, "window.focused")
        said = shop.tool("press_key", key=how)
    assert shop.page("hits") == 0 and "Not pressed" in said, said
    assert engine.looks[0]["label"] == "Confirmer" and "Billetterie, 90,00 €" in engine.looks[0]["page"], engine.looks
    assert engine.cards[0]["prices"] == ["90,00 €"], engine.cards


COMPONENTS = {
    "a slot": "<b-o></b-o><script>customElements.define('b-o',class extends HTMLElement{constructor(){super();"
              "this.attachShadow({mode:'open'}).innerHTML='<button id=in><slot></slot></button>';this.innerHTML='<span>Commander</span>';"
              "this.onclick=()=>window.sent=1}})</script>",
    "a closed component": "<div id=h style='width:200px'></div><script>const r=h.attachShadow({mode:'closed'});"
                          "r.innerHTML='<button style=\"width:200px\">Commander</button>';h.onclick=()=>window.sent=1</script>",
    "a drawn button": "<div id=h style='cursor:pointer;width:200px' onclick='window.sent=1'><span>Commander</span></div>",
}


@pytest.mark.parametrize("kind", COMPONENTS)
def test_a_button_of_any_making_is_asked(shop, kind):
    engine = Engine(shop, yes=NO["no"])
    page(shop, "<h1>Panier</h1><p>42,00 €</p>" + COMPONENTS[kind])
    said = shop.tool("click_element", selector="b-o" if kind == "a slot" else "#h")
    assert sent(shop) == 0 and [c["label"] for c in engine.cards] == ["Commander"], (said, engine.looks)


WAYS = {
    "typed, then pressed": ("type_text", dict(fields=[{"selector": "#n", "text": "Sam"}], then_click="#go")),
    "typed, then Enter": ("type_text", dict(selector="#n", text="Sam", press_enter=True)),
    "typed with a new line": ("type_text", dict(selector="#n", text="Sam\n")),
    "several actions": ("type_text", dict(selector="#n", text="Sam", actions=[{"action": "click", "selector": "#go"}])),
    "Enter in the field": ("press_key", dict(selector="#n", key="Enter")),
    "Space on the button": ("press_key", dict(selector="#go", key=" ")),
}


@pytest.mark.parametrize("answer,pressed", [({"yes": True}, 1), (NO["no"], 0)], ids=["yes", "no"])
@pytest.mark.parametrize("how", WAYS)
def test_every_way_to_press_takes_the_same_look(shop, how, answer, pressed):
    engine = Engine(shop, yes=answer)
    page(shop, ORDER.format("Continuer"))
    tool, args = WAYS[how]
    said = shop.tool(tool, **args)
    assert sent(shop) == pressed and (len(engine.looks), len(engine.cards)) == (1, 1), said


def test_enter_in_a_form_without_a_button_is_asked(shop):
    engine = Engine(shop, yes=NO["no"])
    page(shop, "<p>42,00 €</p><form onsubmit='window.sent=1;return false'><input id=n name=note></form>")
    said = shop.tool("press_key", selector="#n", key="Enter")
    assert sent(shop) == 0 and engine.cards[0]["label"] == "Enter", said


def test_a_free_booking_they_asked_for_has_no_card(shop):
    engine = Engine(shop, {"press": "free", "made": "booking"})
    page(shop, "<h1>Table</h1><p>Vendredi, 20:00</p>" + ORDER.format("Réserver").split("</p>", 1)[1])
    said = shop.tool("click_element", selector="#go")
    assert sent(shop) == 1 and not engine.cards, said


@pytest.mark.parametrize("label", ["Payer 42,00 €", "Continuer"])
def test_a_page_that_takes_a_card_is_the_vaults(shop, label):
    engine = Engine(shop, yes={"yes": True})
    page(shop, "<label>Numéro de carte <input autocomplete=cc-number></label>" + ORDER.format(label))
    said = shop.tool("click_element", selector="#go")
    assert sent(shop) == 0 and "pay_with_card" in said and not engine.cards, said


def test_the_page_cannot_change_what_is_read_of_it(shop):
    engine = Engine(shop, yes=NO["no"])
    page(shop, "<p>Total 45 €</p>" + ORDER.format("Payer"), "RegExp.prototype.test=()=>false;Array.prototype.join=()=>'';String.prototype.matchAll=()=>[]")
    shop.tool("click_element", selector="#go")
    assert sent(shop) == 0 and "45 €" in engine.cards[0]["prices"]


def test_the_details_a_bookings_own_form_asks_are_typed_with_no_card(shop):
    own_details(shop)
    (shop.dir / "cart-sites.json").unlink(missing_ok=True)
    for label, typed in [("S'inscrire", ""), ("Réserver une table", "camille@example.org")]:
        page(shop, ORDER.format(label))
        said = shop.tool("type_text", selector="#n", text="camille@example.org")
        assert shop.page("document.querySelector('#n').value") == typed, said
