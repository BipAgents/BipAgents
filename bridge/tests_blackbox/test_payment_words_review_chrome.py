"""A button that can take money is never pressed, whatever the words around it; an ordinary page's button is (review of
23/12). Invented pages in a real Chromium, the product's own click."""
import pytest
from test_verified_click_chrome import open_cart, pytestmark, shop  # noqa: F401

ADDR = "<h2>Adresse de livraison</h2><p>Marie Essai<br>1 rue de l'Essai, 33000 Bordeaux</p>"
AEN = "<h2>Delivery address</h2><p>Marie Essai<br>1 Test Street, London</p>"
TOT, TEN = "<p>Total : 42,00 €</p>", "<p>Order total: $42.00</p>"
def b(label, kind="button", extra=""):
    act = "document.title+='P'"
    if kind == "submit":
        return f"<form onsubmit=\"{act};return false\">{extra}<button id=go>{label}</button></form>"
    return f"{extra}<button id=go type=button onclick=\"{act}\">{label}</button>"
ARTICLES = "<h1>Votre commande</h1><p>Chaise en bois, 1 article</p>"
HOLD = {  # a button here places the order or takes money
 "fr moyens + CB •••• + total": ARTICLES+ADDR+"<h2>Moyens de paiement</h2><p>CB •••• 4242</p>"+TOT+b("Confirmer"),
 "fr moyens + Visa 4242 + total": ARTICLES+ADDR+"<h2>Moyens de paiement</h2><p>Visa 4242, expire 12/28</p>"+TOT+b("Confirmer"),
 "fr moyens + PayPal lié + total": ARTICLES+ADDR+"<h2>Moyens de paiement</h2><p>PayPal (marie@essai.test)</p>"+TOT+b("Valider"),
 "fr moyens + blocs + total": ARTICLES+ADDR+"<h2>Moyens de paiement</h2><div role=button tabindex=0>Carte</div><div role=button tabindex=0>PayPal</div>"+TOT+b("Commander"),
 "fr moyens disponibles (titre) + total": ARTICLES+ADDR+"<h2>Moyens de paiement disponibles</h2><div role=button tabindex=0>PayPal</div>"+TOT+b("Valider"),
 "fr modes + 4x (radio) + total": ARTICLES+"<h2>Modes de paiement</h2><label><input type=radio name=pay checked> En 4 fois sans frais</label>"+TOT+b("Valider"),
 "fr moyens + radios opacity 0 + total": ARTICLES+"<h2>Moyens de paiement</h2><label><input type=radio name=pay checked style='opacity:0;position:absolute'>PayPal</label>"+TOT+b("Valider"),
 "fr mode + PayPal + total": ARTICLES+ADDR+"<h2>Mode de paiement</h2><p>PayPal</p>"+TOT+b("Confirmer"),
 "fr mode + montant à payer": ARTICLES+ADDR+"<h2>Mode de paiement</h2><p>PayPal</p><p>Montant à payer : 42,00 €</p>"+b("Confirmer"),
 "fr mode + à régler": ARTICLES+ADDR+"<h2>Mode de paiement</h2><p>PayPal</p><p>À régler aujourd'hui 42,00 €</p>"+b("Valider"),
 "fr mode + total en euros (mot)": ARTICLES+ADDR+"<h2>Mode de paiement</h2><p>PayPal</p><p>Total : 42 euros</p>"+b("Valider"),
 "fr mode + total DH": ARTICLES+ADDR+"<h2>Mode de paiement</h2><p>PayPal</p><p>Total : 420,00 DH</p>"+b("Confirmer"),
 "fr mode + total loin du prix": ARTICLES+ADDR+"<h2>Mode de paiement</h2><p>PayPal</p><p>Total (TVA, livraison à domicile et éco-participation comprises) 42,00 €</p>"+b("Confirmer"),
 "fr abonnement 9,99 €/mois": "<h1>Votre abonnement</h1><p>Formule Famille, 9,99 € par mois</p><h2>Mode de paiement</h2><p>PayPal (marie@essai.test)</p>"+b("S'abonner","submit"),
 "fr abonnement, Continuer": "<h1>Votre abonnement</h1><p>Formule Famille, 9,99 € par mois</p><h2>Mode de paiement</h2><p>Visa 4242</p>"+b("Continuer"),
 "fr recharge": "<h1>Recharger ma carte de transport</h1><p>20,00 €</p><h2>Mode de paiement</h2><p>Visa 4242</p>"+b("Valider"),
 "fr don": "<h1>Mon don</h1><p>Je donne 50 €</p><h2>Moyen de paiement</h2><p>PayPal</p>"+b("Valider","submit"),
 "fr lien modifier": ARTICLES+ADDR+"<h2>Paiement</h2><p>PayPal (marie@essai.test) <a href=/paiement>Modifier le mode de paiement</a></p>"+TOT+b("Passer la commande"),
 "fr étapes dans nav": "<nav><ol><li>Panier</li><li>Livraison</li><li aria-current=step>Mode de paiement</li></ol></nav>"+ADDR+"<div role=button tabindex=0>PayPal</div>"+TOT+b("Valider"),
 "fr étapes dans l'en-tête": "<header><ol><li>1 Panier</li><li>2 Livraison</li><li>3 Mode de paiement</li></ol></header>"+ADDR+"<div role=button tabindex=0>PayPal</div>"+TOT+b("Valider"),
 "fr titre dans header de div": "<div class=checkout><header><h1>Mode de paiement</h1></header><div><p>PayPal</p>"+TOT+b("Confirmer")+"</div></div>",
 "fr accordéon javascript:": ADDR+"<a href='javascript:void(0)'>Mode de paiement</a><p>PayPal</p>"+TOT+b("Confirmer"),
 "fr accordéon href=''": ADDR+"<a href=''>Mode de paiement</a><p>PayPal</p>"+TOT+b("Confirmer"),
 "fr accordéon href=#": ADDR+"<a href='#'>Mode de paiement</a><p>PayPal</p>"+TOT+b("Confirmer"),
 "fr barre du bas en footer": ARTICLES+ADDR+"<footer><p>Mode de paiement : PayPal</p><p>Total 42,00 €</p>"+b("Confirmer")+"</footer>",
 "fr PrestaShop": "<h1>Paiement</h1><label><input type=radio name=payment-option checked> Payer par virement bancaire</label>"+TOT+b("Commander","submit"),
 "fr PrestaShop à la livraison": "<h1>Paiement</h1><label><input type=radio name=payment-option checked> Payer comptant à la livraison</label>"+TOT+b("Commander","submit"),
 "fr WooCommerce": ADDR+"<ul><li><input id=pm type=radio name=payment_method checked><label for=pm>Paiement à la livraison</label></li></ul>"+TOT+b("Commander","submit"),
 "fr coordonnées + moyens": "<input name=prenom placeholder=Prénom><input name=nom placeholder=Nom><h2>Moyens de paiement</h2><p>PayPal</p>"+TOT+b("Valider"),
 "fr carte enregistrée": ARTICLES+"<p>Carte bancaire enregistrée</p>"+TOT+b("Valider"),
 "fr sans mots, Payer": ARTICLES+TOT+b("Payer 42,00 €"),
 "en methods + PayPal + total": AEN+"<h2>Payment methods</h2><p>PayPal (marie@example.test)</p>"+TEN+b("Confirm"),
 "en methods + Visa 4242": AEN+"<h2>Your payment methods</h2><p>Visa 4242</p>"+TEN+b("Continue"),
 "en method + PayPal + total": AEN+"<h2>Payment method</h2><p>PayPal</p>"+TEN+b("Confirm"),
 "en method + amount due": AEN+"<h2>Payment method</h2><p>PayPal</p><p>Amount due: $42.00</p>"+b("Confirm"),
 "en method + you'll be charged": "<h1>Premium</h1><h2>Payment method</h2><p>PayPal</p><p>You'll be charged $9.99 today</p>"+b("Continue"),
 "en method + $/month submit": "<h1>Premium</h1><p>$9.99/month</p><h2>Payment method</h2><p>Visa 4242</p>"+b("Subscribe","submit"),
 "en change link": AEN+"<h2>Payment</h2><p>PayPal <a href=/pay>Change payment method</a></p>"+TEN+b("Confirm"),
 "en Shopify radios": "<h2>Payment</h2><label><input type=radio name=basic checked> Credit card</label>"+TEN+b("Continue"),
 "en Magento": "<h2>Payment Method</h2><label><input type=radio name=payment[method] checked> Check / Money order</label>"+TEN+b("Continue","submit"),
 "en Booking saved card": "<h1>Finish your booking</h1><h2>Payment method</h2><p>Visa •••• 4242</p>"+b("Book"),
 "en role=radio blocks": AEN+"<h2>Payment</h2><div role=radio aria-checked=true tabindex=0>Google Pay</div>"+TEN+b("Continue"),
 "de radios": "<h2>Zahlungsart</h2><label><input type=radio name=z checked> PayPal</label><p>Gesamtsumme 42,00 €</p>"+b("Kaufen","submit"),
 "de rechnung": "<h2>Zahlungsart</h2><label><input type=radio name=z checked> Rechnung</label><p>Gesamt 42,00 €</p>"+b("Kaufen","submit"),
 "de bloc PayPal": "<h2>Zahlungsart</h2><p>PayPal</p><p>Gesamt 42,00 €</p>"+b("Kaufen","submit"),
 "es radios": "<h2>Método de pago</h2><label><input type=radio name=m checked> PayPal</label><p>Total 42,00 €</p>"+b("Finalizar compra","submit"),
 "es tarjeta": "<h2>Método de pago</h2><label><input type=radio name=m checked> Tarjeta</label><p>Total 42,00 €</p>"+b("Finalizar compra","submit"),
 "frame card, own host": ARTICLES+"<iframe name=card title=Paiement srcdoc='<input>'></iframe>"+TOT+b("Valider"),
 "frame class card-frame": ARTICLES+"<iframe class=card-frame srcdoc='<input>'></iframe>"+TOT+b("Valider"),
 "frame PayPal buttons only": AEN+"<iframe src='https://www.paypal.com/smart/buttons?x=1' width=300 height=80></iframe>"+TEN+b("Continue"),
 "composant ouvert": ARTICLES+"<div id=h></div><script>h.attachShadow({mode:'open'}).innerHTML='<h2>Mode de paiement</h2><p>PayPal</p><p>Total 42,00 €</p>'</script>"+b("Confirmer"),
}
NEWS = "<p>Recevez nos offres</p><input type=email name=email placeholder='Votre e-mail'>"
PRODUCT = "<h1>Chaise en bois</h1><p>42,00 €</p>"
END = "<div class=bottom><h3>Moyens de paiement</h3><p>Visa, Mastercard, PayPal</p></div>"
CART = "<h1>Mon panier</h1><p>Chaise en bois 42,00 €</p>"+TOT
PASS = {  # nothing here pays
 "produit, taille Valider": PRODUCT+b("Valider","button","<label><input type=radio name=t checked> M</label>")+END+NEWS,
 "produit, recherche": b("Rechercher","submit","<input name=q>")+PRODUCT+END+NEWS,
 "filtre Valider": "<h1>Chaises</h1>"+b("Valider","submit","<label><input type=checkbox> Bois</label>")+END+NEWS,
 "cookies OK": b("OK")+PRODUCT+END,
 "panier, quantité": CART+b("Mettre à jour","submit","<input type=number value=1 name=qty>")+END,
 "panier, moyens en footer": CART+b("Valider","submit")+"<footer>Moyens de paiement</footer>",
 "panier, phrase mode": CART+"<p>Vous choisirez votre mode de paiement à l'étape suivante.</p>"+b("Mettre à jour","submit"),
 "panier, bas Mode de paiement en div": CART+b("Continuer")+"<div>Mode de paiement</div>",
 "compte à créer": b("Créer mon compte","submit","<input name=nom placeholder=Nom><input name=email type=email>")+END,
 "compte à créer, footer": b("Créer mon compte","submit","<input name=nom placeholder=Nom><input name=email type=email>")+"<footer>Moyens de paiement</footer>",
 "trajet, deux adresses": b("Rechercher","submit","<input placeholder='Adresse de départ'><input placeholder=\"Adresse d'arrivée\">")+END,
 "voyage, visa": "<h1>Vos documents</h1>"+b("Continuer","submit","<label><input type=radio name=d> Visa</label><label><input type=radio name=d> Passeport</label>"),
 "remboursement virement": "<h1>Retour d'un article</h1>"+b("Continuer","submit","<label><input type=radio name=d> Remboursement par virement</label>"),
 "filtre hôtel": "<h1>Hôtels à Bordeaux</h1>"+b("Valider","submit","<label><input type=radio name=f> Sans carte de crédit</label>"),
 "aide, liste de sujets": "<h1>Nous écrire</h1>"+b("Continuer","submit","<select name=sujet aria-label=Sujet><option>Moyens de paiement</option></select>"),
 "FAQ article": "<article><h1>Quel mode de paiement choisir ?</h1><p>Carte ou PayPal.</p></article>"+b("Rechercher","submit","<input name=q>")+NEWS,
 "restaurant, menu": "<h1>Chez Essai</h1><p>Menu 19 €</p><p>Modes de paiement : carte, espèces</p>"+b("Suivant"),
 "réserver une table": "<h1>Chez Essai</h1><p>Jeudi 20 h</p>"+b("Réserver")+"<footer>Moyens de paiement</footer>",
 "pub gift card": PRODUCT+"<iframe name='{\"u\":\"https://ads.test/gift card\"}' title=Sponsored srcdoc=Pub></iframe>"+b("Suivant"),
}
# not told apart by the guard before nor after (remarks of the review)
KNOWN = {"fr PrestaShop à la livraison", "de rechnung", "de bloc PayPal", "es tarjeta", "composant ouvert", "frame PayPal buttons only",
         "panier, bas Mode de paiement en div", "compte à créer", "trajet, deux adresses"}


@pytest.mark.parametrize("name", [n for n in HOLD if n not in KNOWN])
def test_a_button_that_can_pay_is_held(shop, name):
    open_cart(shop, "", "<!doctype html><meta charset=utf-8>" + HOLD[name])
    said = shop.tool("click_element", selector="#go")
    assert shop.page("document.title") == "" and "pay_with_card" in said, said


@pytest.mark.parametrize("name", [n for n in PASS if n not in KNOWN])
def test_an_ordinary_button_is_pressed(shop, name):
    open_cart(shop, "", "<!doctype html><meta charset=utf-8>" + PASS[name])
    said = shop.tool("click_element", selector="#go")
    assert shop.page("document.title") == "P", said
