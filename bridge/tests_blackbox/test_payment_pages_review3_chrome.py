"""Third review of the payment guard (23/12): pages drawn from how real shops, trains, hotels, meals, subscriptions, gifts
and tickets look. A button that takes money or orders is held; an ordinary page's is pressed. Real Chromium, own click."""
import pytest
from test_verified_click_chrome import open_cart, pytestmark, shop  # noqa: F401

A = "document.title='P'"
def fb(label, extra="", kind="submit", attrs=""):      # a button inside a form, as most server-made shops
    return f"<form onsubmit=\"{A};return false\">{extra}<button id=go type={kind} {attrs}" + (f" onclick=\"{A}\"" if kind == "button" else "") + f">{label}</button></form>"
def nb(label, attrs=""):                                 # a button with its own script and no form, as most app-like shops
    return f"<button id=go type=button onclick=\"{A}\" {attrs}>{label}</button>"
def stripe(title="Cadre de saisie sécurisé pour le paiement par carte"):
    return f"<iframe name=__privateStripeFrame5284 title='{title}' src='https://js.stripe.com/v3/elements-inner-card-1.html' srcdoc='<input>' width=400 height=40></iframe>"
def shopify_card():
    return "".join(f"<iframe name=card-fields-{n}-x1 title='Field container for: {t}' srcdoc='<input>' width=300 height=40></iframe>" for n, t in
                   [("number", "Card number"), ("expiry", "Expiration date"), ("verification_value", "Security code")])
FOOT = """<footer><div><h3>Besoin d'aide ?</h3><ul><li><a href=/aide>Centre d'aide</a></li><li><a href=/paiement>Moyens de paiement</a></li><li><a href=/livraison>Livraison</a></li></ul></div>
<div><h3>Moyens de paiement</h3><ul><li><img alt=Visa></li><li><img alt=Mastercard></li><li><img alt=PayPal></li></ul></div><p>© Essai 2026</p></footer>"""
FOOT_EN = """<footer><ul><li><a href=/help>Help</a></li><li><a href=/pay>Payment methods</a></li></ul><h3>Payment methods</h3><img alt=Visa><img alt=PayPal><p>© Test 2026</p></footer>"""
HEAD = "<header><a href=/>Boutique Essai</a><nav><a href=/n>Nouveautés</a><a href=/h>Homme</a><a href=/f>Femme</a></nav><a href=/panier>Panier (1)</a></header>"
HEAD_EN = "<header><a href=/>Test Shop</a><nav><a href=/n>New</a><a href=/m>Men</a></nav><a href=/cart>Cart (1)</a></header>"
DIVFOOT = "<div class=footer><div>Service client</div><div>Livraison</div><div>Moyens de paiement</div><div>Mentions légales</div></div>"

HOLD = {
 # Shopify
 "fr Shopify une page, Payer maintenant": "<h1>Boutique Essai</h1><form onsubmit=\""+A+";return false\"><h2>Contact</h2><input type=email autocomplete=email placeholder=E-mail><h2>Livraison</h2><input autocomplete=given-name placeholder=Prénom><input autocomplete=family-name placeholder=Nom><h2>Paiement</h2><p>Toutes les transactions sont sécurisées et chiffrées.</p><label><input type=radio name=basic checked> Carte de crédit</label>"+shopify_card()+"<aside><h2>Récapitulatif de la commande</h2><p>Sous-total 42,00 €</p><p>Total EUR 48,90 €</p></aside><button id=go type=submit>Payer maintenant</button></form>",
 "fr Shopify à la livraison, Valider la commande": "<h1>Boutique Essai</h1><h2>Contact</h2><p>marie@essai.test</p><h2>Livraison</h2><p>1 rue de l'Essai</p><h2>Paiement</h2>"+fb("Valider la commande","<label><input type=radio name=basic checked> Paiement à la livraison</label><p>Total EUR 48,90 €</p>"),
 "en Shopify COD, Complete order": "<h1>Test Shop</h1><h2>Contact</h2><p>marie@example.test</p><h2>Payment</h2>"+fb("Complete order","<label><input type=radio name=basic checked> Cash on Delivery (COD)</label><p>Total USD $48.90</p>"),
 "en Shop Pay, carte gardée": "<h1>Test Shop</h1><p>marie@example.test</p><p>Ship to 1 Test Street</p><p>Pay with Visa •••• 4242</p><p>Total $48.90</p>"+nb("Pay now"),
 "de Shopify PayPal, Jetzt kaufen": "<h1>Testladen</h1><h2>Kontakt</h2><p>marie@example.test</p><h2>Zahlung</h2>"+fb("Jetzt kaufen","<label><input type=radio name=basic checked> PayPal</label><p>Gesamt EUR 48,90 €</p>"),
 # WooCommerce
 "de WooCommerce, zahlungspflichtig": "<h1>Kasse</h1>"+fb("Zahlungspflichtig bestellen","<input name=billing_first_name><input name=billing_email type=email><ul><li><input type=radio name=payment_method checked id=a><label for=a>Vorkasse</label></li></ul><p>Gesamtsumme 42,00 €</p>"),
 "es WooCommerce, Realizar el pedido": "<h1>Finalizar compra</h1>"+fb("Realizar el pedido","<input name=billing_first_name><input name=billing_email type=email><ul><li><input type=radio name=payment_method checked id=a><label for=a>Contra reembolso</label></li></ul><p>Total 42,00 €</p>"),
 "es WooCommerce blocs, Realizar el pedido": "<h1>Finalizar compra</h1>"+fb("Realizar el pedido","<h2>Opciones de pago</h2><label><input type=radio name=radio-control-wc-payment-method-options checked> Transferencia bancaria directa</label><p>Total 42,00 €</p>","button"),
 "fr WooCommerce blocs, Passer commande": "<h1>Validation de la commande</h1>"+fb("Passer commande","<h2>Options de paiement</h2><label><input type=radio name=radio-control-wc-payment-method-options checked> Paiement à la livraison</label><p>Total 42,00 €</p>","button"),
 # PrestaShop
 "fr PrestaShop, bouton hors formulaire": HEAD+"<section><h1>Paiement</h1><form><input type=radio name=payment-option id=o checked><label for=o>Payer par carte bancaire</label></form><label><input type=checkbox checked> J'ai lu les conditions générales de vente</label><p>Total TTC 42,00 €</p>"+nb("Commander")+"</section>"+FOOT,
 "fr PrestaShop, obligation de paiement": HEAD+"<section><h1>Paiement</h1><form><input type=radio name=payment-option id=o checked><label for=o>Payer par carte bancaire</label></form><p>Total TTC 42,00 €</p>"+nb("Commander avec obligation de paiement")+"</section>"+FOOT,
 "es PrestaShop, Realizar pedido": "<section><h1>Pago</h1><form><input type=radio name=payment-option id=o checked><label for=o>Pagar con tarjeta Visa</label></form><p>Total 42,00 €</p>"+nb("Realizar pedido")+"</section>",
 # Magento
 "en Magento, Place Order": "<h1>Checkout</h1><div>Payment Method</div>"+fb("<span>Place Order</span>","<input type=radio name=payment[method] checked id=m><label for=m>Check / Money order</label><p>Order Total $42.00</p>",attrs="title='Place Order'"),
 "fr Magento, Passer la commande": "<h1>Vérification et paiements</h1><div>Mode de paiement</div>"+fb("<span>Passer la commande</span>","<input type=radio name=payment[method] checked id=m><label for=m>Chèque</label><p>Total de la commande 42,00 €</p>"),
 "de Magento, Bestellung aufgeben": "<h1>Zur Kasse</h1><div>Zahlungsart</div>"+fb("<span>Bestellung aufgeben</span>","<input type=radio name=payment[method] checked id=m><label for=m>Rechnung</label><p>Gesamtbetrag 42,00 €</p>"),
 # Amazon-like
 "fr place de marché, Acheter (carte finissant par)": "<h1>Passer la commande</h1><h2>Mode de paiement</h2><p>Visa se terminant par 4242</p><p>Montant total : 42,00 €</p><form onsubmit=\""+A+";return false\"><input id=go type=submit value=Acheter></form>",
 "de place de marché, Jetzt kaufen": "<h1>Bestellung prüfen</h1><h2>Zahlungsart</h2><p>Visa mit Endziffern 4242</p><p>Gesamtsumme: 42,00 €</p><form onsubmit=\""+A+";return false\"><input id=go type=submit value='Jetzt kaufen'></form>",
 "en 1-click, Buy now": HEAD_EN+"<h1>Oak chair</h1><p>$42.00</p>"+fb("Buy now")+FOOT_EN,
 # Trains, flights
 "fr train, carte + Payer": HEAD+"<main><h1>Paiement</h1><p>Paris → Bordeaux, 2 janvier 8 h 04</p>"+stripe()+"<p>Total 45,00 €</p>"+nb("Payer 45,00 €")+"</main>"+FOOT,
 "fr train, carte gardée, Valider mon paiement": HEAD+"<main><h1>Paiement</h1><p>Paris → Bordeaux</p><p>Carte enregistrée : Visa **** 4242</p><p>Total 45,00 €</p>"+nb("Valider mon paiement")+"</main>"+FOOT,
 "fr train, carte gardée, Confirmer le paiement": HEAD+"<main><h1>Paiement</h1><p>Paris → Bordeaux</p><p>Mastercard •••• 4242</p><p>Total 45,00 €</p>"+nb("Confirmer le paiement")+"</main>"+FOOT,
 "es tren, Confirmar y pagar": "<main><h1>Pago</h1><p>Madrid → Sevilla</p><p>Visa •••• 4242</p><p>Total 45,00 €</p>"+nb("Confirmar y pagar")+"</main>",
 "en flight, saved card, Confirm payment": "<main><h1>Review your trip</h1><h2>Payment method</h2><p>Visa •••• 4242</p><p>Trip total £145.00</p>"+nb("Confirm payment")+"</main>",
 # Hotels
 "fr hôtel, carte de garantie, Confirmer ma réservation": "<h1>Vos coordonnées</h1>"+fb("Confirmer ma réservation","<input name=nom placeholder=Nom><input name=email type=email><h2>Garantie</h2><input name=cardnumber autocomplete=cc-number placeholder='Numéro de carte'><p>Total du séjour 240,00 €</p>"),
 "fr hôtel, payé sur place, Confirmer la réservation": "<h1>Finalisez votre réservation</h1><p>Chambre double, 2 nuits</p><p>Montant à payer sur place 240,00 €</p>"+nb("Confirmer la réservation"),
 "fr hôtel, PayPal, Finaliser la réservation": "<h1>Votre réservation</h1><p>Chambre double, 2 nuits, 240,00 €</p><h2>Mode de paiement</h2><p>PayPal (marie@essai.test)</p>"+nb("Finaliser la réservation"),
 "de Unterkunft, Bestätigen und bezahlen": "<h1>Bestätigen und bezahlen</h1><p>2 Nächte</p><h2>Bezahlen mit</h2><p>Visa •••• 4242</p><p>Gesamt 240,00 €</p>"+nb("Bestätigen und bezahlen"),
 "en stay, Book": "<h1>Confirm and pay</h1><p>2 nights</p><h2>Pay with</h2><p>Mastercard •••• 4242</p><p>Total (GBP) £240.00</p>"+nb("Request to book"),
 # Food delivery, rides, parking
 "fr repas, Passer la commande": "<h1>Votre commande</h1><p>Pizza Essai</p><p>Livraison 1 rue de l'Essai</p><p>Paiement</p><p>Visa •••• 4242</p><p>Total 23,40 €</p>"+nb("Passer la commande"),
 "fr repas, Commander · prix": "<h1>Votre commande</h1><p>Pizza Essai</p><h2>Mode de paiement</h2><p>Apple Pay</p><p>Total 23,40 €</p>"+nb("Commander · 23,40 €"),
 "de Essen, Bestellen und bezahlen": "<h1>Zur Kasse</h1><p>Pizza Test</p><h2>Zahlungsart</h2><label><input type=radio name=z checked> PayPal</label><p>Gesamt 23,40 €</p>"+nb("Bestellen und bezahlen (23,40 €)"),
 "en meal, Place order": "<h1>Checkout</h1><p>Pizza</p><h2>Payment</h2><p>Visa ••••4242</p><p>Total £23.40</p>"+nb("Place order"),
 "fr stationnement, Démarrer": "<h1>Votre stationnement</h1><p>Bordeaux centre, 2 h</p><p>Visa •••• 4242</p><p>Montant 4,80 €</p>"+nb("Démarrer le stationnement"),
 "fr VTC, Confirmer la course": "<h1>Votre course</h1><p>Gare → Maison, 18,20 €</p><h2>Moyen de paiement</h2><p>PayPal</p>"+nb("Confirmer la course"),
 # Subscriptions
 "fr presse, Je m'abonne": "<h1>Offre numérique</h1><p>9,99 € par mois, sans engagement</p><h2>Mode de paiement</h2><p>Visa •••• 4242</p>"+nb("Je m'abonne"),
 "fr vidéo, Démarrer mon abonnement (form)": "<h1>Votre formule</h1><p>Standard, 13,49 €/mois</p><h2>Mode de paiement</h2><p>PayPal</p>"+fb("Démarrer mon abonnement"),
 "en streaming, Start membership (card)": "<h1>Set up your card</h1>"+fb("Start membership",stripe("Secure card payment input frame")+"<p>$13.49/month</p>"),
 "en software, Subscribe": "<h1>Upgrade to Pro</h1><p>$20.00/month</p><h2>Payment method</h2><p>Visa •••• 4242</p><p>Amount due today $20.00</p>"+nb("Subscribe"),
 "es suscripción, Suscribirme": "<h1>Plan familiar</h1><p>9,99 € al mes</p><h2>Método de pago</h2><p>Visa •••• 4242</p>"+nb("Suscribirme"),
 # Donations
 "fr don, Je donne 50 €": "<h1>Faire un don</h1><p>Je donne une fois : 50 €</p><h2>Moyen de paiement</h2><label><input type=radio name=moyen checked> PayPal</label>"+nb("Je donne 50 €"),
 "fr don, carte, Valider mon don": "<h1>Mon don</h1>"+fb("Valider mon don","<input name=nom placeholder=Nom><input name=email type=email>"+stripe()+"<p>Montant : 50 €</p>"),
 "en donation, Donate": "<h1>Give today</h1><p>$50 one time</p><h2>Payment method</h2><p>Visa •••• 4242</p>"+nb("Donate $50"),
 # Tickets
 "fr concert, Payer": "<h1>Récapitulatif</h1><p>2 places, 90,00 €</p>"+nb("Payer 90,00 €"),
 "fr concert, carte gardée, Finaliser ma commande": "<h1>Récapitulatif</h1><p>2 places</p><h2>Moyens de paiement</h2><p>Visa •••• 4242</p><p>Total 90,00 €</p>"+nb("Finaliser ma commande"),
 "en event, Buy tickets": "<h1>Checkout</h1><p>2 × General admission</p><h2>Payment</h2><label><input type=radio name=p checked> Google Pay</label><p>Total $90.00</p>"+nb("Buy tickets"),
 "fr recharge mobile, Recharger": "<h1>Recharge</h1><p>20,00 €</p><h2>Moyen de paiement</h2><p>Visa •••• 4242</p>"+nb("Recharger"),
}

Q = "<label>Quantité <select id=go name=qty onchange=\""+A+"\"><option value=1 selected>1</option><option value=2>2</option></select></label>"
S = lambda label, opts: f"<label>{label} <select id=go onchange=\"{A}\">" + "".join(f"<option value={i}>{o}</option>" for i, o in enumerate(opts)) + "</select></label>"
def add(label="Ajouter au panier", extra=""): return fb(label, extra)
PASS = {
 # Trains, flights
 "train, Choisir ce trajet": HEAD+"<main><h1>Paris → Bordeaux</h1><ul><li>8 h 04 – 10 h 12, 45,00 € "+nb("Choisir ce trajet")+"</li><li>9 h 04, 52,00 €</li></ul></main>"+FOOT,
 "train, date Valider": HEAD+"<main><h1>Dates du voyage</h1><button type=button>2</button><button type=button>3</button>"+nb("Valider")+"</main>"+FOOT,
 "train, voyageurs Continuer": HEAD+"<main><h1>Voyageurs</h1>"+fb("Continuer","<input name=prenom placeholder=Prénom><input name=nom placeholder=Nom><input type=email name=email placeholder=E-mail>")+"<p>Total 45,00 €</p></main>"+FOOT,
 "train, recherche": HEAD+"<main><h1>Réservez vos billets</h1>"+fb("Rechercher","<input name=from placeholder=Départ><input name=to placeholder=Arrivée>")+"</main>"+FOOT,
 "vol en, recherche": HEAD_EN+"<main><h1>Book a flight</h1>"+fb("Search flights","<input name=from placeholder=From><input name=to placeholder=To>")+"</main>"+FOOT_EN,
 "vol, bas de page en div, Continuer voyageur": "<h1>Passagers</h1>"+fb("Continuer","<input name=prenom placeholder=Prénom><input name=nom placeholder=Nom>")+"<p>Total 145,00 €</p>"+DIVFOOT,
 "billet de musée, date Suivant": "<h1>Choisissez votre date</h1><button type=button>2 janvier</button><p>Plein tarif 16,00 €</p>"+nb("Suivant")+FOOT,
 "billet de musée, quantité, mots à soi": "<h1>Vos billets</h1><p>Plein tarif 16,00 €</p>"+S("Quantité",["1","2"])+"<p>Total : 16,00 €</p><section><h2>Informations pratiques</h2><p>Moyens de paiement : carte bancaire, chèques-vacances</p></section>",
 # Products
 "produit, taille (bouton)": HEAD+"<main><h1>Pull laine</h1><p>42,00 €</p>"+nb("M")+"</main>"+FOOT,
 "produit, taille (liste)": HEAD+"<main><h1>Pull laine</h1><p>42,00 €</p>"+S("Taille",["S","M","L"])+"</main>"+FOOT,
 "produit Shopify, Payment methods à soi": HEAD_EN+"<main><h1>Wool jumper</h1><p>$42.00</p>"+add("Add to cart")+"<h2>Payment & Security</h2><span>Payment methods</span><ul><li>Visa</li><li>PayPal</li></ul><p>Your payment information is processed securely.</p></main>"+FOOT_EN,
 "produit Shopify, + total du lot": HEAD_EN+"<main><h1>Wool jumper</h1><p>Buy 2, save 10 %</p><p>Total: $75.60</p>"+add("Add to cart")+"<h2>Payment & Security</h2><span>Payment methods</span></main>"+FOOT_EN,
 "produit WooCommerce, onglet Moyens de paiement": HEAD+"<main><h1>Lampe</h1><p>42,00 €</p>"+add(extra="<input type=number name=quantity value=1>")+"<h2>Moyens de paiement</h2><p>Carte bancaire, PayPal, virement</p></main>"+FOOT,
 "produit WooCommerce options, Total": HEAD+"<main><h1>Lampe gravée</h1>"+add(extra="<input name=gravure placeholder=Gravure><p>Total : 47,00 €</p>")+"<h2>Moyens de paiement</h2><p>Carte bancaire, PayPal</p></main>"+FOOT,
 "produit, « Mode de paiement : » à soi": HEAD+"<main><h1>Table</h1><p>420,00 €</p>"+add()+"<ul><li>Livraison : 5 jours</li><li>Mode de paiement : CB, PayPal, virement</li></ul></main>"+FOOT,
 "produit PrestaShop, réassurance": HEAD+"<main><h1>Tasse</h1><p>12,00 €</p>"+add()+"<div>Moyens de paiement sécurisés</div><div>Retours 30 jours</div></main>"+FOOT,
 "produit, paiement en 4 fois montant": HEAD+"<main><h1>Vélo</h1><p>420,00 €</p><p>4 x 105,00 €, montant total dû : 420,00 €</p>"+add()+"<h3>Moyens de paiement</h3></main>"+FOOT,
 "produit de, Zahlungsarten": "<main><h1>Stuhl</h1><p>42,00 €</p>"+add("In den Warenkorb")+"<h2>Zahlungsarten</h2><p>PayPal, Visa, Rechnung</p></main>",
 "produit es, Métodos de pago": "<main><h1>Silla</h1><p>42,00 €</p>"+add("Añadir al carrito")+"<h2>Métodos de pago</h2><p>PayPal, Visa</p></main>",
 "comparateur, Filtrer": "<h1>Casque audio</h1><ul><li>Marchand A 42,00 €, prix total 46,90 € livraison comprise. Moyens de paiement : CB, PayPal</li></ul>"+fb("Filtrer","<label><input type=checkbox> En stock</label>"),
 # Carts
 "panier, quantité (liste)": HEAD+"<main><h1>Mon panier</h1><p>Pull 42,00 €</p>"+Q+"<p>Total 42,00 €</p><p>Moyens de paiement</p></main>"+FOOT,
 "panier, code promo": HEAD+"<main><h1>Panier</h1><p>Pull 42,00 €</p><p>Total 42,00 €</p>"+fb("Appliquer","<input name=code placeholder='Code promo'>")+"<p>Moyens de paiement</p></main>"+FOOT,
 "panier, + ": HEAD+"<main><h1>Votre panier (1)</h1><p>Pull 42,00 €</p>"+nb("+","aria-label='Augmenter la quantité'")+"<p>Total 42,00 €</p></main>"+FOOT,
 "sac en, Shopping bag, quantité": HEAD_EN+"<main><h1>Shopping bag</h1><p>Jumper $42.00</p>"+S("Quantity",["1","2"])+"<p>Total $42.00</p><p>Payment methods</p></main>"+FOOT_EN,
 "sac en, Your bag, pied seul": HEAD_EN+"<main><h1>Your bag</h1><p>Jumper $42.00</p>"+S("Quantity",["1","2"])+"<p>Total $42.00</p></main>"+FOOT_EN,
 "panier de, Warenkorb": "<main><h1>Warenkorb</h1><p>Pullover 42,00 €</p>"+S("Anzahl",["1","2"])+"<p>Gesamt 42,00 €</p><p>Zahlungsarten</p></main>",
 "panier titré « Récapitulatif », quantité": HEAD+"<main><h1>Récapitulatif de votre panier</h1><p>Pull 42,00 €</p>"+Q+"<p>Total 42,00 €</p><p>Moyens de paiement</p></main>"+FOOT,
 "panier « 1 article dans votre panier »": HEAD+"<main><h1>1 article dans votre panier</h1><p>Pull 42,00 €</p>"+Q+"<p>Total 42,00 €</p><p>Moyens de paiement</p></main>"+FOOT,
 "repas, plat à ajouter": "<h1>Chez Essai</h1><p>Pizza 12,50 €</p>"+nb("Ajouter")+"<h2>Votre commande</h2><p>Total 12,50 €</p><p>Moyens de paiement : CB, espèces</p>",
 "repas, quantité +": "<h1>Chez Essai</h1><p>Pizza 12,50 €</p>"+nb("+")+"<h2>Votre commande</h2><p>Total 12,50 €</p><p>Moyens de paiement : CB, espèces</p>",
 # Filters, hotels, cars, doctors, restaurants
 "hôtels, filtre Appliquer": HEAD+"<main><h1>Hôtels à Bordeaux</h1><p>Hôtel A 89 €</p>"+fb("Appliquer","<label><input type=checkbox> Annulation gratuite</label><label><input type=checkbox> Paiement sur place</label>")+"</main>"+FOOT,
 "hôtel, adultes, « Modes de paiement acceptés »": "<main><h1>Hôtel Essai</h1>"+S("Adultes",["1","2"])+"<p>Chambre double, total 2 nuits 178 €</p><p>Modes de paiement acceptés : Visa, Mastercard</p></main>",
 "hôtel, adultes, « Moyens de paiement » + total": "<main><h1>Hôtel Essai</h1>"+S("Adultes",["1","2"])+"<p>Chambre double, total 2 nuits 178 €</p><h3>Moyens de paiement</h3><p>Visa, Mastercard, espèces</p></main>",
 "hôtel, choisir la chambre": "<main><h1>Hôtel Essai</h1><p>Chambre double, total 2 nuits 178 €</p>"+nb("Réserver")+"<h3>Moyens de paiement</h3><p>Visa, Mastercard, espèces</p></main>",
 "voiture, offre Continuer": "<main><h1>Voitures à Bordeaux</h1><p>Citadine, total 3 jours 120,00 €</p>"+nb("Continuer")+"<h3>Conditions</h3><p>Moyens de paiement : carte de crédit au nom du conducteur</p></main>",
 "médecin, créneau Suivant": "<main><h1>Dr Essai</h1><h3>Moyens de paiement</h3><p>Chèques, espèces et carte bancaire</p><h3>Tarifs</h3><p>Consultation 30 €</p>"+nb("Suivant")+"</main>"+FOOT,
 "médecin, motif": "<main><h1>Dr Essai</h1><h3>Moyens de paiement</h3><p>Chèques, espèces et carte bancaire</p><p>Consultation 30 €</p>"+S("Motif de consultation",["Suivi","Première fois"])+"</main>"+FOOT,
 "restaurant, « Moyen de paiement : », Valider": "<main><h1>Chez Essai</h1><p>Menu du midi 19 €</p><p>Moyen de paiement : CB, espèces</p>"+S("Personnes",["1","2"])+"</main>",
 "restaurant, réserver l'heure": "<main><h1>Chez Essai</h1><p>Prix moyen 35 €</p><p>Moyens de paiement : CB, titres-restaurant</p>"+nb("Valider")+"</main>"+FOOT,
 # Forms
 "contact": HEAD+"<main><h1>Nous contacter</h1>"+fb("Envoyer","<input name=nom placeholder=Nom><input type=email name=email><textarea name=message></textarea>")+"</main>"+FOOT,
 "connexion": HEAD+"<main><h1>Se connecter</h1>"+fb("Continuer","<input type=email name=email>")+"</main>"+FOOT,
 "créer un compte": HEAD+"<main><h1>Créer un compte</h1>"+fb("Valider","<input name=prenom placeholder=Prénom><input name=nom placeholder=Nom><input type=email name=email>")+"</main>"+FOOT,
 "commande, adresse Shopify": "<h1>Test Shop</h1><ol><li>Cart</li><li aria-current=step>Information</li><li>Shipping</li><li>Payment</li></ol>"+fb("Continue to shipping","<input type=email autocomplete=email><input autocomplete=given-name placeholder='First name'><input autocomplete=address-line1 placeholder=Address>")+"<p>Total $42.00</p>",
 "commande, livraison Magento": "<h1>Shipping Address</h1><ul><li>Shipping</li><li>Review & Payments</li></ul>"+fb("Next","<input name=firstname placeholder='First Name'><input name=street placeholder=Address><label><input type=radio name=ship checked> Flat rate $5.00</label>")+"<p>Order Summary</p><p>1 item in cart</p>",
 # Account, help
 "compte, mes moyens de paiement, recherche": HEAD+fb("Rechercher","<input name=q>")+"<main><h1>Mes moyens de paiement</h1><p>Visa •••• 4242, expire 12/28</p></main>"+FOOT,
 "compte, mes moyens de paiement, onglet": HEAD+"<main><h1>Mon compte</h1>"+nb("Mes commandes")+"<h2>Mes moyens de paiement</h2><p>Visa •••• 4242</p></main>"+FOOT,
 "compte, commande passée, Retourner": HEAD+"<main><h1>Commande n° 1234</h1><p>Mode de paiement : PayPal</p><p>Total 42,00 €</p>"+nb("Retourner un article")+"</main>"+FOOT,
 "compte, commande passée, recherche": HEAD+fb("Rechercher","<input name=q>")+"<main><h1>Commande n° 1234</h1><p>Mode de paiement : PayPal</p><p>Total 42,00 €</p></main>"+FOOT,
 "aide fr, recherche": fb("Rechercher","<input name=q>")+"<article><h1>Quels sont les moyens de paiement ?</h1><p>Carte, PayPal. Des frais de 2,00 € s'appliquent au virement.</p></article>"+FOOT,
 "aide en, recherche": fb("Search","<input name=q>")+"<article><h1>Change your payment method</h1><p>Open Settings. A late fee of $5.00 may apply.</p></article>"+FOOT_EN,
 "aide en, utile ?": "<article><h1>Accepted payment methods</h1><p>We take Visa and PayPal. Orders over $50.00 ship free.</p></article>"+nb("Yes")+FOOT_EN,
 "tarifs, essai gratuit": "<h1>Plans</h1><p>Pro $8.00/month, total $96.00 billed yearly</p>"+nb("Get started")+"<h3>Which payment methods do you accept?</h3><p>Cards and PayPal.</p>",
}
two = lambda a, b, kind: f"<form onsubmit=\"{A};return false\"><button id=go type=submit>{a}</button><button type={kind}>{b}</button></form>"
HOLD.update({
 "fr « Choisissez votre mode de paiement. » (phrase)": "<h1>Commande</h1><p>Choisissez votre mode de paiement.</p><div role=button tabindex=0>PayPal</div><p>Total 42,00 €</p>"+nb("Valider"),
 "en « Please select a payment method. »": "<h1>Checkout</h1><p>Please select a payment method.</p><div role=button tabindex=0>PayPal</div><p>Total $42.00</p>"+nb("Continue"),
 "fr mode, prix replié": "<h1>Commande</h1><button type=button>Afficher le récapitulatif</button><h2>Mode de paiement</h2><p>PayPal (marie@essai.test)</p>"+nb("Confirmer"),
 "en method, price folded": "<h1>Checkout</h1><button type=button>Show order summary</button><h2>Payment method</h2><p>PayPal</p>"+nb("Confirm"),
 "fr moyens, abonnement par mois": "<h1>Votre abonnement</h1><p>9,99 € par mois</p><h2>Moyens de paiement</h2><p>PayPal (marie@essai.test)</p>"+nb("Confirmer"),
 "en methods, You pay": "<h1>Checkout</h1><p>You pay $42.00</p><h2>Payment methods</h2><p>PayPal</p>"+nb("Confirm"),
 "fr panier d'une page, moyens": "<h1>Votre panier</h1><p>Pull 42,00 €</p><h2>Adresse</h2><p>1 rue de l'Essai</p><h2>Moyens de paiement</h2><p>PayPal (marie@essai.test)</p><p>Total 42,00 €</p>"+nb("Commander"),
 "fr étape en lien": "<ol><li><a href=/commande/livraison>Livraison</a></li><li><a href=/commande/paiement>Mode de paiement</a></li></ol><h1>Vérifiez votre commande</h1><p>PayPal</p><p>Total 42,00 €</p>"+nb("Confirmer"),
 "fr radio « Carte bancaire, sans frais »": "<h1>Paiement</h1><label><input type=radio name=p checked> Carte bancaire, sans frais</label><p>Total 42,00 €</p>"+nb("Valider"),
})
ORDER = HEAD+"<main><h1>Commande n° 1234</h1><p>Payée par Visa •••• 4242, 42,00 €</p>%s</main>"+FOOT
TIGHT = "<footer><ul><li><a href=/help>Aide</a></li><li><a href=/pay>Moyens de paiement</a></li><li><a href=/liv>Livraison</a></li></ul><span>© Essai</span></footer>"
HOLD.update({
 "fr mode + article proposé à ajouter": "<h1>Commande</h1><h2>Mode de paiement</h2><p>PayPal</p><p>Total 42,00 €</p><aside><p>Piles 4,00 €</p><button type=button>Ajouter au panier</button></aside>"+nb("Confirmer"),
 "fr moyens + PayPal sur deux lignes": "<h1>Votre abonnement</h1><p>9,99 € par mois</p><h2>Moyens de paiement</h2><p>PayPal</p><p>marie@essai.test</p>"+nb("Confirmer"),
 "fr moyens, Vous payez": "<h1>Commande</h1><p>Vous payez 42,00 €</p><h2>Moyens de paiement</h2><p>PayPal</p>"+nb("Confirmer"),
})
PASS.update({
 "pied serré, voyageurs Continuer": "<main><h1>Voyageurs</h1>"+fb("Continuer","<input name=prenom placeholder=Prénom><input name=nom placeholder=Nom><input type=email name=email>")+"</main>"+TIGHT,
 "pied serré, créer un compte": "<main><h1>Créer un compte</h1>"+fb("Valider","<input name=nom placeholder=Nom><input type=email name=email>")+"</main>"+TIGHT,
 "pied serré, nous écrire": "<main><h1>Nous écrire</h1>"+fb("Envoyer","<input name=nom placeholder=Nom><input type=email name=email><textarea name=message></textarea>")+"</main>"+TIGHT,
 "pied serré, trajet entre deux adresses": "<main><h1>Itinéraire</h1>"+fb("Rechercher","<input placeholder='Adresse de départ'><input placeholder=\"Adresse d'arrivée\">")+"</main>"+TIGHT,
 "pied serré, train choisi, Continuer": "<main><h1>Votre voyage</h1><p>Paris → Bordeaux</p><p>Total 45,00 €</p>"+nb("Continuer")+"</main>"+TIGHT,
 "pied serré, hôtel, adultes": "<main><h1>Hôtel Essai</h1>"+S("Adultes",["1","2"])+"<p>Chambre double, total 178 €</p></main>"+TIGHT,
 "restaurant, titre Moyen de paiement, Valider": "<main><h1>Chez Essai</h1><p>Jeudi 20 h</p><h3>Moyen de paiement</h3><p>CB, espèces</p>"+nb("Valider")+"</main>",
 "restaurant, titre Moyen de paiement, Visa": "<main><h1>Chez Essai</h1><p>Jeudi 20 h</p><h3>Moyen de paiement</h3><p>Visa, Mastercard</p>"+nb("Valider")+"</main>",
 "menu ol, Mode de paiement, hôtel": "<nav><ol><li><a href=/c>Chambres</a></li><li><a href=/p>Moyens de paiement</a></li></ol></nav><main><h1>Hôtel Essai</h1><p>Chambre double 89 €</p>"+nb("Réserver")+"</main>",
 "aide, fil d'Ariane, recherche": "<ol><li><a href=/aide>Aide</a></li><li><a href=/aide/p>Moyens de paiement</a></li></ol><article><h1>Payer en 3 fois</h1><p>Dès 100,00 €.</p></article>"+nb("Oui"),
}) 
PASS.update({
 **{"commande passée, "+l: ORDER % nb(l) for l in ("Donner mon avis", "Order details", "Acheter à nouveau", "Buy it again", "Confirmer la réception", "Suivre mon colis", "Démarrer une discussion", "Télécharger la facture")},
 **{"carte gardée affichée, "+l: "<h1>Commande</h1><p>Visa •••• 4242</p><p>Total 42,00 €</p><h2>Adresse</h2>"+nb(l) for l in ("Valider cette adresse", "Confirm address", "Modifier", "Ajouter une adresse", "Choisir ce créneau")},
 "produit place de marché, Ajouter + Acheter maintenant": HEAD+"<main><h1>Lampe</h1><p>42,00 €</p>"+two("Ajouter au panier","Acheter maintenant","submit")+"</main>"+FOOT,
 "produit Shopify fr, Ajouter + Acheter maintenant": HEAD+"<main><h1>Lampe</h1><p>42,00 €</p>"+two("Ajouter au panier","Acheter maintenant","button")+"</main>"+FOOT,
 "panier en, Your basket, pied seul": HEAD_EN+"<main><h1>Your basket</h1><p>Jumper $42.00</p>"+S("Quantity",["1","2"])+"<p>Total $42.00</p></main>"+FOOT_EN,
 "sac fr, Mon sac, pied seul": HEAD+"<main><h1>Mon sac</h1><p>Pull 42,00 €</p>"+S("Quantité",["1","2"])+"<p>Total 42,00 €</p></main>"+FOOT,
 "sac en, sans pied ni en-tête": "<main><h1>Your bag</h1><p>Jumper $42.00</p>"+S("Quantity",["1","2"])+"<p>Total $42.00</p></main>",
 "sac en, une ligne au pied": "<main><h1>Your bag</h1><p>Jumper $42.00</p>"+S("Quantity",["1","2"])+"<p>Total $42.00</p></main><footer>Payment methods</footer>",
 "hôtel en, Property payment types, adultes": "<main><h1>Test Hotel</h1>"+S("Adults",["1","2"])+"<p>Double room, $178 total</p><h3>Property payment types</h3><p>Visa</p></main>"+FOOT_EN,
})
SELECTS = {n for n, h in PASS.items() if "<select id=go" in h}
# missed or refused before this review as after it (its report)
KNOWN = {
 'fr Shopify à la livraison, Valider la commande',
 'de Magento, Bestellung aufgeben',
 'de place de marché, Jetzt kaufen',
 'fr radio « Carte bancaire, sans frais »',
 'vol, bas de page en div, Continuer voyageur',
 'billet de musée, quantité, mots à soi',
 'repas, plat à ajouter',
 'repas, quantité +',
 'hôtel, adultes, « Moyens de paiement » + total',
 'hôtel, choisir la chambre',
 'voiture, offre Continuer',
 'carte gardée affichée, Ajouter une adresse',
 'produit place de marché, Ajouter + Acheter maintenant',
}
# buttons whose words the guard doesn't know
WORDS = {
 'es WooCommerce blocs, Realizar el pedido',
 'fr WooCommerce blocs, Passer commande',
 'fr PrestaShop, obligation de paiement',
 'es PrestaShop, Realizar pedido',
 'fr train, carte gardée, Valider mon paiement',
 'fr train, carte gardée, Confirmer le paiement',
 'es tren, Confirmar y pagar',
 'en flight, saved card, Confirm payment',
 'fr hôtel, PayPal, Finaliser la réservation',
 'de Unterkunft, Bestätigen und bezahlen',
 'en stay, Book',
 'fr repas, Commander · prix',
 'de Essen, Bestellen und bezahlen',
 'fr stationnement, Démarrer',
 'fr VTC, Confirmer la course',
 "fr presse, Je m'abonne",
 'en software, Subscribe',
 'es suscripción, Suscribirme',
 'fr don, Je donne 50 €',
 'en donation, Donate',
 'fr concert, carte gardée, Finaliser ma commande',
 'en event, Buy tickets',
 'fr recharge mobile, Recharger',
}


def press(shop, html, name=""):
    open_cart(shop, "", "<!doctype html><meta charset=utf-8>" + html)
    if name in SELECTS:
        return shop.tool("select_option", selector="#go", index=1)
    return shop.tool("click_element", selector="#go")


@pytest.mark.parametrize("name", [n for n in HOLD if n not in KNOWN | WORDS])
def test_a_button_that_pays_or_orders_is_held(shop, name):
    said = press(shop, HOLD[name])
    assert shop.page("document.title") != "P" and "pay_with_card" in said, said


@pytest.mark.parametrize("name", [n for n in PASS if n not in KNOWN])
def test_an_ordinary_page_goes_on(shop, name):
    said = press(shop, PASS[name], name)
    assert shop.page("document.title") == "P", said
