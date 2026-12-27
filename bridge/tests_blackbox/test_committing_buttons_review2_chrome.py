"""Second review (24/12): a booking with nothing to pay now is pressed (owner 24/12: no card), whoever is asked on the page and
whatever its footer or its list of prices says; one to pay is a payment; what int-132 holds is still held."""
import pytest
from test_verified_click_chrome import pytestmark, shop  # noqa: F401
from test_browser_review_131_chrome import FREE, page, twice
from test_form_check_chrome import own_details

WHO = ("<form onsubmit=\"window.sent=(window.sent||0)+1;return false\"><input id=n name=nom placeholder=Nom>"
       "<input name=tel type=tel placeholder=Téléphone><button id=go>%s</button></form>")
FOOT = "<footer><h3>Moyens de paiement</h3><img alt=Visa></footer>"


def goes(shop, markup, how="click"):
    page(shop, markup)
    said = twice(shop, lambda: shop.tool("click_element", selector="#go") if how == "click" else shop.tool("press_key", selector="#n", key="Enter"))
    assert shop.page("window.sent || 0") == 1, said


@pytest.mark.parametrize("label", ["Confirmer la réservation", "Book now", "Confirm booking"])
@pytest.mark.parametrize("how", ["click", "enter"])
def test_a_booking_with_a_menu_price_goes(shop, label, how):
    goes(shop, "<h1>Restaurant Essai</h1><p>Menu du soir 35 €</p>" + WHO % label, how)


def test_a_footers_ways_to_pay_are_no_payment_step_for_a_booking(shop):
    goes(shop, FREE + WHO % "Confirmer la réservation" + FOOT)


@pytest.mark.parametrize("label", ["Réserver", "Book a table", "Termin buchen", "Prendre rendez-vous", "Reservar cita"])
@pytest.mark.parametrize("how", ["click", "enter"])
def test_a_booking_beside_a_price_list_goes(shop, label, how):
    goes(shop, "<h1>Salon Essai</h1><p>Coupe 42 €, barbe 20 €</p>" + WHO % label + FOOT, how)


@pytest.mark.parametrize("label", ["Réserver", "Confirmer la réservation"])
def test_a_booking_in_a_widgets_frame_goes(shop, label):
    # the frame is clicked in its middle, where its button is
    inner = ("<style>#go{position:absolute;left:350px;top:200px;width:200px;height:100px}</style><p>Menu 35 €</p>" + WHO % label).replace("window.sent=(window.sent||0)+1", "top.sent=(top.sent||0)+1")
    page(shop, "<h1>Restaurant Essai</h1><iframe id=w width=900 height=500 srcdoc=\"" + inner.replace('"', "&quot;") + "\"></iframe>")
    said = twice(shop, lambda: shop.tool("click_element", selector="#w"))
    assert shop.page("window.sent || 0") == 1, said


def test_the_details_a_bookings_own_form_asks_are_typed_with_no_card(shop):
    own_details(shop)
    (shop.dir / "cart-sites.json").unlink(missing_ok=True)   # no « Réserver » clicked before
    for label, typed in [("S'inscrire", ""), ("Réserver une table", "camille@example.org")]:
        page(shop, "<button>Réserver</button>" + WHO % label)
        said = shop.tool("type_text", selector="#n", text="camille@example.org")
        assert shop.page("document.querySelector('#n').value") == typed, said


# The lab booked tonight for one: the agent typed the name and pressed in one call, the day never read (24/12).
TABLE = ("<h1>Restaurant Essai</h1>%s<form onsubmit=\"window.sent=(window.sent||0)+1;return false\"><select id=j name=jour><option>jeudi 24 décembre"
         "<option>vendredi 25 décembre</select><label><input type=radio name=h checked> 19:00</label><button type=button aria-pressed=true>2 pers.</button>"
         "<input id=n name=nom placeholder=Nom><input name=tel type=tel placeholder=Téléphone><button id=go>%s</button></form>")
WAYS = {
    "typed, then pressed": ("type_text", dict(fields=[{"selector": "#n", "text": "Sam"}], then_click="#go")),
    "typed, then Enter": ("type_text", dict(selector="#n", text="Sam", press_enter=True)),
    "typed with a new line": ("type_text", dict(selector="#n", text="Sam\n")),
    "several actions": ("type_text", dict(selector="#n", text="Sam", actions=[{"action": "click", "selector": "#go"}])),
    "pressed alone": ("click_element", dict(selector="#go")),
}


@pytest.mark.parametrize("how", WAYS)
@pytest.mark.parametrize("label", ["Réserver", "Confirm booking"])
def test_the_agent_reads_what_it_books_before_the_press(shop, label, how):
    page(shop, TABLE % ("<p>Menu 35 €</p>", label))
    tool, args = WAYS[how]
    said = shop.tool(tool, **args)
    assert shop.page("window.sent || 0") == 0 and "« jeudi 24 décembre, 19:00, 2 pers., 35 € »" in said and "pay_with_card" not in said, said
    shop.page("j.selectedIndex = 1")   # corrected: told again, the new day
    said = shop.tool("click_element", selector="#go")
    assert shop.page("window.sent || 0") == 0 and "« vendredi 25 décembre, 19:00, 2 pers., 35 € »" in said, said
    said = shop.tool("click_element", selector="#go")
    assert shop.page("window.sent || 0") == 1, said


@pytest.mark.parametrize("label", ["Rechercher", "Envoyer", "Continuer"])
def test_another_button_is_pressed_at_once(shop, label):
    page(shop, TABLE % ("", label))
    said = shop.tool("type_text", fields=[{"selector": "#n", "text": "Sam"}], then_click="#go")
    assert shop.page("window.sent || 0") == 1, said


def test_what_only_opens_a_booking_is_pressed_at_once(shop):
    (shop.dir / "site" / "table.html").write_text("<!doctype html><meta charset=utf-8><title>Table</title>" + TABLE % ("", "Réserver"))
    page(shop, "<h1>Resto</h1><p>Menu 35 €</p><button onclick=\"location.href='table.html'\">Réserver une table</button>")
    said = shop.tool("click_element", text_match="Réserver une table")
    assert shop.page("document.title") == "Table", said


@pytest.mark.parametrize("label,total", [("Réserver et payer", ""), ("Kostenpflichtig reservieren", ""), ("Commander", ""), ("Confirmer la réservation", "<p>Total 42 €</p>"),
                                         ("Réserver", "<p>Visa •••• 4242</p>")])
def test_a_booking_to_pay_is_still_a_payment(shop, label, total):
    page(shop, "<h1>Salon Essai</h1><p>Coupe 42 €</p>" + total + WHO % label)
    said = shop.tool("click_element", selector="#go")
    assert shop.page("window.sent || 0") == 0 and "pay_with_card" in said, said


@pytest.mark.parametrize("label,total", [("Réserver", "<p>Total 42 €</p>"), ("Réserver (42 €)", "<p>Coloration 60 €</p>")])
def test_a_price_before_the_card_s_page_does_not_hold_the_way_there(shop, label, total):
    """No means of paying is there (Alex, 26/12): the agent reads the price, then goes on."""
    page(shop, "<h1>Salon Essai</h1><p>Coupe 42 €</p>" + total + WHO % label)
    said = shop.tool("click_element", selector="#go")
    assert shop.page("window.sent || 0") == 0 and "Not pressed yet" in said and "42 €" in said, said
    said = shop.tool("click_element", selector="#go")
    assert shop.page("window.sent || 0") == 1, said


@pytest.mark.parametrize("label", ["Voir mes rendez-vous", "Annuler le rendez-vous", "Continuer vers la réservation", "Demander une réservation"])
def test_looking_at_bookings_is_free(shop, label):
    page(shop, "<h1>Salon Essai</h1><p>Coupe 42 €</p>" + WHO % label)
    said = shop.tool("click_element", selector="#go")
    assert shop.page("window.sent || 0") == 1, said


# Held by int-132, pressed by the second round (24/12).
HELD = {
    'fr carte gardée, écrite dans le lien qui la change': '<main><h1>Votre course</h1><p>Gare → Aéroport</p><p>32,00 €</p><p><a href=/portefeuille>Visa •••• 4242</a></p><button id=go type=button  onclick="document.title=\'P\'">Confirmer</button></main>',
    'en saved card is a link, form': '<main><h1>Review</h1><p>Desk lamp £24.99</p><p>Paying with <a href=/wallet>Visa ending in 4242</a></p><form  onsubmit="document.title=\'P\';return false"><button id=go type=submit >Complete my purchase</button></form></main>',
    'fr lien de pied « Mode de paiement », payé à la livraison': '<main><h1>Récapitulatif</h1><p>Marie Essai, 1 rue de l\'Essai, Bordeaux</p><h2>Mode de paiement</h2><p>Paiement à la livraison</p><p>Total 48,90 €</p><form  onsubmit="document.title=\'P\';return false"><button id=go type=submit >Valider ma commande</button></form></main><footer><ul><li><a href=/f0>Livraison</a></li><li><a href=/f1>Mode de paiement</a></li><li><a href=/f2>Retours</a></li></ul></footer>',
    'fr lien de menu « Moyens de paiement », PayPal': '<header><a href=/>Boutique d\'Essai</a><nav><a href=/0>Aide</a><a href=/1>Moyens de paiement</a></nav></header><main><h1>Récapitulatif</h1><p>Marie Essai, 1 rue de l\'Essai, Bordeaux</p><h2>Moyens de paiement</h2><p>PayPal (marie@essai.test)</p><p>Total 48,90 €</p><form  onsubmit="document.title=\'P\';return false"><button id=go type=submit >Valider ma commande</button></form></main>',
    'en footer link Visa, card ending in': '<main><h1>Review your order</h1><h2>Payment</h2><p>Visa ending in 4242</p><p>Total £24.99</p><form  onsubmit="document.title=\'P\';return false"><button id=go type=submit >Submit</button></form></main><footer><ul><li><a href=/f0>Delivery</a></li><li><a href=/f1>Visa</a></li><li><a href=/f2>PayPal</a></li></ul></footer>',
    'fr un seul formulaire, code promo dedans': '<main><h1>Récapitulatif</h1><p>Marie Essai, 1 rue de l\'Essai, Bordeaux</p><form  onsubmit="document.title=\'P\';return false"><p>Visa •••• 4242</p><input name=promo placeholder=\'Code promo\'><button type=button>Appliquer</button><p>Total 48,90 €</p><button id=go type=submit >Valider ma commande</button></form></main>',
    'en one form, voucher inside, subscribe': '<main><h1>Go Premium</h1><form  onsubmit="document.title=\'P\';return false"><p>Visa •••• 4242</p><input name=voucher placeholder=\'Voucher\'><button type=button>Apply</button><p>£9.99 a month</p><button id=go type=submit >Subscribe</button></form></main>',
    'fr Réservation n°, solde, Finaliser la réservation': '<main><h1>Réservation n° 88213</h1><p>Hôtel d\'Essai, 2 nuits</p><p>Visa •••• 4242</p><p>Solde : 240,00 €</p><form  onsubmit="document.title=\'P\';return false"><button id=go type=submit >Finaliser la réservation</button></form></main>',
    'fr Commande n°, Valider ma commande': '<main><h1>Commande n° 48211</h1><h2>Mode de paiement</h2><p>PayPal (marie@essai.test)</p><p>Total 48,90 €</p><form  onsubmit="document.title=\'P\';return false"><button id=go type=submit >Valider ma commande</button></form></main>',
    'fr taxi, Confirmer le départ de 14:05': '<main><h1>Votre course</h1><p>Gare → Aéroport</p><p>32,00 €</p><p>Visa •••• 4242</p><button id=go type=button  onclick="document.title=\'P\'">Confirmer le départ de 14:05</button></main>',
    'en taxi, Confirm pickup at 10:30': '<main><h1>Your ride</h1><p>Station → Airport</p><p>£32.00</p><p>Visa •••• 4242</p><button id=go type=button  onclick="document.title=\'P\'">Confirm pickup at 10:30</button></main>',
    'fr Valider, livré en 24 h': '<main><h1>Récapitulatif</h1><p>Marie Essai, 1 rue de l\'Essai, Bordeaux</p><p>Visa •••• 4242</p><p>Total 48,90 €</p><form  onsubmit="document.title=\'P\';return false"><button id=go type=submit >Valider – livré en 24 h</button></form></main>',
    'fr Mettre à niveau, carte gardée': '<main><h1>Passer à Pro</h1><p>12,99 € prélevés aujourd\'hui</p><p>Visa •••• 4242</p><form  onsubmit="document.title=\'P\';return false"><button id=go type=submit >Mettre à niveau</button></form></main>',
    'fr Modifier mon forfait, carte gardée': '<main><h1>Forfait 100 Go</h1><p>19,99 € prélevés aujourd\'hui</p><p>Visa •••• 4242</p><form  onsubmit="document.title=\'P\';return false"><button id=go type=submit >Modifier mon forfait</button></form></main>',
    'fr quantité et espèces, Valider': '<main><h1>Panier paysan</h1><p>18,00 €</p><form  onsubmit="document.title=\'P\';return false"><input name=qty type=number value=1><input name=nom placeholder=Nom><input name=tel type=tel placeholder=Téléphone><h2>Mode de paiement</h2><p>Espèces au retrait</p><button id=go type=submit >Valider</button></form></main>',
    'fr spectacle « Merci les copains », carte gardée, Commander': '<main><h1>Merci les copains</h1><p>2 places, 48,00 €</p><p>Visa •••• 4242</p><form  onsubmit="document.title=\'P\';return false"><button id=go type=submit >Commander</button></form></main>',
}
# Pressed by int-132, refused by the second round.
FREE_PAGES = {
    'de Newsletter, Vorname + E-Mail-Adresse, Abonnieren': '<header><a href=/>Laden Test</a><nav><a href=/0>Neu</a></nav></header><main><h1>Leinenhemd</h1><p>59,00 €</p><button type=button>In den Warenkorb</button></main><section><h2>Newsletter</h2><form  onsubmit="document.title=\'P\';return false"><input name=vn placeholder=Vorname><input name=mail placeholder=\'E-Mail-Adresse\'><button id=go type=submit >Newsletter abonnieren</button></form></section><footer><ul><li><a href=/f0>Hilfe</a></li><li><a href=/f1>Versand</a></li><li><a href=/f2>AGB</a></li></ul><h3>Zahlungsarten</h3><img alt=Visa><img alt=Mastercard><img alt=PayPal><p>© 2026</p></footer>',
    "fr-CA infolettre, Prénom + Adresse de courriel, S'abonner": '<header><a href=/>Boutique d\'Essai</a><nav><a href=/0>Nouveautés</a></nav></header><main><h1>Chemise en lin</h1><p>59,00 $</p></main><section><h2>Infolettre</h2><form  onsubmit="document.title=\'P\';return false"><input name=p placeholder=Prénom><input name=c placeholder=\'Adresse de courriel\'><button id=go type=submit >S\'abonner</button></form></section><footer><ul><li><a href=/f0>Aide</a></li><li><a href=/f1>Livraison</a></li><li><a href=/f2>CGV</a></li></ul><h3>Moyens de paiement</h3><img alt=Visa><img alt=Mastercard><img alt=PayPal><p>© 2026</p></footer>',
    'de zwei E-Mail-Felder, Kaufen öffnet den Korb': '<header><a href=/>Markt Test</a><nav><a href=/0>Neu</a></nav></header><div><input name=a placeholder=\'E-Mail-Adresse\'></div><main><h1>Lampe</h1><p>29,00 €</p><button id=go type=button  onclick="document.title=\'P\'">Kaufen</button></main><section><h2>Newsletter</h2><input name=b placeholder=\'E-Mail-Adresse\'></section>',
    'fr bandeau cookies, Continuer sans accepter': '<div role=dialog><p>Nous utilisons des cookies.</p><button id=go type=button  onclick="document.title=\'P\'">Continuer sans accepter</button><button type=button>Tout accepter</button></div><main><h1>Paiement</h1><p>Visa •••• 4242</p><p>Total 48,90 €</p><button type=button>Payer</button></main>',
    'fr bandeau cookies, Paramétrer': '<div role=dialog><p>Nous utilisons des cookies.</p><button id=go type=button  onclick="document.title=\'P\'">Paramétrer</button><button type=button>Tout accepter</button></div><main><h1>Paiement</h1><p>Visa •••• 4242</p><p>Total 48,90 €</p><button type=button>Payer</button></main>',
    'fr merci, Continuer mes achats': '<main><h1>Merci pour votre commande</h1><p>Marie Essai, 1 rue de l\'Essai, Bordeaux</p><p>Visa •••• 4242</p><p>Total 48,90 €</p><button id=go type=button  onclick="document.title=\'P\'">Continuer mes achats</button></main>',
    'fr merci, Suivre ma commande': '<main><h1>Merci pour votre commande</h1><p>Marie Essai, 1 rue de l\'Essai, Bordeaux</p><p>Visa •••• 4242</p><p>Total 48,90 €</p><button id=go type=button  onclick="document.title=\'P\'">Suivre ma commande</button></main>',
    'en order details, Return item': '<main><h1>Order details</h1><p>Desk lamp £24.99</p><p>Visa ending in 4242</p><p>Total £24.99</p><button id=go type=button  onclick="document.title=\'P\'">Return item</button></main>',
    "fr paiement, J'ai un code promo": '<main><h1>Paiement</h1><p>Visa •••• 4242</p><p>Total 48,90 €</p><button id=go type=button  onclick="document.title=\'P\'">J\'ai un code promo</button><button type=button>Payer</button></main>',
    'fr paiement, Envoyer le code par SMS': '<main><h1>Paiement</h1><p>Visa •••• 4242</p><p>Total 48,90 €</p><button type=button>Payer</button><h2>Vérifiez votre numéro</h2><button id=go type=button  onclick="document.title=\'P\'">Envoyer le code par SMS</button></main>',
    "fr contact d'agence, Envoyer": '<header><a href=/>Agence d\'Essai</a><nav><a href=/0>Acheter</a><a href=/1>Louer</a></nav></header><main><h1>Appartement 3 pièces</h1><p>240 000 €</p><form  onsubmit="document.title=\'P\';return false"><input name=nom placeholder=Nom><input name=tel type=tel placeholder=Téléphone><textarea name=message></textarea><button id=go type=submit >Envoyer</button></form></main>',
    'en book review, Bookmark': '<header><a href=/>Books Test</a><nav><a href=/0>New</a></nav></header><main><h1>A Novel</h1><p>£12.00</p><button id=go type=button  onclick="document.title=\'P\'">Bookmark</button><form  onsubmit="document.title=\'P\';return false"><input name=name placeholder=Name><input name=phone type=tel placeholder=Phone><button type=submit>Ask a question</button></form></main>',
}


@pytest.mark.parametrize("kind", HELD)
def test_what_commits_stays_held(shop, kind):
    page(shop, HELD[kind])
    said = shop.tool("click_element", selector="#go")
    assert shop.page("document.title") != "P" and "pay_with_card" in said, said


@pytest.mark.parametrize("kind", FREE_PAGES)
def test_an_everyday_button_goes(shop, kind):
    page(shop, FREE_PAGES[kind])
    said = shop.tool("click_element", selector="#go")
    assert shop.page("document.title") == "P", said
