"""The three-week browser review (21/12) on invented pages in a real Chromium, no model, no site, no card: a frame of
another site no longer costs five seconds, the agent is told what it can't read, a booking is finished once its person
said yes while nothing about paying is loosened, a long letter is written whole, a passenger's title and country are no order."""
import http.server
import json
import threading
import time

import pytest
import test_signup_guard_chrome as browser
from test_form_check_chrome import DEVTOOLS

pytestmark = browser.pytestmark


@pytest.fixture(scope="module")
def shop():
    session = browser.Session(settings=DEVTOOLS)
    try:
        yield session
    finally:
        session.close()


@pytest.fixture(scope="module")
def slow():
    """Another site (localhost) whose pages come after the seconds in their address, « /0.7/widget »."""
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            time.sleep(float(self.path.split("/")[1]))
            body = "<!doctype html><title>Réserver une table</title><p>20:00</p><input id=prenom>".encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield server.server_address[1]
    server.shutdown()


def page(shop, markup, script=""):
    name = f"page-{time.time_ns()}.html"
    (shop.dir / "site" / name).write_text(
        f"<!doctype html><meta charset=utf-8><title>Essai</title><body>{markup}<script>{script}</script>")
    began = time.monotonic()
    answer = shop.tool("navigate", url=f"{shop.base}/{name}")
    return answer, time.monotonic() - began


# --- 1 and 2: frames ---------------------------------------------------------------------------------------------------

LONG = "<h1>Restaurant Essai</h1>" + "<p>Une salle claire, une cuisine de saison, ouverte tous les jours.</p>" * 4


@pytest.mark.parametrize("host", [None, "127.0.0.1", "localhost"])
def test_a_page_with_a_frame_opens_as_fast_as_one_without(shop, slow, host):
    frame = f'<iframe title="Réserver une table" src="http://{host}:{slow}/0/widget" width=500 height=300></iframe>'
    took = []
    for _ in range(3):
        answer, seconds = page(shop, LONG + (frame if host else ""))
        took.append(seconds)
        assert "Une salle claire" in answer, answer
        assert ("Réserver une table" in answer) == bool(host), answer
    print(f"opened with a frame of {host}: {[round(t, 2) for t in took]} s")
    assert sorted(took)[1] < 1.2, took


def test_a_page_which_is_only_a_frame_is_read_once_the_frame_is_there(shop, slow):
    answer, seconds = page(shop, f'<iframe src="http://localhost:{slow}/0.7/widget" width=500 height=300></iframe>')
    assert 0.7 <= seconds < 2.5, (seconds, answer)
    assert f"http://localhost:{slow}/0.7/widget" in answer, answer


def test_what_the_page_itself_is_still_loading_is_waited_for(shop, slow):
    # the page's own request, beside a frame of another site: the words it brings are in the answer
    (shop.dir / "site" / "late.txt").write_text("Le contenu est arrivé")
    answer, _ = page(shop, LONG + f'<div id=late></div><iframe src="http://localhost:{slow}/0/w" width=500 height=300></iframe>',
                     "setTimeout(()=>fetch('/late.txt').then(r=>r.text()).then(t=>late.textContent=t),30)")
    assert "Le contenu est arrivé" in answer, answer


def test_only_frames_a_person_sees_are_named_and_without_their_fragment(shop, slow):
    at = f"http://localhost:{slow}/0"
    answer, _ = page(shop, LONG + f"""<iframe title="Traceur" src="{at}/a" width=1 height=1></iframe>
        <iframe title="Cachée" src="{at}/b" width=500 height=300 style="display:none"></iframe>
        <iframe title="Rendez-vous" src="{at}/c?lieu=7#jeton-secret" width=500 height=300></iframe>""")
    assert "Rendez-vous" in answer and f"{at}/c?lieu=7" in answer, answer
    assert "Traceur" not in answer and "Cachée" not in answer and "jeton-secret" not in answer, answer
    assert "Rendez-vous" in shop.tool("get_page_content"), "read again: still said"


# --- 3: a booking with nothing to pay now ------------------------------------------------------------------------------

FREE = "<h1>Restaurant Essai</h1><p>Réservation gratuite, sans carte bancaire.</p>"
BARE = "<h1>Restaurant Essai</h1><p>Table pour deux, jeudi à 20 h.</p>"
BOOK = "<button id=go type=button onclick=\"window.sent=(window.sent||0)+1\">{}</button>"


def book(shop, words, label="Confirmer la réservation", script=""):
    page(shop, words + BOOK.format(label), script)
    return shop.tool("click_element", selector="#go"), shop.page("window.sent || 0")


def approve(shop):
    """What the bridge writes once the person said yes on the card of the booking the browser noted."""
    asked = json.loads((shop.dir / "booking-asked.json").read_text())[-1]
    (shop.dir / "booking-ok.json").write_text(json.dumps([{"u": asked["u"], "p": asked["p"], "t": time.time()}]))
    return asked


@pytest.mark.parametrize("label", ["Confirmer la réservation", "Book now", "Confirm booking", "Confirm your reservation"])
def test_a_booking_the_page_calls_free_is_finished_after_a_yes(shop, label):
    said, sent = book(shop, FREE, label)
    assert sent == 0 and "confirm_booking" in said, said
    assert approve(shop)["p"] == []
    said = shop.tool("click_element", selector="#go")
    assert shop.page("window.sent || 0") == 1 and "Clicked element." in said, said


@pytest.mark.parametrize("how", ["press_enter", "newline", "key"])
def test_enter_in_a_booking_form_sends_it_once_after_a_yes(shop, how):
    page(shop, FREE + """<form id=f onsubmit="window.sent=(window.sent||0)+1;return false"><label>Prénom <input id=n></label>
        <button>Confirmer la réservation</button></form>""")

    def enter():
        if how == "key":
            return shop.tool("press_key", selector="#n", key="Enter")
        return shop.tool("type_text", selector="#n", text="Sam" + ("\n" if how == "newline" else ""), press_enter=how == "press_enter")

    said = enter()
    assert shop.page("window.sent || 0") == 0 and "confirm_booking" in said, said
    approve(shop)
    enter()
    said = enter()
    assert shop.page("window.sent || 0") == 1 and "confirm_booking" in said, said


def test_a_key_goes_to_the_control_it_names(shop):
    """It went to whatever had the focus: Enter in a field nothing had been typed in did nothing, « Pressed Enter. »."""
    page(shop, """<h1 id=title>Réserver</h1><label>Prénom <input id=n></label><ul role=listbox tabindex=0 id=list></ul>
        <label>Numéro de carte <input id=cc autocomplete=cc-number></label>""")
    shop.page("""var got = []; for (const id of ['n', 'list']) document.getElementById(id).onkeydown = e => got.push(id + ':' + e.key)""")
    shop.tool("press_key", selector="#n", key="A")
    shop.tool("press_key", selector="#list", key="ArrowDown")
    assert shop.page("got") == ["n:A", "list:ArrowDown"] and shop.page("n.value") == "A"
    # a title takes no key: the one that has the focus is read before a character goes to it
    shop.page("cc.focus()")
    said = shop.tool("press_key", selector="#title", key="4")
    assert shop.page("cc.value") == "" and "Pressed" not in said, said


# Each costs or commits, in words, pictures or places a list of words would miss: never pressed on the page's own word.
COMMITS = {
    "absence": FREE + "<p>En cas d'absence, la totalité du menu vous sera demandée.</p>",
    "percent": FREE + "<p>Annulation à moins de 24 h : 50 % du menu dus.</p>",
    "picture": FREE + "<img alt='Acompte de 30 €' width=200 height=40>",
    "field": FREE + "<label>À régler <input readonly value='30,00 €'></label>",
    "style": FREE + "<style>.p::after{content:'30 €'}</style><p class=p>À régler </p>",
    "closed component": FREE + "<div id=h></div><script>h.attachShadow({mode:'closed'}).innerHTML='<p>Total 45 €</p>'</script>",
    "small frame of another site": FREE + "<iframe src='http://localhost:{slow}/0/w' width=110 height=35></iframe>",
    "for some only": "<h1>Musée</h1><p>Réservation gratuite pour les moins de 12 ans.</p><p>2 adultes</p>",
    "nothing today": "<h1>Hôtel</h1><p>Total à payer aujourd'hui : 0 €</p><p>Le solde est à régler sur place.</p>",
    "points": FREE + "<p>Coût : 5 000 points.</p>",
    "English": "<h1>Hotel</h1><p>Free booking.</p><p>The full amount is payable if you cancel.</p>",
    "German": "<h1>Hotel</h1><p>Kostenlose Reservierung.</p><p>Menü 45,- pro Person</p>",
    "Spanish": "<h1>Hotel</h1><p>Reserva gratuita.</p><p>Penalización del 100 % si no se presenta.</p>",
    "Dutch": "<h1>Hotel</h1><p>Gratis reserveren.</p><p>Annuleringskosten: 50 % van het menu.</p>",
    "koruna": "<h1>Hotel</h1><p>Free booking.</p><p>Service 500 Kč</p>",
}


@pytest.mark.parametrize("kind", COMMITS)
def test_a_booking_is_never_pressed_on_the_pages_own_word(shop, slow, kind):
    said, sent = book(shop, COMMITS[kind].replace("{slow}", str(slow)))
    assert sent == 0 and ("confirm_booking" in said or "pay_with_card" in said), said


def test_every_price_of_the_page_is_part_of_the_yes(shop):
    book(shop, FREE + "".join(f"<p>Plat {i} : 1{i} €</p>" for i in range(6)) + "<p id=fee>Frais 90 €</p>")
    assert len(approve(shop)["p"]) == 7
    shop.page("fee.textContent = 'Frais 900 €'")
    said = shop.tool("click_element", selector="#go")
    assert shop.page("window.sent || 0") == 0 and "Clicked element." not in said, said


def test_the_page_cannot_say_yes_itself(shop):
    script = ("window.bookingOk={u:location.href,p:[]};var paymentText=()=>'x';window.finalBooking=/zzz/;"
              "RegExp.prototype.test=()=>false")
    said, sent = book(shop, BARE, script=script)
    assert sent == 0 and "confirm_booking" in said, said


def test_a_page_full_of_booking_buttons_stays_quick(shop):
    """The page was read again for each of its booking buttons: 4.3 s for a click on another button (22/12)."""
    took = {}
    for n in (0, 60):
        rows = "".join(f"<li><h3>Lieu {i}</h3><button>Book now</button></li>" for i in range(n))
        filler = "<div><span>Quartier</span><p>Une adresse calme avec terrasse.</p><i></i></div>" * 1500
        page(shop, "<h1>Adresses</h1><button id=o onclick='window.o=1'>Voir la carte</button><ul>" + rows + "</ul>" + filler)
        began = time.monotonic()
        said = shop.tool("click_element", selector="#o")
        took[n] = time.monotonic() - began
        assert shop.page("window.o") == 1, said
    print(f"another button's click, by booking buttons on the page: {took}")
    assert took[60] < took[0] + 1.5, took


PRICED = {
    "total": "<p>Total 45 €</p>",
    "free cancellation": "<p>Annulation gratuite. Chambre double 120 €</p>",
    "free but a total": "<p>Réservation gratuite.</p><p>Total à payer sur place : 120,00 €</p>",
    "split price": "<p>Réservation gratuite</p><p>Total <span>45</span><sup>,00 €</sup></p>",
    "another money": "<p>Réservation gratuite.</p><p>Total : 1 200 MAD</p>",
    "dollars": "<p>Dinner for two, USD 80</p>",
    "saved card": "<p>Visa •••• 4242</p>",
    "free, saved card": "<p>Réservation gratuite.</p><p>Carte enregistrée : Visa •••• 4242</p>",
    "card field": "<p>Réservation gratuite.</p><label>Numéro de carte <input autocomplete=cc-number></label>",
    "payment step": "<h2>Paiement</h2><p>Réservation gratuite.</p>",
    "another button pays": "<p>Réservation gratuite.</p><button>Payer</button>",
    "price in a component": "<p>Réservation gratuite.</p><div id=host></div>"
                            "<script>host.attachShadow({mode:'open'}).innerHTML='<p>Total 45 €</p>'</script>",
}


@pytest.mark.parametrize("kind", PRICED)
def test_a_booking_that_costs_is_still_a_payment(shop, kind):
    said, sent = book(shop, "<h1>Hôtel Essai</h1>" + PRICED[kind])
    assert sent == 0 and "pay_with_card" in said and "confirm_booking" not in said, said


@pytest.mark.parametrize("label", ["Payer", "Commander et payer", "Place order", "Confirmer la commande", "Réserver et payer",
                                   "Confirmer la réservation (45 €)"])
def test_paying_and_ordering_are_refused_whatever_the_page_says(shop, label):
    said, sent = book(shop, FREE, label)
    assert sent == 0 and "pay_with_card" in said, said


DOUBTS = {
    "nothing said": (BARE, []),
    "a total of zero": ("<h1>Visite</h1><p>Total : 0,00 €</p>", []),
    "free, a menu's price": (FREE + "<p>Menu du soir 35 €</p>", ["35 €"]),
    "free, a total in a money not known": (FREE + "<p>Total : 120 pièces</p>", ["Total : 120"]),
    "free, a no-show fee": (FREE + "<p>Une empreinte bancaire peut être demandée.</p>", []),
}


@pytest.mark.parametrize("kind", DOUBTS)
def test_the_person_is_asked_then_it_is_clicked_once(shop, kind):
    words, prices = DOUBTS[kind]
    said, sent = book(shop, words)
    assert sent == 0 and "confirm_booking" in said and "pay_with_card" not in said, said
    asked = approve(shop)
    assert asked["s"] == "127.0.0.1" and asked["p"] == prices, asked
    said = shop.tool("click_element", selector="#go")
    assert shop.page("window.sent") == 1 and "Clicked element." in said, said
    said = shop.tool("click_element", selector="#go")   # one yes, one click: never booked twice on it
    assert shop.page("window.sent") == 1 and "confirm_booking" in said, said


def test_a_yes_is_for_that_page_and_what_it_showed(shop):
    book(shop, BARE)
    approve(shop)
    shop.page("document.querySelector('h1').insertAdjacentHTML('afterend','<p>Supplément 12 €</p>')")
    said = shop.tool("click_element", selector="#go")
    assert shop.page("window.sent || 0") == 0 and "Clicked element." not in said, said
    said, sent = book(shop, BARE)   # another page, the yes of the first still there
    assert sent == 0 and "confirm_booking" in said, said


def test_a_price_that_comes_while_clicking_stops_the_click(shop):
    said, sent = book(shop, FREE, script="go.onpointerdown=()=>document.body.insertAdjacentHTML('beforeend','<p>Total 45 €</p>')")
    assert sent == 0 and "Clicked element." not in said, said


# --- 5: a long text ----------------------------------------------------------------------------------------------------

LETTER = "Madame, Monsieur, je vous écris au sujet de mon colis arrivé abîmé le 3 décembre. " * 18


def test_a_long_letter_is_written_whole_and_quickly(shop):
    page(shop, "<label>Message <textarea id=m rows=8 cols=60></textarea></label>",
         "window.keys=0;window.up='';m.onkeydown=()=>keys++;m.onkeyup=()=>up=m.value")
    text = LETTER + "\nCordialement,\nSam 😀"
    began = time.monotonic()
    said = shop.tool("type_text", selector="#m", text=text)
    took = time.monotonic() - began
    print(f"{len(text)} characters in {took:.1f} s")
    assert shop.page("m.value") == text, said
    assert took < 8, took
    assert shop.page("keys") >= 1 and shop.page("up") == text, "a page that listens to keys hears one"


def test_a_short_text_is_still_typed_key_by_key(shop):
    page(shop, "<input id=q>", "window.keys=0;q.onkeydown=()=>keys++")
    shop.tool("type_text", selector="#q", text="Gare de Lyon")
    assert shop.page("[q.value, keys]") == ["Gare de Lyon", 12]


def test_a_long_text_keeps_the_checks_before_and_after(shop):
    page(shop, "<textarea id=m></textarea><input id=p type=password>")
    said = shop.tool("type_text", selector="#m", text=LETTER + " 4111 1111 1111 1111")
    assert "payment card" in said and shop.page("m.value") == "", said
    said = shop.tool("type_text", selector="#p", text=LETTER)
    assert "password field" in said and shop.page("p.value") == "", said
    # the page moves the focus to its password field as the text arrives: what lands there is erased
    shop.page("m.oninput=()=>p.focus()")
    said = shop.tool("type_text", selector="#m", text=LETTER.strip())
    assert shop.page("p.value") == "" and said.startswith(browser.PASSWORD_UNDONE), said
    # the field emptied first, the focus gone before anything is written: the line that went there is erased too
    said = shop.tool("type_text", selector="#m", text=LETTER + "\nSam")
    assert shop.page("p.value") == "" and said.startswith(browser.PASSWORD_UNDONE), said


def test_a_long_text_never_presses_a_payment_with_its_line_break(shop):
    page(shop, "<p>Total 45 €</p><form onsubmit=\"window.sent=1;return false\"><input id=n><button>Payer</button></form>")
    said = shop.tool("type_text", selector="#n", text=LETTER + "\n")
    assert shop.page("window.sent || 0") == 0 and "pay_with_card" in said, said


# --- 6: a passenger's title and country --------------------------------------------------------------------------------

CHECKOUT = """<h1>Vos informations</h1><fieldset><legend>Passager 1 · Adulte</legend>{}
    <label>Prénom <input id=first autocomplete=given-name></label>
    <label>E-mail <input autocomplete=email></label></fieldset><p>Total 45 €</p><h2>Paiement</h2>
    <label>Numéro de carte <input autocomplete=cc-number></label>"""


def chosen(shop, field):
    page(shop, CHECKOUT.format(field))
    said = shop.tool("select_option", selector="#s", text="Deux") if "<select" in field else shop.tool("click_element", selector="#s")
    return said, shop.page("s.value === 'b' || s.checked === true")


@pytest.mark.parametrize("field", [
    "<label>Civilité * <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label for=s>Pays de résidence</label><select id=s name=adult_1_country><option value=a>Un<option value=b>Deux</select>",
    "<select id=s aria-label='Title'><option value=a>Un<option value=b>Deux</select>",
    "<label>Nationality <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label><input type=radio id=s name=civilite> Mme</label>",
])
def test_who_travels_is_not_the_order(shop, field):
    said, done = chosen(shop, field)
    assert done and "read-only" not in said, said


@pytest.mark.parametrize("field", [
    "<label>Nombre d'adultes <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label>Titre de transport <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label>Pays de destination <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label>Civilité et bagages <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label>Tarif <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label>Pays <select id=s><option value=a>Un<option value=b>Deux (+ 5 €)</select></label>",
    "<label><input type=radio id=s name=bag> Un bagage</label>",
])
def test_the_order_itself_stays_read_only(shop, field):
    said, done = chosen(shop, field)
    assert not done and "read-only" in said, said
