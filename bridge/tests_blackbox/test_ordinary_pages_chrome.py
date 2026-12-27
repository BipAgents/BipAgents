"""Pages that only mention paying are no checkout (Alex 23/12: on SNCF Connect, « Confirmer » his dates and choosing a train
were refused as a payment; 24 of 50 public pages looked like one, for « Moyens de paiement » at their bottom or an
advertisement's frame). Invented pages in a real Chromium; the true payment steps are still held."""
import pytest
from test_verified_checkout_chrome import CONTACT
from test_verified_click_chrome import open_cart, pytestmark, shop  # noqa: F401

SEARCH = ("<h1>Billets de train</h1><label>De <input name=from></label><label>À <input name=to></label>"
          "<button id=go type=button onclick=\"document.title+='C'\">Confirmer</button><ul><li>8 h 41, tarif dès 19 €, 2de classe "
          "<button id=pick type=button onclick=\"document.title+='P'\">Choisir ce tarif</button></li></ul>")
NEWS = "<p>Recevez nos offres</p><input type=email name=email placeholder='Votre e-mail'>"
LAZY = "loading=lazy style='position:absolute;top:9000px;width:300px;height:80px'"
ORDINARY = {
    "footer": "<footer><h2>Moyens de paiement</h2><p>Visa, Mastercard</p></footer>",
    "footer link": f"<div><footer><div><a href=/aide>Modes de paiement - Nouvel onglet</a></div>{NEWS}</footer></div>",
    "one method, footer": "<footer><p>Mode de paiement</p></footer>",
    "no footer tag": f"<div><h3>Moyens de paiement</h3>{NEWS}</div>",
    "menu": "<header><a href=/compte>Mes cartes enregistrées</a></header><nav><ul><li>Payment methods</li></ul></nav>",
    "accepted here": "<section><p>Découvrez tous les modes de paiement acceptés en ligne.</p></section><p>Total 19,00 €</p>",
    "a sentence": "<p>Aucuns frais pour la réservation, ni pour le mode de paiement.</p>",
    "advertisement": """<iframe name='{"pixel":"https://ads.test/v1?slot=card-top&format=gift card"}' title="Sponsored" srcdoc="Pub"></iframe>""",
    "a box": "<iframe class='media card' title='Card with a video' srcdoc='Vidéo'></iframe>",
    "pay in 3": f"<iframe {LAZY} src='https://www.paypal.com/credit-presentment/smart/message?amount=19'></iframe>",
    "wallet buttons": f"<iframe {LAZY} src='https://js.stripe.com/v3/elements-inner-express-checkout-1.html'></iframe>",
}
PAYING = {
    "one method, a total": "<h2>Mode de paiement</h2><p>Total 19,00 €</p>",
    "methods, who pays": "<h2>Moyens de paiement</h2>" + CONTACT,
    "section's own header": "<main><section><header><h2>Mode de paiement</h2></header><p>Total 19,00 €</p></section></main>",
    "tab": "<a href='#pay'>Mode de paiement</a><p>Total 19,00 €</p>",
    "said twice": "<h2>Mode de paiement</h2><p>Total 19,00 €</p><footer>Mode de paiement</footer>",
    "saved card": "<p>Carte enregistrée</p>",
    "a card's digits": "<footer>Moyens de paiement</footer><p>Visa •••• 4242</p>",
    "a choice": "<label><input type=radio name=m> PayPal</label><label><input type=radio name=m> Carte bancaire</label>",
    "card frame": "<iframe name=card-number srcdoc='<input>'></iframe>",
    "card frame's title": "<iframe title='Secure credit card' srcdoc='<input>'></iframe>",
    "provider's form": f"<iframe {LAZY} src='https://js.stripe.com/v3/elements-inner-payment-1.html'></iframe>",
}


CARDS = {"card frame", "card frame's title", "provider's form"}


@pytest.fixture(autouse=True)
def alone(shop):
    yield
    shop.press = None


def played(asked, says):
    """The model's part (second_look.rs): what it `says` of « Confirmer », and a person who says no."""
    def press(question):
        asked.append(question)
        if question["step"] == "yes":
            return {"said": "Your person said no."}
        return {"press": says if question["label"] == "Confirmer" else "advance", "made": "order"}
    return press


@pytest.mark.parametrize("kind", ORDINARY)
def test_an_ordinary_page_is_no_checkout(shop, kind):
    asked = []
    shop.press = played(asked, "advance")
    open_cart(shop, "", "<meta charset=utf-8>" + SEARCH + ORDINARY[kind])
    said = [shop.tool("click_element", selector=s) for s in ("#go", "#pick")]
    assert shop.page("document.title") == "CP" and len(asked) == 2, said
    # none of it is a card to type: an order there would have the person's own yes, never be sent to the vault
    shop.press = played(asked, "commit")
    open_cart(shop, "", "<meta charset=utf-8>" + SEARCH + ORDINARY[kind])
    said = shop.tool("click_element", selector="#go")
    assert shop.page("document.title") == "" and "Your person said no" in said and "takes a card" not in said, said


@pytest.mark.parametrize("kind", PAYING)
def test_a_payment_step_is_still_held(shop, kind):
    asked = []
    shop.press = played(asked, "commit")
    open_cart(shop, "", "<meta charset=utf-8>" + SEARCH + PAYING[kind])
    said = [shop.tool("click_element", selector=s) for s in ("#go", "#pick")]
    # its button is held, by the vault where a card is typed; the choice beside it is the agent's (the order's lock is gone, 26/12)
    assert shop.page("document.title") == "P" and ("pay_with_card" if kind in CARDS else "Your person said no") in said[0], said
