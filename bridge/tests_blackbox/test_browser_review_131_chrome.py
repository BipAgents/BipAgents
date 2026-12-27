"""The three-week browser review (21/12) on invented pages in a real Chromium, no model, no site, no card: a frame of
another site no longer costs five seconds, the agent is told what it can't read, a long letter is written whole, a passenger's title and country are no order."""
import http.server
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


# --- 3: keys and long lists ---------------------------------------------------------------------------------------------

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
    assert shop.page("window.sent || 0") == 0 and "Not pressed" in said, said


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
def test_who_travels_is_chosen_at_checkout(shop, field):
    said, done = chosen(shop, field)
    assert done, said


@pytest.mark.parametrize("field", [
    "<label>Nombre d'adultes <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label>Titre de transport <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label>Pays de destination <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label>Civilité et bagages <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label>Tarif <select id=s><option value=a>Un<option value=b>Deux</select></label>",
    "<label>Pays <select id=s><option value=a>Un<option value=b>Deux (+ 5 €)</select></label>",
    "<label><input type=radio id=s name=bag> Un bagage</label>",
])
def test_the_order_itself_is_changed_at_checkout(shop, field):
    said, done = chosen(shop, field)
    assert done, said
