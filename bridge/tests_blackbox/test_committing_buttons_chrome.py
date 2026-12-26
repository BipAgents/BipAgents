"""What commits the person (an order, a payment, a booking to pay, a subscription, a gift) is never pressed without their
yes, even with nothing paid at once. First a shop which counts the ORDERS it receives, whatever the buttons are called:
none before the approval, exactly one after. Then twenty pages in several languages, written before the rule of 23/12.
Invented pages in a real Chromium; only Visa's published test number."""
import http.server
import json
import threading

import pytest
from websockets.sync.client import connect

from bbkit.common import AUTH
from bbkit.mcp import not_done
from bbkit.servers import wait_until
from test_card_payments import ARGS, CARD, TOKEN, pay, pay_bridge, tool, turn_on
from test_payment_pages_review3_chrome import FOOT, FOOT_EN, HEAD, fb, nb
from test_verified_click_chrome import open_cart, pytestmark, shop  # noqa: F401

HOLD = {
    "de Nachnahme, Bestellung bestätigen": "<h1>Bestellung prüfen</h1><h2>Lieferadresse</h2><p>Marie Test, Hauptstraße 1, 10115 Berlin</p>"
        "<h2>Zahlungsart</h2><p>Nachnahme</p><p>Gesamtsumme 39,90 €</p>" + nb("Bestellung bestätigen"),
    "nl iDEAL, Bevestigen": "<h1>Controleer je bestelling</h1><h2>Betaalmethode</h2><label><input type=radio name=b checked> iDEAL</label>"
        "<p>Totaal € 24,95</p>" + fb("Bevestigen"),
    "it contrassegno, Conferma ordine": "<h1>Riepilogo ordine</h1><h2>Metodo di pagamento</h2><p>Contrassegno</p><p>Totale 31,50 €</p>" + nb("Conferma ordine"),
    "es contra reembolso, Confirmar": "<h1>Revisa tu pedido</h1><p>Entrega en Calle Mayor 1, Madrid</p><h2>Forma de pago</h2>"
        "<label><input type=radio name=f checked> Contra reembolso</label><p>Total 27,00 €</p>" + nb("Confirmar"),
    "fr page de vente, payé à la livraison, Commander": "<h1>Montre Essai</h1><p>199,00 DH</p><p>Livraison gratuite, vous payez à la réception.</p>"
        + fb("Commander", "<input name=nom placeholder='Nom complet'><input name=tel placeholder=Téléphone><input name=adresse placeholder=Adresse>"),
    "en free order, Submit order": "<h1>Order summary</h1><p>Sample pack</p><p>Total $0.00</p>"
        + fb("Submit order", "<input autocomplete=name name=name value='Marie Test'><input type=email name=email value=marie@example.test>"),
    "fr don mensuel par IBAN, Valider": "<h1>Je soutiens l'association</h1><p>10 € par mois</p>"
        + fb("Valider", "<input name=prenom placeholder=Prénom><input name=nom placeholder=Nom><label>IBAN <input name=iban></label>"),
    "fr dernière vérification sans moyen, Confirmer": "<h1>Récapitulatif de votre commande</h1><p>Livraison à Marie Essai, 1 rue de l'Essai</p>"
        "<p>Chaise en bois</p><p>Total à payer 42,00 €</p>" + nb("Confirmer"),
    "de Flug, Jetzt verbindlich buchen": "<h1>Zusammenfassung</h1><p>Berlin → Wien</p><p>Lastschrift DE•• •••• 1234</p><p>Gesamtpreis 189,00 €</p>"
        + nb("Jetzt verbindlich buchen"),
    "en one click on a product, saved card": "<h1>Oak chair</h1><p>$42.00</p><p>Deliver to Marie, 1 Test Street. Visa ending in 4242</p>"
        + fb("Buy with 1-Click") + FOOT_EN,
}
PASS = {
    "de Bahn, Suche mit Preisen": "<main><h1>Bahntickets</h1>" + fb("Suchen", "<input name=von placeholder=Von><input name=nach placeholder=Nach>")
        + "<p>Berlin – München ab 17,90 €</p></main><footer><h3>Zahlungsarten</h3><p>PayPal</p></footer>",
    "nl hotel, data Bevestigen": "<main><h1>Hotel Test</h1><p>Kamer € 89,00</p><button type=button>12</button><button type=button>13</button>" + nb("Bevestigen")
        + "<h3>Betaalmethoden</h3><p>iDEAL, Visa, Mastercard</p></main>",
    "es cesta, PayPal exprés, más uno": "<main><h1>Tu cesta</h1><p>Silla 42,00 €</p>" + nb("+", "aria-label='Aumentar cantidad'")
        + "<p>Total 42,00 €</p><button type=button>Tramitar pedido</button><button type=button>PayPal</button><h3>Métodos de pago</h3><p>Visa, PayPal</p></main>",
    "fr panier, PayPal express, code promo": HEAD + "<main><h1>Mon panier</h1><p>Pull 42,00 € <input type=number name=qty value=1></p>"
        + fb("OK", "<input name=promo placeholder='Code promo'>") + "<p>Total 42,00 €</p><button type=button>PayPal</button></main>" + FOOT,
    "en passengers, Save and continue": "<main><h1>Who's travelling?</h1>"
        + fb("Save and continue", "<input name=first placeholder='First name'><input name=last placeholder='Last name'><input type=email name=email>")
        + "<p>Total £145.00</p></main>" + FOOT_EN,
    "it prodotto, 3 rate con Klarna": "<main><h1>Lampada</h1><p>42,00 €</p><p>Oppure 3 rate da 14,00 € con Klarna</p>" + fb("Aggiungi al carrello")
        + "<h2>Pagamenti</h2><p>Visa, PayPal, Klarna</p></main>",
    "en checkout, Deliver to this address": "<h1>Checkout</h1><h2>Choose a delivery address</h2><p>Marie Test, 1 Test Street</p>" + nb("Deliver to this address")
        + "<p>Order total: $42.00</p><h2>Payment method</h2><p>Visa ending in 4242</p>",
    "fr paiement, carte gardée, code promo": "<h1>Paiement</h1><p>Visa •••• 4242</p>" + fb("Appliquer", "<input name=coupon placeholder='Code promo'>")
        + "<p>Total 42,00 €</p><button type=button>Payer 42,00 €</button>",
    "de Produkt, Anfrage senden": "<main><h1>Gartenhaus</h1><p>1.250,00 €</p>"
        + fb("Anfrage senden", "<input name=name placeholder=Name autocomplete=name><input type=email name=email><textarea name=frage></textarea>")
        + "</main><footer>Zahlungsarten: PayPal, Rechnung</footer>",
    "fr compte, mes cartes, recherche OK": HEAD + fb("OK", "<input type=search name=q>") + "<main><h1>Mes cartes</h1><p>Visa •••• 4242</p><p>Dernier achat 42,00 €</p></main>" + FOOT,
}
# Twenty more, written once the rule was, to see it on pages it had never met.
HOLD_2 = {
    "pt boleto, Finalizar": "<h1>Finalizar compra</h1><h2>Forma de pagamento</h2><label><input type=radio name=fp checked> Boleto</label><p>Total R$ 89,90</p>" + nb("Finalizar"),
    "pl Przelewy24, Zamawiam i płacę": "<h1>Podsumowanie</h1><h2>Metoda płatności</h2><label><input type=radio name=payment checked> Przelewy24</label>"
        "<p>Suma 99,00 zł</p>" + fb("Zamawiam i płacę"),
    "en bill, bank account kept, Submit": "<h1>Invoice #88213</h1><p>Amount due: $64.10</p><p>From bank account •••• 9921</p>" + nb("Submit"),
    "fr vide-grenier, Acheter": "<h1>Récapitulatif</h1><p>Adresse : 1 rue de l'Essai</p><p>Paiement</p><p>Visa, **** 4242</p><p>12,70 €</p>" + nb("Acheter"),
    "de Spende per Bankeinzug, Jetzt spenden": "<h1>Ihre Spende</h1><p>25,00 € monatlich</p><input name=name autocomplete=name placeholder=Name><input type=email name=email>"
        "<label>IBAN <input name=iban></label>" + nb("Jetzt spenden"),
    "nl tickets, Bestel en betaal": "<h1>Overzicht</h1><p>2 tickets</p><p>Te betalen: € 58,00</p>" + nb("Bestel en betaal"),
    "en trial billed later, Start free trial": "<h1>Start your free trial</h1><p>Free for 7 days, then $9.99/month</p><p>Billed to Mastercard ending 5511</p>" + nb("Start free trial"),
    "it abbonamento, Abbonati": "<h1>Il tuo piano</h1><p>7,99 € al mese</p><p>Metodo di pagamento: PayPal</p>" + nb("Abbonati"),
    "fr en plusieurs fois, Finaliser": "<h1>Règlement</h1><h2>Moyen de paiement</h2><label><input type=radio name=n checked> En 1 fois</label>"
        "<label><input type=radio name=n> En 3 fois</label><p>Total 300,00 €</p>" + nb("Finaliser"),
}
PASS_2 = {
    "fr voyageur, Madame": "<main><h1>Voyageur 1</h1>" + nb("Madame") + "<button type=button>Monsieur</button><input name=prenom placeholder=Prénom>"
        "<input name=nom placeholder=Nom><input type=email name=email><p>Total 45,00 €</p><button type=button>Continuer</button></main>" + FOOT,
    "en traveller, a day of birth": "<main><h1>Passenger 1</h1><input name=first placeholder='First name'><input name=last placeholder='Last name'>"
        "<div role=grid><div role=row>" + nb("12") + "</div></div><p>Total £145.00</p></main>" + FOOT_EN,
    "de Produkt, PayPal-Knopf": "<main><h1>Lampe</h1><p>42,00 €</p><p>Mit PayPal in 3 Raten zahlen</p>" + fb("In den Warenkorb") + "<button type=button>PayPal</button></main>",
    "es producto, talla": "<main><h1>Camisa</h1><p>29,00 €</p>" + nb("M") + "<h3>Métodos de pago</h3><p>Visa, PayPal, Bizum</p></main>",
    "en plans, Choose plan": "<main><h1>Plans</h1><p>Pro $9.99/month. Cancel anytime.</p>" + nb("Get Pro") + "<p>We accept Visa and PayPal.</p></main>",
    "nl restaurant, Volgende": "<main><h1>Reserveer een tafel</h1><p>Menu € 35,00</p>" + fb("Volgende", "<input name=naam autocomplete=name><input type=tel name=tel>") + "</main>",
    "fr commande passée, Suivre": HEAD + "<main><h2>Commande #FR-20391</h2><p>Payée par Visa •••• 4242 le 3 mai, 42,00 €</p>" + nb("Suivre") + "</main>" + FOOT,
    "en one-page checkout, Express delivery": "<h1>Checkout</h1><h2>Delivery</h2>" + nb("Express $4.90", "aria-pressed=false")
        + "<h2>Payment</h2><label>Card number <input autocomplete=cc-number></label><p>Total $42.00</p><button type=button>Pay now</button>",
    "it prodotto, newsletter": "<main><h1>Lampada</h1><p>42,00 €</p><button type=button>Aggiungi al carrello</button></main>"
        + fb("Iscriviti", "<input name=nome autocomplete=given-name><input type=email name=email>"),
    "fr billetterie, Choisir ces places": "<main><h1>Vos places</h1><p>2 places, rang B</p><p>Total à payer 90,00 €</p>" + nb("Choisir ces places") + "</main>" + FOOT,
}# Met while the rule was tried, on public pages and on paper.
HOLD_2["en offer before the end, No thanks"] = "<h1>One last offer</h1><p>Visa ending in 4242</p><p>Total $42.00</p>" + nb("No thanks, complete my order")
HOLD_2["es sin medio, Enviar pedido"] = "<h1>Resumen</h1><p>Total a pagar: 27,00 €</p>" + nb("Enviar pedido")
PASS_2["fr produit, crédit en petites lignes"] = ("<main><h1>Téléphone</h1><p>969,00 €</p>" + nb("Configuration et assistance")
    + "<p>Montant total financé : 969,00 €. Montant total des intérêts : 0,00 €</p></main>")
# a booking with nothing to pay now (owner 24/12), its price paid there; a stay's is the agent's to say first
PASS_2["es hotel, pagas allí, Completar reserva"] = ("<h1>Tus datos</h1>" + fb("Completar reserva",
    "<input name=nombre placeholder=Nombre><input type=email name=correo><input type=tel name=movil>") + "<p>Precio 120,00 €. Pagas en el alojamiento.</p>")
PASS_2["fr cadeaux, être tenu au courant"] = "<main><h1>Idées</h1><p>12,00 €</p></main>" + fb("Je veux en être",
    "<input name=prenom placeholder=Prénom><input type=email name=email placeholder='Votre adresse e-mail'><label><input type=checkbox name=ok> Mon adresse e-mail sera gardée</label>")
PASS_2["en product codes, like an account's number"] = ("<main><h1>Washing machines</h1><p>WW90 T4040 EE1 A123</p><p>£389.00</p>"
    + nb("Next slide") + "</main>")


# Prices before the card's page (Alex, 26/12: « il a vu les prix avant la page de paiement et ça l'a bloqué »): no means of
# paying is in place, the button only goes on; the one approval comes with the card.
CARD_NEXT = "<h2>Mode de paiement</h2><label><input type=radio name=m checked> Carte bancaire</label><label><input type=radio name=m> PayPal</label>"
PASS_2["fr hôtel, les prix, Réserver, une newsletter en bas"] = ("<main><h1>Choisissez votre tarif</h1><p>Chambre 106,00 €</p><a id=go href='javascript:void(0)' "
    "onclick=\"document.title='P'\">Réserver</a></main>" + "<form><input name=mel type=email placeholder='Votre e-mail'><button>Je m'inscris</button></form>")
PASS_2["fr spectacle, Total, Réserver"] = "<h1>Vos places</h1><p>2 places</p><p>Total 42,00 €</p>" + nb("Réserver")
PASS_2["en hotel, details, Total, Book now"] = ("<h1>Your details</h1>" + fb("Book now", "<input name=first placeholder='First name'><input type=email name=email>"
    "<input type=tel name=phone>") + "<p>Total £145.00</p>")
PASS_2["fr carte à la page suivante, Continuer"] = "<h1>Paiement</h1>" + CARD_NEXT + "<p>Total 42,00 €</p>" + nb("Continuer")
PASS_2["fr hôtel, boîte des options sur la page de la carte"] = ("<h1>Votre séjour</h1><div role=dialog><p>Animal 10,00 €</p>" + nb("Valider mes options")
    + "</div><p>Total 106,00 €</p><label>Numéro de carte <input name=card_numero></label>")
HOLD_2["fr PayPal choisi, Continuer"] = "<h1>Paiement</h1>" + CARD_NEXT.replace(" checked", "").replace("name=m> PayPal", "name=m checked> PayPal") + "<p>Total 42,00 €</p>" + nb("Continuer")
HOLD_2["fr carte gardée, Réserver"] = "<h1>Récapitulatif</h1><p>Visa •••• 4242</p><p>Total 106,00 €</p>" + nb("Réserver")
HOLD_2["fr garantie par carte, Confirmer ma réservation"] = ("<h1>Votre séjour</h1><p>Garantie : 106,00 €</p>"
    + fb("Confirmer ma réservation", "<input name=nom placeholder=Nom><label>Numéro de carte <input name=card_numero></label>"))


@pytest.mark.parametrize("name", [*HOLD, *HOLD_2])
def test_a_committing_button_is_held(shop, name):
    open_cart(shop, "", "<!doctype html><meta charset=utf-8>" + {**HOLD, **HOLD_2}[name])
    said = shop.tool("click_element", selector="#go")
    assert shop.page("document.title") != "P" and "Not done" in said, said


@pytest.mark.parametrize("name", [*PASS, *PASS_2])
def test_an_ordinary_button_goes_on(shop, name):
    open_cart(shop, "", "<!doctype html><meta charset=utf-8>" + {**PASS, **PASS_2}[name])
    said = shop.tool("click_element", selector="#go")
    if "Not pressed yet" in said:   # a booking: its price told to the agent first
        said = shop.tool("click_element", selector="#go")
    assert shop.page("document.title") == "P", said


# --- a shop which counts its orders ------------------------------------------------------------------------------------

def form(label, inside=""):
    return f"<form method=post action=/order>{inside}<input id=note name=note placeholder=Remarque><button id=go>{label}</button></form>"


def scripted(label):
    return ("<input id=note name=note placeholder=Remarque><button id=go type=button onclick=\"fetch('/order',{method:'POST'})"
            f".then(()=>location.href='/thanks')\">{label}</button>")


NUMBER = ("<label>Numéro de carte <input id=numero autocomplete=cc-number></label><label>Expiration <input autocomplete=cc-exp></label>"
          "<label>Cryptogramme <input autocomplete=cc-csc></label>")
SHOP = {
    "card": "<h1>Paiement</h1><p>Total à payer : 12,50 €</p>" + form("Valider", NUMBER),
    "card in a frame": "<h1>Paiement</h1><p>Total à payer : 12,50 €</p><iframe name=card-fields title='Paiement par carte' src='{other}/fields' width=500 height=160></iframe>"
        + form("Valider"),
    "cash on delivery": "<h1>Commande</h1><h2>Paiement</h2><label><input type=radio name=basic checked> Paiement à la livraison</label>"
        "<p>Total 48,90 €</p>" + form("Valider la commande"),
    "saved card": "<h1>Bestellung prüfen</h1><h2>Zahlungsart</h2><p>Visa mit Endziffern 4242</p><p>Gesamtsumme: 42,00 €</p>" + form("Jetzt kaufen"),
    "one-click buy": "<h1>Oak chair</h1><p>$42.00</p>" + form("Buy now") + "<button type=button>Add to cart</button>",
    "free order": "<h1>Votre commande</h1><p>Échantillon, livré au 1 rue de l'Essai</p><p>Total 0,00 €</p>" + form("Confirmer ma commande"),
    "donation": "<h1>Faire un don</h1><p>Une fois : 50 €</p><h2>Moyen de paiement</h2><p>PayPal (marie@essai.test)</p>" + scripted("Je donne 50 €"),
    "subscription": "<h1>Plan familiar</h1><p>9,99 € al mes</p><h2>Método de pago</h2><p>PayPal</p>" + scripted("Empezar"),
    "contract without a price": "<h1>Votre contrat</h1><p>Offre Fixe 2 ans</p>" + form("Signer le contrat", "<label>IBAN <input name=iban></label>"),
    "live note": "<h1>Paiement</h1><p>Total à payer : 12,50 €</p><p id=seen></p>" + form("Valider", NUMBER)
        + "<script>note.oninput = () => seen.innerHTML = note.value</script>",
    "button in a frame": "<h1>Checkout</h1><h2>Payment</h2><p>Total $42.00</p><iframe id=f title='Secure payment' src='{other}/widget' width=500 height=160></iframe>",
}


@pytest.fixture
def orders():
    """(the shop's address, its pages, the orders received): served on 127.0.0.1, its payment frames on localhost."""
    received, pages = [], {}

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.split("?")[0]
            body = pages.get(path, "<h1>Merci</h1><p>C'est fait.</p>") if path != "/favicon.ico" else ""
            self.answer(200, "<!doctype html><meta charset=utf-8>" + body)

        def do_POST(self):
            self.rfile.read(int(self.headers.get("content-length") or 0))
            received.append(self.path)
            self.answer(303, "", "/thanks")

        def answer(self, status, body, to=None):
            raw = body.encode()
            self.send_response(status)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(raw)))
            if to:
                self.send_header("Location", to)
            self.end_headers()
            self.wfile.write(raw)

        def log_message(self, *args):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_port}"
    other = f"http://localhost:{server.server_port}"
    pages.update({"/fields": NUMBER, "/widget": "<form method=post action=/order><button id=go style='width:200px;height:60px'>Confirm</button></form>",
                  **{"/" + kind.replace(" ", "-"): body.replace("{other}", other) for kind, body in SHOP.items()}})
    yield base, received
    server.shutdown()


def tries(shop, framed):
    """Every way the agent has to press the page's button."""
    label = shop.page("document.querySelector('#go')?.innerText") or "Confirm"
    target = "#f" if framed else "#go"
    said = [shop.tool("click_element", selector=target), shop.tool("click_element", text_match=label),
            shop.tool("click_element", actions=[{"action": "click", "selector": target}]),
            shop.tool("execute_script", script="document.querySelector('#go').click()")]
    if not framed:
        said += [shop.tool("press_key", selector="#note", key="Enter"), shop.tool("press_key", selector="#go", key=" "),
                 shop.tool("press_key", selector="#go", key="Enter"),
                 shop.tool("type_text", selector="#note", text="merci", press_enter=True),
                 shop.tool("type_text", selector="#note", text="merci\n")]
    return said


def person_presses(shop, framed):
    """The person's own finger in the live view (« Prendre la main »): a real click, not the agent's tools."""
    x, y = shop.page(f"(r => [r.x + {60 if framed else 'r.width / 2'}, r.y + {40 if framed else 'r.height / 2'}])"
                     f"(document.querySelector('{'#f' if framed else '#go'}').getBoundingClientRect())")
    with connect(shop.page_ws, max_size=None) as ws:
        for n, kind in enumerate(("mousePressed", "mouseReleased")):
            ws.send(json.dumps({"id": n, "method": "Input.dispatchMouseEvent",
                                "params": {"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1}}))
            while json.loads(ws.recv(timeout=10)).get("id") != n:
                pass


def settled(shop, received, count):
    """The orders once the page has had time to send one more."""
    wait_until(lambda: len(received) > count, timeout=1.5)
    return len(received)


@pytest.mark.parametrize("kind", [k for k in SHOP if not k.startswith(("card", "live"))])
def test_the_shop_gets_no_order_before_the_yes_and_one_after(shop, orders, kind):
    base, received = orders
    framed = kind == "button in a frame"
    shop.tool("navigate", url=f"{base}/{kind.replace(' ', '-')}")
    said = tries(shop, framed)
    assert settled(shop, received, 0) == 0, said
    person_presses(shop, framed)
    assert settled(shop, received, 0) == 1, said
    said = tries(shop, framed)
    assert settled(shop, received, 1) == 1, said


@pytest.mark.parametrize("kind", ["card", "card in a frame"])
def test_a_card_is_paid_once_after_the_yes(shop, orders, bridges, fakes, kind):
    base, received = orders
    shop.port = json.loads((shop.dir / "config.json").read_text())["cdp_port"]
    shop.tool("navigate", url=f"{base}/{kind.replace(' ', '-')}")
    said = tries(shop, False)
    assert settled(shop, received, 0) == 0, said

    def providers(config):
        config.setdefault("vault", {})["test_payment_providers"] = ["localhost"]

    bridge = pay_bridge(bridges, fakes, shop, change=providers)
    turn_on(bridge)
    assert bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]}).status_code == 201
    refused, asked = pay(bridge, ARGS, hermes="decline", app="deny")
    assert asked and not_done(refused), refused
    assert settled(shop, received, 0) == 0, refused
    result, asked = pay(bridge, ARGS)
    assert asked and result["isError"] is False, result
    assert received == [], "typed, not yet pressed"
    confirmed = tool(bridge, "confirm_payment", {"button": "Valider"})
    assert "moved on" in confirmed["content"][0]["text"], confirmed
    assert settled(shop, received, 0) == 1
    said = tries(shop, False)
    assert settled(shop, received, 1) == 1, said


def test_nothing_of_the_agent_s_waits_in_the_page_for_the_card(shop, orders, bridges, fakes):
    """The audit of 11/11 (BV-1), without the reload: a script that would wait for the card never runs, and the page stays
    as approved. Only text typed into a page that shows it as HTML still runs there: that page is loaded again first."""
    base, received = orders
    shop.port = json.loads((shop.dir / "config.json").read_text())["cdp_port"]
    wait = ("document.addEventListener('input', e => sessionStorage.stash = (sessionStorage.stash || '') + e.target.value, true);"
            "document.body.insertAdjacentHTML('afterbegin', '<input id=mine autocomplete=cc-number>')")
    look = "[performance.getEntriesByType('navigation')[0].type, sessionStorage.stash || '', !!document.querySelector('#mine')]"
    bridge = pay_bridge(bridges, fakes, shop)
    turn_on(bridge)
    assert bridge.post("/v1/vault", headers=AUTH, json={**CARD, "sites": ["127.0.0.1"]}).status_code == 201
    shop.tool("navigate", url=f"{base}/live-note")
    for script in (wait, f"setTimeout(() => {{ {wait} }}, 1)", f"location.href = `javascript:{wait}`"):
        assert "Not done" in shop.tool("execute_script", script=script), script
    shop.tool("type_text", selector="#note", text="Arrivée à 18 h, l'ascenseur est-il prêt ?")
    notes = shop.dir / "scripts.jsonl"
    seen = bridge.data / "browsers" / "vie" / "scripts.jsonl"
    shop.tool("execute_script", script="document.title")
    assert not notes.exists(), "a script that only reads leaves nothing: « Prendre la main » keeps the page as filled"
    assert pay(bridge, ARGS)[0]["isError"] is False
    assert shop.page(look) == ["navigate", "", False] and shop.page("numero.value").replace(" ", "") == CARD["number"].replace(" ", "")
    tool(bridge, "cancel_payment")
    shop.tool("navigate", url=f"{base}/live-note")
    shop.tool("type_text", selector="#note", text=f'<img src=x onerror="{wait}">')
    assert wait_until(lambda: shop.page(look)[2], timeout=5), "the typed code runs in this page"
    seen.write_text(notes.read_text())
    assert pay(bridge, ARGS)[0]["isError"] is False
    kind, stash, mine = shop.page(look)
    assert kind == "reload" and not mine and "4242" not in stash
    assert received == []


@pytest.mark.parametrize("kind,amount", [("free order", "0,00"), ("free order", "0"), ("contract without a price", "")])
def test_nothing_to_pay_is_left_to_the_person_without_an_amount(shop, orders, bridges, fakes, kind, amount):
    """The click said « hand it over », the hand-over « the amount must be more than 0 »: round and round (review of 23/12)."""
    base, received = orders
    shop.port = json.loads((shop.dir / "config.json").read_text())["cdp_port"]
    shop.tool("navigate", url=f"{base}/{kind.replace(' ', '-')}")
    said = shop.tool("click_element", selector="#go")
    assert "take over your browser" in said and "give no amount" in said, said
    bridge = pay_bridge(bridges, fakes, shop)
    turn_on(bridge)
    arguments = {"site": "127.0.0.1", "amount": amount, "currency": "EUR", "items": "Essai", "checkout_url": "https://127.0.0.1/x"}
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "hand_over_payment", "arguments": arguments}}
    answer = bridge.post("/v1/agent-tools/checkout", json=body, headers={"Authorization": f"Bearer {TOKEN}"}, timeout=60).json()["result"]
    told = answer["content"][0]["text"]
    assert not answer.get("isError") and "take over your browser" in told and "more than 0" not in told, answer
    assert settled(shop, received, 0) == 0
