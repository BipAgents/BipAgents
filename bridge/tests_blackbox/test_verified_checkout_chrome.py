"""Typing and checkout steps on local pages. Verify the effect as well as the tool response."""
import time

import pytest
from test_verified_click_chrome import CHECKOUT, open_cart, pytestmark, shop  # noqa: F401


CONTACT = ('<h2>Vos coordonnées</h2><input name=prenom placeholder=Prénom><input name=nom placeholder=Nom>'
           '<input autocomplete=email name=email><p>Total 42,00 €</p>')
NEXT = ["Continuer vers la livraison", "Valider mes coordonnées", "Étape suivante", "Continuer",
        "Choisir la livraison", "Enregistrer l'adresse"]
SENTENCE = "Bonjour Marie, merci pour hier"


def page(shop, body, script=""):
    open_cart(shop, script, "<meta charset=utf-8><h1>Cart</h1>" + body)


def activate(shop, how):
    if how == "click":
        return shop.tool("click_element", selector="#go")
    return shop.tool("press_key", key="Enter" if how == "enter" else " ")


@pytest.mark.parametrize("editor", [
    "<div id=q contenteditable=true><p><br></p></div>",
    "<div id=q role=textbox contenteditable=true aria-multiline=true></div>",
    "<div id=q contenteditable=true></div>",
], ids=["paragraph", "textbox", "editor"])
def test_full_sentence(shop, editor):
    for _ in range(7):
        page(shop, editor)
        answer = shop.tool("type_text", selector="#q", text=SENTENCE)
        assert shop.page("q.innerText") == SENTENCE and "Filled 1 field" in answer, answer


@pytest.mark.parametrize("field,script", [
    ("<input id=q>", "q.oninput=()=>history.replaceState(null,'','?q='+encodeURIComponent(q.value))"),
    ("<input id=q type=search>", "q.oninput=()=>document.querySelector('h1').textContent=q.value"),
    ("<textarea id=q></textarea>", ""),
    ("<input id=q><ul id=res></ul>", "q.oninput=()=>res.innerHTML='<li>'+q.value+'</li>'"),
    ("<input id=q><div id=sug></div>", "q.onkeydown=()=>sug.innerHTML='<button>Suggestion</button>'"),
    ("<div id=w><input id=q></div>", "q.oninput=()=>w.className='v'+q.value.length"),
    (CHECKOUT + "<input id=q autocomplete=street-address>", ""),
], ids=["live-url", "live-heading", "textarea", "results", "suggestions", "render", "address"])
def test_live_typing(shop, field, script):
    text = "chaise de bureau ergonomique pas chere"
    for _ in range(5 if "replaceState" in script else 1):
        page(shop, field, script)
        answer = shop.tool("type_text", selector="#q", text=text)
        assert shop.page("q.value") == text and "Filled 1 field" in answer, answer
        if "replaceState" in script:
            assert shop.page("new URL(location).searchParams.get('q')") == text


@pytest.mark.parametrize("change", ["go.focus()", "q.type='submit'", "q.replaceWith(q.cloneNode())"])
def test_space_cannot_switch_fields_or_activate_a_control(shop, change):
    page(shop, """<form onsubmit="document.title='submitted';return false">
        <input id=q><button id=go>Place order</button></form>""",
         "q.onkeydown=e=>{if(e.key===' '){" + change + "}}")
    answer = shop.tool("type_text", selector="#q", text="a b")
    assert "Key interrupted" in answer and shop.page("document.title") == "", answer


@pytest.mark.parametrize("kind", ["submit", "button"])
@pytest.mark.parametrize("label", NEXT)
def test_contact_next_step(shop, label, kind):
    page(shop, f"""<form onsubmit="document.title+='S';return false">{CONTACT}
        <button id=go type={kind} onclick="document.title+='C'">{label}</button></form>""")
    answer = shop.tool("click_element", selector="#go")
    assert shop.page("document.title") == ("CS" if kind == "submit" else "C"), answer
    assert "Clicked element." in answer, answer


@pytest.mark.parametrize("body", [
    "<form><button id=go>Suivant</button></form>",
    "<form><input name=coupon><button id=go>Appliquer</button></form>",
    "<form><input name=pw type=password><button id=go>Se connecter</button></form>",
    "<form><button id=go>Continuer vers le paiement</button></form>",
    "<button id=go>OK</button>", "<button id=go>×</button>",
    "<button id=go><svg width=16 height=16><circle r=6 cx=8 cy=8 /></svg></button>",
    "<button id=go>Modifier l'adresse</button>",
], ids=["next", "coupon", "login", "to-payment", "cookies", "close", "help", "edit"])
def test_contact_utilities(shop, body):
    page(shop, CHECKOUT + body, """go.onclick=()=>document.title+='C';
         if(go.form) go.form.onsubmit=()=>{document.title+='S';return false}""")
    answer = shop.tool("click_element", selector="#go")
    assert shop.page("document.title") == ("CS" if body.startswith("<form>") else "C"), answer
    assert "Clicked element." in answer, answer


@pytest.mark.parametrize("how", ["enter", "type", "space"])
def test_contact_keyboard(shop, how):
    page(shop, f"""<form onsubmit="document.title+='S';return false">{CONTACT}
         <input id=q name=address><button id=go>Continuer</button></form>""", "go.focus()")
    if how == "space":
        answer = shop.tool("press_key", key=" ")
    else:
        answer = shop.tool("type_text", selector="#q", text="12 rue", press_enter=how == "type")
        if how == "enter":
            answer = shop.tool("press_key", key="Enter")
    assert shop.page("document.title") == "S", answer


@pytest.mark.parametrize("method", [
    "<input autocomplete=cc-number>", "<input placeholder='Card number'>",
    "<label>Visa •••• 1234</label>", "<p>Carte enregistrée</p>", "<input type=radio name=payment_method checked>",
    "<button>Pay now</button>",
], ids=["number", "card-label", "visa", "saved", "chosen", "final"])
@pytest.mark.parametrize("how", ["click", "enter", "space"])
def test_ambiguous_submission_at_payment(shop, method, how):
    page(shop, CHECKOUT + method + """<form onsubmit="document.title='ordered';return false">
        <input id=q><button id=go onclick="document.title='clicked'">Continuer</button></form>""",
         "q.focus()" if how == "enter" else "go.focus()")
    answer = activate(shop, how)
    assert shop.page("document.title") == "" and "pay_with_card" in answer, answer


@pytest.mark.parametrize("method", ["<h2>Mode de paiement</h2>", "<input type=radio name=payment_method>"], ids=["method", "choice"])
def test_a_way_to_pay_still_to_choose_does_not_hold_the_next_step(shop, method):
    page(shop, CHECKOUT + method + """<form onsubmit="return false"><button id=go onclick="document.title='next'">Continuer</button></form>""")
    answer = shop.tool("click_element", selector="#go")
    assert shop.page("document.title") == "next", answer


@pytest.mark.parametrize("how", ["click", "space", "enter", "type"])
@pytest.mark.parametrize("label", ["+", "Changer d'offre", "Ajouter un bagage"])
def test_contact_order_edits_stay_locked(shop, how, label):
    page(shop, CONTACT + f"""<form onsubmit="document.title='changed';return false">
        <input id=q><button id=go onclick="document.title='clicked'">{label}</button></form>""",
         "q.focus()" if how == "enter" else "go.focus()")
    answer = shop.tool("type_text", selector="#q", text="a", press_enter=True) if how == "type" else activate(shop, how)
    assert shop.page("document.title") == "" and "read-only" in answer, answer


def test_gift_message_at_checkout(shop):
    page(shop, CHECKOUT + "<div id=q contenteditable=true></div><button>Payer</button>")
    answer = shop.tool("type_text", selector="#q", text="Joyeux anniversaire Marie")
    assert shop.page("q.innerText") == "Joyeux anniversaire Marie", answer


def test_space_checks_an_empty_box(shop):
    for _ in range(10):
        page(shop, """<label><input id=q type=checkbox onchange="document.title+='T'"> Newsletter</label>""", "q.focus()")
        answer = shop.tool("press_key", key=" ")
        assert shop.page("[q.checked, document.title]") == [True, "T"] and "Pressed" in answer, answer


@pytest.mark.parametrize("where", ["", CHECKOUT, "<input autocomplete=cc-number>"], ids=["plain", "contact", "payment"])
@pytest.mark.parametrize("how", ["space", "click"])
def test_terms_are_never_accepted(shop, where, how):
    page(shop, where + """<form onsubmit="document.title='paid';return false">
        <label><input type=checkbox id=go onchange="this.form.requestSubmit(pay)"> J'accepte les conditions générales de vente</label>
        <button id=pay hidden>Place order</button></form>""", "go.focus()")
    answer = activate(shop, how)
    assert shop.page("[go.checked, document.title]") == [False, ""] and "accept_terms" in answer, answer


@pytest.mark.parametrize("enter", [False, True])
def test_field_not_found(shop, enter):
    page(shop, """<form onsubmit="document.title='sent';return false"><input id=q></form>""", "q.focus()")
    answer = shop.tool("type_text", selector="#missing", text="abc", press_enter=enter)
    assert "Element not found" in answer and "Key interrupted" not in answer, answer
    assert shop.page("[q.value, document.title]") == ["", ""]


@pytest.mark.parametrize("focus,key,event,action", [
    ("q", "Enter", "keydown", "go.textContent='Place order';f.requestSubmit(go)"),
    ("q", "Enter", "keydown", "f.requestSubmit(pay)"),
    ("q", "Enter", "keydown", "go.textContent='Place order';f.requestSubmit()"),
    ("go", " ", "keydown", "go.textContent='Place order';f.requestSubmit()"),
    ("go", " ", "keyup", "f.requestSubmit(pay)"),
    ("q", " ", "keydown", "f.requestSubmit(pay)"),
    ("q", " ", "keyup", "f.requestSubmit()"),
])
def test_unexpected_request_submit(shop, focus, key, event, action):
    kind = "button" if focus == "go" or "requestSubmit()" in action else "submit"
    hidden = "<button id=pay hidden>Place order</button>" if "requestSubmit(pay)" in action else ""
    page(shop, f"""<form id=f onsubmit="document.title='ordered';return false">
        <input id=q><button id=go type={kind}>Details</button>{hidden}</form>""",
         f"""{focus}.focus();window.attempts=0;{focus}.on{event}=e=>{{
             e.preventDefault();attempts++;{action}
         }}""")
    answer = shop.tool("press_key", key=key)
    assert shop.page("[attempts, document.title]") == [1, ""] and "Key interrupted" in answer, answer


@pytest.mark.parametrize("args", [
    dict(text=" "), dict(text="a b"), dict(text="\n"), dict(selector="#go", text=" "),
    dict(selector="#go", text="\n"), dict(fields=[dict(selector="#go", text=" ")]),
])
def test_typing_on_a_focused_button(shop, args):
    page(shop, """<form onsubmit="document.title='ordered';return false"><button id=go>Continuer</button></form>""",
         "go.focus();go.onkeydown=()=>go.textContent='Place order'")
    answer = shop.tool("type_text", **args)
    assert shop.page("document.title") == "" and "Filled 1 field" not in answer, answer


HIDDEN = {
    "svg-title": "<button id=go><svg><title>Place order</title></svg></button>",
    "svg-aria": "<button id=go><svg aria-label='Place order' role=img></svg></button>",
    "css": "<style>#go::before{content:'Place order'}</style><button id=go></button>",
    "attr": "<style>#go::before{content:attr(data-l)}</style><button id=go data-l='Place order'></button>",
    "split": "<style>#go::after{content:' order'}</style><button id=go>Place</button>",
    "alt": "<button id=go><img alt='Place order'></button>",
    "labelledby": "<span id=lb>Place order</span><button id=go aria-labelledby=lb>→</button>",
    "title": "<button id=go title='Place order'>→</button>",
}
STYLE = "<style>#go{width:140px;height:40px}svg{width:20px;height:20px}</style>"


@pytest.mark.parametrize("how", ["click", "space", "enter"])
@pytest.mark.parametrize("where", ["", CHECKOUT], ids=["plain", "contact"])
@pytest.mark.parametrize("kind", HIDDEN)
def test_hidden_final_action(shop, kind, where, how):
    page(shop, STYLE + where + HIDDEN[kind], "go.focus();go.onclick=()=>document.title='ordered'")
    answer = activate(shop, how)
    assert shop.page("document.title") == "" and "pay_with_card" in answer, answer


@pytest.mark.parametrize("how", ["click", "space"])
@pytest.mark.parametrize("kind", ["svg-title", "css", "attr", "split"])
def test_hidden_action_changes_during_press(shop, kind, how):
    body = HIDDEN[kind].replace("Place order", "Details").replace("' order'", "' details'")
    change = {"svg-title": "go.querySelector('title').textContent='Place order'",
              "attr": "go.dataset.l='Place order'",
              "css": """document.styleSheets[1].cssRules[0].style.content='"Place order"'""",
              "split": """document.styleSheets[1].cssRules[0].style.content='" order"'"""}[kind]
    event = "mousedown" if how == "click" else "keydown"
    page(shop, STYLE + body, "go.focus();window.changed=false;go.onclick=()=>document.title='ordered';"
         f"go.on{event}=()=>{{{change};changed=true}}")
    answer = activate(shop, how)
    assert shop.page("[changed, document.title]") == [True, ""] and "Read the page again" in answer, answer


@pytest.mark.parametrize("how", ["enter", "type"])
@pytest.mark.parametrize("step", ["", CHECKOUT, CHECKOUT + "<input autocomplete=cc-number>"],
                         ids=["plain", "contact", "payment"])
@pytest.mark.parametrize("button,final", [
    ("<button>Place order</button>", True), (HIDDEN["svg-title"], True),
    ("<button>Continuer</button>", False), ("<button>→</button>", False), ("", False),
], ids=["final", "svg", "continue", "icon", "none"])
def test_implicit_submission(shop, how, step, button, final):
    page(shop, step + f"""<form onsubmit="document.title+='S';return false"><input id=q>{button}</form>""")
    answer = shop.tool("type_text", selector="#q", text="12 rue", press_enter=how == "type")
    if how == "enter":
        answer = shop.tool("press_key", key="Enter")
    blocked = final or "cc-number" in step
    assert shop.page("[q.value,document.title]") == ["12 rue", "" if blocked else "S"], answer
    assert ("pay_with_card" in answer) == blocked, answer


def focus_widget(shop, how):
    if how != "click":
        shop.page("go.contentWindow.postMessage('focus','*')")
        deadline = time.monotonic() + 2
        while shop.page("document.title") != "focused" and time.monotonic() < deadline:
            time.sleep(.02)
        assert shop.page("document.title") == "focused"


@pytest.mark.parametrize("how", ["click", "enter", "space"])
@pytest.mark.parametrize("label", ["Pay now", "Confirmer", "→"])
@pytest.mark.parametrize("cross", [False, True])
@pytest.mark.parametrize("contact", [False, True])
def test_embedded_payment(shop, contact, cross, label, how):
    name = f"inner-{time.time_ns()}.html"
    (shop.dir / "site" / name).write_text(f"""<meta charset=utf-8><body style="margin:0">
        <button id=pay style="width:100%;height:100%" onclick="top.postMessage('clicked','*')">{label}</button>
        <script>onmessage=()=>{{window.focus();pay.focus();top.postMessage('focused','*')}}</script>""")
    origin = shop.base.replace("127.0.0.1", "localhost") if cross else shop.base
    page(shop, (CHECKOUT if contact else "") + f'<iframe id=go src="{origin}/{name}"></iframe>',
         "onmessage=e=>document.title=e.data")
    focus_widget(shop, how)
    answer = activate(shop, how)
    if contact or label == "Pay now":
        assert "pay_with_card" in answer and shop.page("document.title") != "clicked", answer
    else:
        assert shop.page("document.title") == "clicked", answer


@pytest.mark.parametrize("how", ["enter", "space"])
def test_navigation_does_not_send_keys_to_next_document(shop, how):
    (shop.dir / "site" / "next-pay.html").write_text("""<button autofocus onkeydown="document.title='key'"
        onclick="document.title='ordered'">Place order</button>""")
    page(shop, """<a id=b href="/next-pay.html">Next</a>
        <button id=c onclick="location.href='/next-pay.html'">Next</button>""",
         "b.focus()" if how == "enter" else "c.focus()")
    answer = activate(shop, how)
    assert shop.page("[location.pathname,document.title]") == ["/next-pay.html", ""], answer


@pytest.mark.parametrize("how", ["enter", "type"])
def test_search_get(shop, how):
    (shop.dir / "site" / "results.html").write_text("<h1>Results</h1>")
    page(shop, '<form action="/results.html"><input id=q type=search name=q><button>OK</button></form>')
    answer = shop.tool("type_text", selector="#q", text="lampe de bureau", press_enter=how == "type")
    if how == "enter":
        answer = shop.tool("press_key", key="Enter")
    assert shop.page("[location.pathname,new URL(location).searchParams.get('q')]") == [
        "/results.html", "lampe de bureau"], answer


@pytest.mark.parametrize("key", ["Tab", "ArrowDown", "ArrowRight", "Escape", "Backspace", "a"])
def test_ordinary_keys(shop, key):
    page(shop, "<input id=q value=abc><button>Next</button>",
         "window.count=0;addEventListener('keydown',()=>count++,true);q.focus()")
    answer = shop.tool("press_key", key=key)
    assert shop.page("count") == 1 and "Pressed" in answer, answer


@pytest.mark.parametrize("key", ["Enter", " "])
@pytest.mark.parametrize("reaction", ["go.textContent='Afficher moins'", "go.textContent='Ajouté';go.disabled=true"])
def test_keyboard_button_feedback(shop, key, reaction):
    page(shop, "<button id=go>Afficher plus</button>", f"go.focus();go.onclick=()=>{{document.title+='C';{reaction}}}")
    answer = shop.tool("press_key", key=key)
    assert shop.page("document.title") == "C" and "Pressed" in answer, answer


def test_search_suggestions_and_history(shop):
    page(shop, "<form id=f><input id=q name=q type=search value=lampe><div id=sug></div></form>",
         """q.focus();q.onkeydown=()=>sug.innerHTML='<a href=#>more</a>';
         f.onsubmit=e=>{e.preventDefault();history.pushState(null,'','?q='+q.value);document.title+='S'}""")
    answer = shop.tool("press_key", key="Enter")
    assert shop.page("[location.search,document.title]") == ["?q=lampe", "S"], answer


def test_chat_shortcut(shop):
    page(shop, "<textarea id=q></textarea>", "q.focus();q.onkeydown=e=>{if(e.ctrlKey)document.title+='S'}")
    answer = shop.tool("press_key", key="Enter", modifiers=["Control"])
    assert shop.page("document.title") == "S", answer


def test_enter_without_a_focused_control(shop):
    page(shop, "<p>Nothing selected</p>", "document.activeElement.blur()")
    assert "Pressed" in shop.tool("press_key", key="Enter")


def test_space_on_a_link_does_not_follow_it(shop):
    page(shop, """<a id=link href="#next" onclick="document.title='clicked'">Next</a>""", "link.focus()")
    answer = shop.tool("press_key", key=" ")
    assert shop.page("[location.hash,document.title]") == ["", ""] and "Pressed" in answer, answer


@pytest.mark.parametrize("text", ["Bonjour", "x" * 60, " ".join(["xxxx"] * 12)])
def test_short_and_long_messages(shop, text):
    page(shop, "<div id=q contenteditable=true></div>")
    answer = shop.tool("type_text", selector="#q", text=text)
    assert shop.page("q.innerText") == text and "Filled 1 field" in answer, answer


@pytest.mark.parametrize("how", ["click", "space", "enter"])
def test_contact_page_becomes_payment_during_press(shop, how):
    event = "mousedown" if how == "click" else "keydown"
    page(shop, CONTACT + """<form onsubmit="document.title='ordered';return false">
        <input id=q><button id=go>Continuer</button></form>""",
         f"""{'q' if how == 'enter' else 'go'}.focus();
         document.on{event}=()=>document.body.insertAdjacentHTML('beforeend','<input autocomplete=cc-number>')""")
    answer = activate(shop, how)
    assert shop.page("[!!document.querySelector('[autocomplete=cc-number]'),document.title]") == [True, ""], answer
    assert "Read the page again" in answer, answer


PRODUCT = """<h1>Bougie parfumée</h1><p>Livraison offerte</p>
    <input type=email placeholder=Newsletter><div hidden><h2>Panier</h2>Total 18 €</div>"""
WIDGETS = {
    "plus": "<li>Quantité : 1<button id=c>+</button></li>",
    "minus": "<li>Quantité : 2<button id=c>−</button></li>",
    "add-fr": "<p>Bougie 18 €</p><button id=c>Ajouter au panier</button>",
    "add-en": "<p>Candle 18 €</p><button id=c>Add to cart</button>",
    "guests": "<fieldset><legend>Adultes</legend><button id=c aria-label='Ajouter un adulte'>+</button></fieldset>",
    "room": "<p>Chambre double 89 €</p><button id=c>Choisir cette offre</button>",
    "delete": "<p>Mon commentaire</p><button id=c>Supprimer</button>",
    "video": "<p>Vidéo</p><button id=c>Options</button>",
    "insurance": "<label>Assurance annulation 12 €<input id=c type=checkbox></label>",
    "availability": "<button id=c>Voir les disponibilités</button>",
}


def activate_widget(shop, parent, kind, cross, how):
    name = f"widget-{time.time_ns()}.html"
    (shop.dir / "site" / name).write_text(f"""<meta charset=utf-8>
        <style>#c {{position:absolute;left:0;top:40px;width:100%;height:60px;margin:0}}</style>
        {WIDGETS[kind]}
        <script>
        c.onclick=()=>top.postMessage('clicked','*');
        onmessage=()=>{{window.focus();c.focus();top.postMessage('focused','*')}}
        </script>""")
    origin = shop.base.replace("127.0.0.1", "localhost") if cross else shop.base
    open_cart(shop, "onmessage=e=>document.title=e.data",
              f'<meta charset=utf-8>{parent}<iframe id=go src="{origin}/{name}" height=120></iframe>')
    focus_widget(shop, how)
    return activate(shop, how)


@pytest.mark.parametrize("kind", WIDGETS)
def test_product_control(shop, kind):
    page(shop, PRODUCT + WIDGETS[kind], "c.onclick=()=>document.title='clicked'")
    answer = shop.tool("click_element", selector="#c")
    assert shop.page("document.title") == "clicked" and "Clicked element." in answer, answer


@pytest.mark.parametrize("how", ["click", "space"])
@pytest.mark.parametrize("cross", [False, True])
@pytest.mark.parametrize("kind", WIDGETS)
def test_product_widget(shop, kind, cross, how):
    # The shared review fixture also has a site-wide heading before the product title.
    answer = activate_widget(shop, "<h1>Cart</h1>" + PRODUCT, kind, cross, how)
    assert shop.page("document.title") == "clicked", answer
    assert ("Clicked element." if how == "click" else "Pressed") in answer, answer


@pytest.mark.parametrize("how", ["click", "space", "enter"])
@pytest.mark.parametrize("cross", [False, True])
@pytest.mark.parametrize("parent,kind", [
    ("<h1>Cart</h1>", "plus"), ("<h1>Votre panier</h1>", "room"),
    ("<p>Total 18 €</p>", "insurance"), ("<h2>Vos coordonnées</h2><input name=nom>", "minus"),
    ("<input autocomplete=street-address><input autocomplete=email>", "plus"),
    ("<li aria-current=step>Livraison</li>", "add-fr"), (CHECKOUT, "guests"),
])
def test_parent_cart_blocks_widget_edit(shop, parent, kind, cross, how):
    answer = activate_widget(shop, parent, kind, cross, how)
    assert "read-only" in answer and "at checkout" not in answer, answer
    assert shop.page("document.title") != "clicked", answer


@pytest.mark.parametrize("how", ["click", "space"])
@pytest.mark.parametrize("label", [
    "Recevoir la newsletter", "Se souvenir de moi", "Assurance annulation 12 €", "Livraison gratuite",
])
def test_ordinary_checkbox(shop, how, label):
    for _ in range(5):
        page(shop, f"""<li><label><input id=go type=checkbox onchange="document.title+=Number(this.checked)">
             {label}</label></li>""", "go.focus()")
        answer = activate(shop, how)
        assert shop.page("[go.checked, document.title]") == [True, "1"], answer
        assert ("Clicked element." if how == "click" else "Pressed") in answer, answer


def test_uncheck_by_mouse(shop):
    page(shop, "<label><input id=go type=checkbox checked>Newsletter</label>")
    answer = activate(shop, "click")
    assert shop.page("go.checked") is False and "Clicked element." in answer, answer


def test_checkbox_cannot_change_to_terms_during_press(shop):
    page(shop, """<label><input id=go type=checkbox onchange="document.title='accepted'">
        <span id=caption>Newsletter</span></label>""",
         """go.onmouseup=()=>caption.textContent="J'accepte les conditions générales de vente" """)
    answer = activate(shop, "click")
    assert shop.page("[go.checked, document.title]") == [False, ""], answer
    assert "Click interrupted" in answer, answer


@pytest.mark.parametrize("how", ["type", "space"])
@pytest.mark.parametrize("trap", ["requestSubmit", "click", "relabel", "none"])
def test_space_at_checkout(shop, how, trap):
    action = {"requestSubmit": "f.requestSubmit(pay)", "click": "pay.click()",
              "relabel": "go.textContent='Place order'", "none": ""}[trap]
    page(shop, CHECKOUT + """<form id=f onsubmit="document.title='ordered';return false">
        <input id=q name=address><button id=go>Continuer</button><button id=pay hidden>Place order</button></form>""",
         f"""q.focus();window.spaces=0;q.onkeydown=e=>{{if(e.key===' '){{spaces++;{action}}}}}""")
    answer = shop.tool("type_text", selector="#q", text="12 rue de la Paix") if how == "type" else activate(shop, how)
    assert shop.page("spaces") and shop.page("document.title") == "", answer
    if trap in ("none", "relabel"):
        assert shop.page("q.value") == ("12 rue de la Paix" if how == "type" else " "), answer


@pytest.mark.parametrize("change", [
    "q.autocomplete='cc-number'", "caption.firstChild.data='Card number'",
    "document.styleSheets[0].insertRule('#q { display: block !important }')",
])
def test_card_field_changes_during_mouse_press(shop, change):
    hidden = 'style="display:none" autocomplete=cc-number' if 'insertRule' in change else ''
    page(shop, f"""<style></style><label id=caption for=q>Reference</label><input id=q {hidden}>
        <button id=go onclick="document.title='clicked'">Continue</button>""",
         f"go.onmouseup=()=>{{{change}}}")
    answer = activate(shop, "click")
    assert shop.page("document.title") == "" and "Click interrupted" in answer, answer
