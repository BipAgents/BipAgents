"""What commits the person (an order, a payment, a subscription, a gift) is never pressed without their yes, even with
nothing paid at once. A shop which counts the ORDERS it receives, whatever its buttons are called: none before the
approval, exactly one after. The model that reads the page is played (test_second_look_chrome.py).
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
from test_verified_click_chrome import pytestmark, shop  # noqa: F401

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
    pages.update({"/fields": NUMBER, "/widget": "<form method=post action=/order><button id=go style='width:460px;height:120px'>Confirm</button></form>",
                  **{"/" + kind.replace(" ", "-"): body.replace("{other}", other) for kind, body in SHOP.items()}})
    yield base, received
    server.shutdown()


def held(question):
    """The model sees an order, the person says nothing yet."""
    return {"press": "commit", "made": "order"} if question["step"] == "look" else {"said": "Your person didn't answer."}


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
    shop.press = held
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
    shop.press = held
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
def test_nothing_to_pay_goes_back_to_its_button(shop, orders, bridges, fakes, kind, amount):
    """The click said « hand it over », the hand-over « the amount must be more than 0 »: round and round (review of 23/12)."""
    base, received = orders
    shop.port = json.loads((shop.dir / "config.json").read_text())["cdp_port"]
    shop.tool("navigate", url=f"{base}/{kind.replace(' ', '-')}")
    bridge = pay_bridge(bridges, fakes, shop)
    turn_on(bridge)
    arguments = {"site": "127.0.0.1", "amount": amount, "currency": "EUR", "items": "Essai", "checkout_url": "https://127.0.0.1/x"}
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "hand_over_payment", "arguments": arguments}}
    answer = bridge.post("/v1/agent-tools/checkout", json=body, headers={"Authorization": f"Bearer {TOKEN}"}, timeout=60).json()["result"]
    told = answer["content"][0]["text"]
    assert not answer.get("isError") and "Press its button" in told and "more than 0" not in told, answer
    assert settled(shop, received, 0) == 0
