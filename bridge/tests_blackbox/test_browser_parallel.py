"""One real Chrome, two independent pages. No remote site or payment involved."""
import http.server
import json
import threading
import time

import pytest

import test_signup_guard_chrome as browser

pytestmark = browser.pytestmark


def parallel(session, calls):
    pending = {}
    for tool, args in calls:
        session.id += 1
        pending[session.id] = None
        request = {"jsonrpc": "2.0", "id": session.id, "method": "tools/call",
                   "params": {"name": tool, "arguments": args}}
        session.proxy.stdin.write((json.dumps(request) + "\n").encode())
    session.proxy.stdin.flush()
    while None in pending.values():
        reply = session.answers.get(timeout=15)
        if reply.get("id") in pending:
            pending[reply["id"]] = reply["result"]
    return list(pending.values())


def test_named_tabs_really_overlap_and_guards_never_switch_tab(monkeypatch):
    monkeypatch.setenv("BIP_BROWSER_TIMING", "1")
    session = browser.Session(settings={"exec": ["true", "exec", "test"]})
    intervals = []

    class Shop(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path not in ("/east", "/west"):
                self.send_error(404)
                return
            start = time.monotonic()
            time.sleep(.6)
            intervals.append((start, time.monotonic()))
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(("<title>Trip</title><p>Ticket" + self.path +
                              "</p><input id=field " + ("autocomplete=cc-number" if self.path == "/west" else "") +
                              "><button onclick='document.querySelector(\"p\").textContent=field.value'>Show</button>").encode())

        def log_message(self, *args):
            pass

    shop = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Shop)
    threading.Thread(target=shop.serve_forever, daemon=True).start()
    try:
        base = f"http://127.0.0.1:{shop.server_port}"
        nav = [("navigate", {"url": base + "/" + key, "tab": key}) for key in ("east", "west")]
        t = time.monotonic()
        result = parallel(session, nav)
        elapsed = time.monotonic() - t
        assert len(intervals) == 2, result
        assert max(a for a, _ in intervals) < min(b for _, b in intervals), intervals
        assert "Ticket/east" in str(result[0]) and "Ticket/west" in str(result[1]), result
        assert "Ticket/west" not in str(result[0]) and "Ticket/east" not in str(result[1])
        assert session.page("location.href") == "about:blank"
        reads = parallel(session, [("get_page_content", {"tab": "east"})] * 2)
        assert all("Ticket/east" in str(reply) for reply in reads), reads
        spans = [reply["_meta"]["execution_us"] for reply in reads]
        assert max(a for a, _ in spans) < min(b for _, b in spans), spans
        form = parallel(session, [("type_text", {"tab": key, "selector": "#field", "text": "Test"})
                                  for key in ("east", "west")])
        assert not form[0].get("isError"), form
        assert "card" in str(form[1]).lower(), form
        session.tool("click_element", tab="east", selector="button")
        assert "Test" in session.tool("get_page_content", tab="east")
        assert "Ticket/west" in session.tool("get_page_content", tab="west")
        assert "navigate" in session.tool("click_element", tab="missing", selector="button")
        assert "name" in session.tool("get_page_content", tab="../../unknown")
        t = time.monotonic()
        for tool, args in nav:
            session.tool(tool, **args)
        serial = time.monotonic() - t
        print(f"Two pages in {elapsed:.3f}s parallel, {serial:.3f}s serial, delta {serial-elapsed:.3f}s")
    finally:
        shop.shutdown()
        shop.server_close()
        session.close()


def test_main_waits_for_the_form_and_reports_a_new_page():
    session = browser.Session(settings={"exec": ["true", "exec", "test"]})
    try:
        site = session.dir / "site"
        (site / "form.html").write_text("""
            <header><button>Help</button></header>
            <main><h1>Trip</h1><p>Choose your destination and press the search button to continue to the next page.</p>
              <div id="mount" style="height:180px"></div></main>
            <script>setTimeout(()=>{ document.getElementById("mount").innerHTML =
              '<input id="city" placeholder="Origin"><button id="date">Departure</button>' +
              '<a id="open" target="_blank" rel="opener" href="/offers.html">Search</a>';
            }, 420);</script>""")
        (site / "offers.html").write_text("<p>Offers are here</p>")
        opened = session.tool("navigate", url=session.base + "/form.html", tab="main")
        assert "#city" in opened and "#date" in opened, opened
        assert session.page("location.pathname") == "/form.html"
        session.tool("navigate", url=session.base + "/form.html", tab="journey")
        start = time.monotonic()
        answer = session.tool("click_element", tab="journey", selector="#open")
        elapsed = time.monotonic() - start
        print(f"Background click {elapsed:.3f}s")
        assert elapsed < 4, elapsed
        assert "opened1" in answer, answer
        assert "Offers are here" in session.tool("get_page_content", tab="opened1")
        assert "Choose your destination" in session.tool("get_page_content", tab="journey")
    finally:
        session.close()


def test_repeated_prices_keep_their_own_clickable_offer():
    session = browser.Session(settings={"exec": ["true", "exec", "test"]})
    try:
        # Many nested results with the same price and two clickable controls per row.
        offers = ["<article><p>%02d:10</p><p>Central</p><p>East</p>" % hour +
                  "<button>Details</button><button onclick='document.title=this.parentElement.innerText.slice(0,5)'>"
                  "12,50 €</button></article>" for hour in range(6, 23)]
        (session.dir / "site" / "offers.html").write_text('<meta charset="utf-8"><main>' + '<div>' * 9 +
                                                  ''.join(offers) + '</div>' * 9 + '</main>')
        text = session.tool("navigate", url=session.base + "/offers.html")
        controls = text.split("Current controls")[-1]
        assert "(//button)[30]" in controls and "20:10" in controls, controls
        session.tool("click_element", selector="(//button)[30]")
        assert session.page("document.title") == "20:10"
    finally:
        session.close()


def test_xpath_with_label_never_falls_back_to_another_offer():
    session = browser.Session(settings={"exec": ["true", "exec", "test"]})
    try:
        (session.dir / "site" / "options.html").write_text(
            '<button onclick="document.title=1">Continue</button>'
            '<button onclick="document.title=2">Details</button>'
            '<button onclick="document.title=3">Continue</button>')
        session.tool("navigate", url=session.base + "/options.html")
        session.tool("click_element", selector="(//button)[2]", text_match="Continue")
        assert session.page("document.title") == ""
        session.tool("click_element", selector="(//button)[3]", text_match="Continue")
        assert session.page("document.title") == "3"
    finally:
        session.close()


def test_navigation_review_foreground_and_popup_share_order(monkeypatch):
    monkeypatch.setenv("BIP_BROWSER_TIMING", "1")
    session = browser.Session(settings={"exec": ["true", "exec", "test"]})
    try:
        site = session.dir / "site"
        (site / "shop.html").write_text('<a target="_blank" rel="opener" href="/pay.html">Checkout</a>')
        (site / "pay.html").write_text('<p>Before</p><button onclick="document.querySelector(\'p\').innerText='
                                        '\'After\'">Update</button>')
        session.tool("navigate", tab="shop", url=session.base + "/shop.html")
        assert "opened1" in session.tool("click_element", tab="shop", selector="a")
        assert "Before" in session.tool("get_page_content", tab="main")
        write, read = parallel(session, [("click_element", {"tab": "opened1", "selector": "button"}),
                                         ("get_page_content", {"tab": "main"})])
        assert "After" in str(read), (write, read)
        assert write["_meta"]["execution_us"][1] <= read["_meta"]["execution_us"][0]
    finally:
        session.close()


def second_window(session):
    with browser.connect(session.page_ws) as ws:
        ws.send(json.dumps(dict(id=1, method="Target.createTarget",
                                params=dict(url="data:text/html,Other", newWindow=True))))
        response = json.loads(ws.recv(timeout=5))
        assert "targetId" in response["result"], response
    assert session.page("document.visibilityState") == "visible"


def test_navigation_review_two_visible_windows_read_the_servers_tab():
    session = browser.Session(settings={"exec": ["true", "exec", "test"]})
    try:
        (session.dir / "site" / "main.html").write_text("<main>Original shop</main>")
        session.tool("navigate", url=session.base + "/main.html")
        # No unique foreground page. The server still knows its own tab.
        second_window(session)
        text = session.tool("get_page_content")
        assert "Original shop" in text, text
    finally:
        session.close()


def test_navigation_review_server_read_keeps_its_place_between_writes():
    # A direct client can send all three calls without waiting for any reply.
    session = browser.Session(settings={"exec": ["true", "exec", "test"]})
    try:
        (session.dir / "site" / "steps.html").write_text("""
            <main>Initial</main>
            <button id="first" onclick="document.querySelector('main').textContent='First result'">A</button>
            <button id="last" onclick="document.querySelector('main').textContent='Last result'">B</button>""")
        session.tool("navigate", url=session.base + "/steps.html")
        second_window(session)
        first, read, last = parallel(session, [("click_element", {"selector": "#first"}),
                                               ("get_page_content", {"tab": "main"}),
                                               ("click_element", {"selector": "#last"})])
        assert "First result" in str(read), (first, read, last)
        assert session.page("document.querySelector('main').textContent") == "Last result"
    finally:
        session.close()


def test_checkout_screen_stale_position_and_live_order_lock():
    session = browser.Session(settings={"exec": ["true", "exec", "test"]})
    try:
        (session.dir / "site" / "cart.html").write_text("""
            <meta charset="utf-8"><h1>Options</h1>
            <button onclick="document.title='wrong'">Continue</button>
            <select id="count"><option>0</option><option>1</option></select>""")
        session.tool("navigate", url=session.base + "/cart.html")
        session.page("document.querySelector('button').innerText='Add extra'")
        target = "(//button)[1]"
        assert "Read the page again" in session.tool("click_element", selector=target)
        session.tool("get_page_content")
        session.page("history.pushState({}, '', '/review')")
        assert "Read the page again" in session.tool("click_element", selector="button")
        session.tool("get_page_content")
        session.page("document.body.insertAdjacentHTML('beforeend', '<p>Total 6,88 €</p><button>Pay now</button>')")
        assert "read-only" in session.tool("click_element", selector=target)
        assert "6,88" in session.tool("get_page_content")
        for tool, args in [
            ("select_option", {"selector": "#count", "value": "1"}),
            ("press_key", {"selector": "button", "key": "Enter"}),
            ("click_element", {"actions": [{"action": "click", "selector": "button"}]}),
        ]:
            assert "read-only" in session.tool(tool, **args)
        assert session.page("document.title") == ""
        assert session.page("document.querySelector('select').value") == "0"
        assert "read-only" not in session.tool("navigate", url=session.base + "/cart.html", tab="other")
        assert "read-only" not in session.tool("navigate", url=session.base + "/cart.html")
        assert session.page("location.pathname") == "/cart.html"
    finally:
        session.close()


def test_checkout_screen_contact_step_and_numbered_select():
    session = browser.Session(settings={"exec": ["true", "exec", "test"]})
    try:
        (session.dir / "site" / "quantity.html").write_text("""
            <select><option>0</option><option value="ten">10 rooms</option>
            <option value="one">1 room</option></select><button>Extra</button>""")
        session.tool("navigate", url=session.base + "/quantity.html")
        session.tool("select_option", selector="(//select)[1]", text="1", fields=None, actions=None, tab="")
        assert session.page("document.querySelector('select').value") == "one"
        session.page("document.body.insertAdjacentHTML('beforeend', '<h1>Contact details</h1><p>Total 12.50 EUR</p><input type=email required>')")
        session.tool("get_page_content")
        assert "read-only" in session.tool("click_element", text_match="Extra", selector=None, then_click=None)
    finally:
        session.close()


@pytest.fixture
def checkout_session():
    session = browser.Session(settings={"exec": ["true", "exec", "test"]})
    try:
        def open_page(html):
            (session.dir / "site" / "guard.html").write_text("<meta charset=utf-8>" + html)
            session.tool("navigate", url=session.base + "/guard.html")
            return session
        yield open_page
    finally:
        session.close()


def test_hover_changes_checkout_before_mouse_down(checkout_session):
    s = checkout_session("""
        <h1>Review</h1><p>Total 7,88 €</p>
        <button id="action" onmouseenter="this.innerText='Add luggage';document.getElementById('pay').hidden=false"
                onclick="document.title='wrong'">Continue</button><button id="pay" hidden>Pay now</button>""")
    answer = s.tool("click_element", selector="#action")
    assert "read-only" in answer, answer
    assert s.page("document.title") == ""


@pytest.mark.parametrize("action", [
    {"action": "pick", "selector": "#offer", "text_match": "Other"},
    {"action": "date", "selector": "#extra", "text": "2027-01-02"},
], ids=["suggestion", "native-date"])
def test_checkout_pick_and_date_do_not_edit_the_offer(checkout_session, action):
    # No preliminary type/click to catch a missing check on the batch itself.
    s = checkout_session("""
        <h1>Payment</h1><p>Total 7,88 €</p><button>Pay now</button>
        <input id="offer" placeholder="Offer" role="combobox" aria-expanded="true">
        <div role="listbox"><div role="option" onclick="document.title='changed'">Other</div></div>
        <input type="date" id="extra" onchange="document.title='changed'">""")
    result = s.tool("click_element", actions=[action])
    assert s.page("document.title") == "", result
    assert s.page("document.getElementById('extra').value") == ""
    assert "read-only" in result, result


def test_checkout_consent_only_clicks_consent(checkout_session):
    s = checkout_session("""
        <p>Total 7,88 €</p><button>Pay now</button><div id="cookie-banner">
        Cookies <button data-testid="cookie-banner-reject" onclick="document.title='wrong'">Add luggage</button>
        <button>Accept all</button></div>""")
    s.tool("get_page_content")
    assert s.page("document.title") == ""
    s.page("document.querySelector('[data-testid]').innerText='Reject all'")
    s.tool("get_page_content")
    assert s.page("document.title") == "wrong"


def test_checkout_allows_contact_method_and_new_instruction(checkout_session):
    s = checkout_session("""
        <h1>Vos coordonnées</h1><p>Total 7,88 €</p>
        <label>Prénom<input id="first" autocomplete="given-name"></label><input type=email>
        <button id="extra" onclick="document.title='added'">Ajouter un bagage</button>
        <button id="next" onclick="document.title='next'">Continuer vers le paiement</button>""")
    assert "read-only" in s.tool("click_element", selector="#extra")
    s.tool("type_text", selector="#first", text="Example")
    assert s.page("document.querySelector('#first').value") == "Example"
    s.tool("click_element", selector="#next")
    assert s.page("document.title") == "next"
    (s.dir / "checkout.answered").write_text("a" * 32)
    s.tool("get_page_content")
    s.tool("click_element", selector="#extra")
    assert s.page("document.title") == "added"


def test_newsletter_and_unrelated_page_changes_do_not_block_shopping(checkout_session):
    s = checkout_session("""
        <h1>Product</h1><p>Price 49,90 €</p>
        <article><span>Offer A</span><button onclick="document.title='cart'">Add to cart</button></article>
        <form><input name="nom"><input type=email required><button>Subscribe to newsletter</button></form>
        <p>Order ships tomorrow</p>""")
    s.page("document.body.insertAdjacentHTML('beforeend','<article><button>Advert</button></article>')")
    s.tool("click_element", selector="(//button)[1]")
    assert s.page("document.title") == "cart"
    s.page("document.querySelector('h1').innerText='Another product'")
    assert "Read the page again" in s.tool("click_element", selector="button")
    s.tool("get_page_content")
    s.page("document.querySelector('article span').innerText='Offer B'")
    assert "Read the page again" in s.tool("click_element", selector="(//button)[1]")


def test_custom_numeric_choice_matches_a_whole_number(checkout_session):
    s = checkout_session("""
        <button id="rooms" role="combobox" aria-expanded="true" aria-controls="choices">Rooms</button>
        <div id="choices" role="listbox"><div role="option" onclick="document.title='ten'">10 rooms</div>
        <div role="option" onclick="document.title='one'">1 room</div></div>""")
    result = s.tool("select_option", selector="#rooms", text="1")
    assert s.page("document.title") == "one", result
