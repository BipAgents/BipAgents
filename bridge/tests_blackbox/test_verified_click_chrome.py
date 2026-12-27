"""The last check must hold through trusted input (local pages, no payment data)."""
import http.server
import os
import shutil
import statistics
import subprocess
import sys
import threading
import time
from collections import Counter
from pathlib import Path
from signal import SIGCONT, SIGSTOP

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


CHECKOUT = '<h2>Your details</h2><input autocomplete=email><p>Ticket 7,38 €</p><p>Total 7,38 €</p>'
CART = """<meta charset=utf-8><h1>Cart</h1><p>Ticket 7,38 €</p>
<div style="position:absolute;left:200px;top:200px"><button id="plus" style="width:120px;height:40px"
 onclick="document.title=window.changed?'late':'early'">+</button></div>
<script>window.changed=false; window.presses=0; plus.onpointerdown=()=>presses++;</script>"""
PAY = """<button style="width:120px;height:40px" onclick="document.title='paid'">Place order</button>"""
CHANGES = {
    "relabel": "plus.textContent='Place order';plus.onclick=()=>document.title='paid';"
               f"document.body.insertAdjacentHTML('beforeend', `{CHECKOUT}`)",
    "rewrite": f"""document.open();document.write(`{CHECKOUT}
        <div style="position:absolute;left:200px;top:200px">{PAY}</div>`);document.close()""",
    "replace": f"plus.outerHTML=`{PAY}`",
    "overlay": """document.body.insertAdjacentHTML('beforeend',`<button style="position:fixed;inset:0;z-index:9"
                  onclick="document.title='paid'">Place order</button>`)""",
    "body": f"""document.body.innerHTML=`{CHECKOUT}<div style="position:absolute;left:200px;top:200px">{PAY}</div>`""",
    "words": "plus.textContent='Other item'",
}


def open_cart(shop, script="", markup=CART):
    name = f"cart-{time.time_ns()}.html"
    (shop.dir / "site" / name).write_text(markup + f"<script>{script}</script>")
    shop.tool("navigate", url=shop.base + "/" + name)


def change_on(kind, event):
    return f"plus.addEventListener('{event}',()=>{{changed=true; {CHANGES[kind]} }},{{once:true}})"


@pytest.mark.parametrize("event", ["mousedown", "pointerdown"])
@pytest.mark.parametrize("kind", CHANGES)
def test_change_during_press(shop, kind, event):
    open_cart(shop, change_on(kind, event))
    answer = shop.tool("click_element", selector="#plus")
    assert shop.page("[changed, document.title]") == [True, ""], answer
    assert "Read the page again" in answer and "Clicked element." not in answer, answer


@pytest.mark.parametrize("event", ["pointerup", "mouseup"])
def test_change_on_release_still_blocks_click(shop, event):
    open_cart(shop, change_on("relabel", event))
    answer = shop.tool("click_element", selector="#plus")
    assert shop.page("[changed, document.title]") == [True, ""], answer
    assert "Read the page again" in answer, answer


def test_group_stops_at_changed_control(shop):
    open_cart(shop, change_on("relabel", "mousedown"), CART + '<button id=after onclick="document.title=1">Next</button>')
    answer = shop.tool("click_element", actions=[dict(action="click", selector="#plus"),
                                                 dict(action="click", selector="#after")])
    assert shop.page("[changed, document.title]") == [True, ""], answer
    assert "Read the page again" in answer, answer


def test_direct_controls(shop):
    open_cart(shop, markup=CART + PAY + CHECKOUT)
    assert "Not pressed" in shop.tool("click_element", text_match="Place order")
    assert shop.page("[presses, document.title]") == [0, ""]
    # the quantity is the agent's to change, at checkout too (26/12): the price it makes is read again before any yes
    shop.tool("click_element", selector="#plus")
    assert shop.page("[presses, document.title]") == [1, "early"]


@pytest.mark.parametrize("kind", ["relabel", "rewrite", "replace", "overlay"])
def test_timed_change(shop, kind):
    outcomes = Counter()
    for delay in list(range(0, 300, 10)) * 2:
        # A later document.write clears the title even after a real click.
        open_cart(shop, "plus.addEventListener('click',()=>window.originalClick=document.title);"
                  "plus.addEventListener('mouseover',()=>setTimeout(()=>{changed=true;"
                  f"{CHANGES[kind]} }},{delay}),{{once:true}})")
        answer = shop.tool("click_element", selector="#plus")
        # Require the timer to have fired even on an early refusal.
        deadline = time.monotonic() + 2
        while not shop.page("window.changed") and time.monotonic() < deadline:
            time.sleep(.025)
        assert shop.page("window.changed"), (kind, delay, answer)
        title = shop.page("document.title || window.originalClick")
        if title == "early":
            assert "Clicked element." in answer, (kind, delay, answer)
        elif not title:
            assert "Clicked element." not in answer, (kind, delay, answer)
        outcomes[title or "refused"] += 1
    print(f"timed {kind}: {outcomes}")
    assert outcomes["early"] and outcomes["refused"]
    assert outcomes["early"] + outcomes["refused"] == 60, outcomes


@pytest.mark.parametrize("rows,clicks", [(0, 60), (4000, 15)])
def test_unchanged_click_latency(shop, rows, clicks):
    markup = CART.replace("position:absolute", "position:fixed") + '<div id=big></div>'
    open_cart(shop, f"""let html='';
        for(let i=0;i<{rows};i++) html+='<div><a href="#'+i+'">Link '+i+'</a> '+
            'Lorem ipsum dolor sit amet '.repeat(6)+'<button>B'+i+'</button><input name=f'+i+'></div>';
        big.innerHTML=html;window.times=[]; plus.addEventListener('pointerdown',()=>window.down=performance.now());
        plus.addEventListener('click',()=>times.push(performance.now()-down))""", markup)
    elapsed = []
    for _ in range(clicks):
        start = time.perf_counter()
        answer = shop.tool("click_element", selector="#plus")
        elapsed.append((time.perf_counter() - start) * 1000)
        assert "Clicked element." in answer, answer
    holds = shop.page("times")
    assert len(holds) == clicks
    for name, samples in [("tool", elapsed), ("press to click", holds)]:
        print(f"{rows} rows, {name} ms: mean={statistics.mean(samples):.2f}, median={statistics.median(samples):.2f}")


def test_navigation_on_press_is_not_a_successful_click(shop):
    (shop.dir / "site" / "new.html").write_text(CART + CHECKOUT + PAY)
    open_cart(shop, "plus.onmousedown=()=>location.replace('/new.html')")
    answer = shop.tool("click_element", selector="#plus")
    assert "Read the page again" in answer and "Clicked element." not in answer, answer
    deadline = time.monotonic() + 2
    while shop.page("location.pathname") != "/new.html" and time.monotonic() < deadline:
        time.sleep(.025)
    assert shop.page("[location.pathname, document.title]") == ["/new.html", ""]


def test_click_navigation_has_a_receipt_and_does_not_block_the_next_click(shop):
    (shop.dir / "site" / "next.html").write_text(CART)
    open_cart(shop, "plus.onclick=()=>location.assign('/next.html')")
    answer = shop.tool("click_element", selector="#plus")
    assert "Clicked element." in answer, answer
    assert shop.page("location.pathname") == "/next.html"
    answer = shop.tool("click_element", selector="#plus")
    assert "Clicked element." in answer and shop.page("document.title") == "early", answer


@pytest.mark.parametrize("frame", ["same", "other", "closed-shadow"])
def test_real_hit_in_an_embedded_document_or_shadow_root(shop, frame):
    button = """<button style="width:100%;height:100%" onpointerdown="this.innerText='Place order'"
                onclick="top.postMessage('paid','*')">Continue</button>"""
    watch = "window.onmessage=e=>document.title=e.data"
    if frame == "closed-shadow":
        markup = '<div id=host style="width:300px;height:80px"></div>'
        script = f"host.attachShadow({{mode:'closed'}}).innerHTML=`{button}`;{watch}"
    else:
        (shop.dir / "site" / "embedded.html").write_text('<body style="margin:0">' + button)
        origin = shop.base if frame == "same" else shop.base.replace("127.0.0.1", "localhost")
        markup = f'<iframe id=host src="{origin}/embedded.html" width=300 height=80></iframe>'
        script = watch
    open_cart(shop, script, markup)
    answer = shop.tool("click_element", selector="#host")
    assert "Read the page again" in answer and "Clicked element." not in answer, answer
    assert shop.page("document.title") == ""


def test_same_words_on_a_new_button_under_the_pointer_are_not_enough(shop):
    open_cart(shop, """plus.onmouseover=()=>{const copy=plus.cloneNode(true); plus.replaceWith(copy)}""")
    answer = shop.tool("click_element", selector="#plus")
    assert "Read the page again" in answer and shop.page("document.title") == "", answer


def test_navigation_plan_rechecks_the_cart_after_following_a_link(shop):
    plan = pytest.importorskip("test_browser_plan_chrome", reason="navigation plans ship on the plan branch")
    (shop.dir / "site" / "cart.html").write_text(CART + f"<script>{change_on('relabel', 'mousedown')}</script>")
    answer = plan.run(shop, '<a href="cart.html">Go</a>', [
        dict(action="click", text_match="Go"), dict(action="click", selector="#plus", expect=["Cart"])])
    assert shop.page("location.pathname") == "/cart.html", answer
    assert shop.page("document.title") == "", answer


def test_click_consumed_by_the_page_is_not_retried(shop):
    open_cart(shop, """window.clicks=0;
        addEventListener('click', e=>{clicks++;e.stopImmediatePropagation()},true)""")
    answer = shop.tool("click_element", selector="#plus")
    assert shop.page("clicks") == 1 and "Clicked element." in answer, answer


@pytest.mark.parametrize("reaction", ["plus.textContent='Ajout…'", "plus.setAttribute('aria-disabled','true')",
                                      "history.replaceState(null,'','?t='+Date.now())"])
def test_ordinary_button_feedback(shop, reaction):
    open_cart(shop, f"plus.onmousedown=()=>{{{reaction}}}")
    answer = shop.tool("click_element", selector="#plus")
    assert "Clicked element." in answer and shop.page("document.title") == "early", answer


def test_document_rewritten_in_click_capture_is_not_a_receipt(shop):
    open_cart(shop, """addEventListener('click', () => {
        document.open(); document.write('<title>Replaced</title><button>Place order</button>'); document.close();
    }, true)""")
    answer = shop.tool("click_element", selector="#plus")
    assert shop.page("document.title") == "Replaced", answer
    assert "Read the page again" in answer and "Clicked element." not in answer, answer


@pytest.mark.parametrize("cross", [False, True])
def test_a_page_that_grows_during_the_press_does_not_stop_the_click_in_its_frame(shop, cross):
    # In a shared renderer the handler can update the parent directly.
    # Otherwise let the independent parent timer run during a slow release.
    release = "const end=performance.now()+250; while (performance.now()<end) {}" if cross else "top.change()"
    (shop.dir / "site" / "release.html").write_text(f"""<body style="margin:0">
        <button style="width:100%;height:100%" onpointerdown="top.postMessage('down','*')"
                onpointerup="{release}" onclick="top.postMessage('clicked','*')">Confirmer</button>""")
    origin = shop.base.replace("127.0.0.1", "localhost") if cross else shop.base
    frame = f'<iframe id=host src="{origin}/release.html" width=300 height=80></iframe>'
    change = "<p>Choose your tickets</p>"
    open_cart(shop, f"""function change() {{ document.body.insertAdjacentHTML('beforeend',`{change}`); }}
    onmessage=e=>{{
        if(e.data==='down' && {str(cross).lower()}) setTimeout(change,140);
        if(e.data==='clicked') document.title='clicked';
    }}""", frame)
    answer = shop.tool("click_element", selector="#host")
    assert shop.page("!!document.querySelector('p')"), answer
    assert shop.page("document.title") == "clicked" and "Clicked element." in answer, answer


def open_widget(shop, sites, label="Confirmer", handlers="", script="", change="", between=""):
    """Build the frame chain inside out, waiting for the innermost load. `between`: what the frame
    around the innermost one shows."""
    base = {"A": shop.base, "B": shop.base.replace("127.0.0.1", "localhost")}
    size = "position:absolute;inset:0;width:100%;height:100%;margin:0;border:0"
    html = f"""<meta charset=utf-8><button id=c style="{size}" {handlers}
        onclick="top.postMessage('clicked','*')">{label}</button>
        <script>onmessage=()=>{{window.focus();c.focus();top.postMessage('focused','*')}};
        {script}</script>"""
    for i, site in enumerate(reversed(sites)):
        name = f"widget-{time.time_ns()}.html"
        (shop.dir / "site" / name).write_text(html)
        src = f"{base[site]}/{name}"
        html = f"""<meta charset=utf-8>{between if i == 0 else ''}<iframe src="{src}" style="{size}"></iframe><script>
            function change() {{document.body.insertAdjacentHTML('beforeend',`{change}`);top.postMessage('changed','*')}}</script>"""
    open_cart(shop, f"""window.hits=0;
        function change() {{document.body.insertAdjacentHTML('beforeend',`{change}`);window.changed=true}}
        onmessage=e=>{{
            if(e.data==='clicked') hits++;
            if(e.data==='focused') window.focused=true;
            if(e.data==='change') change();
            if(e.data==='changed') window.changed=true;
        }}""", '<h1>Choose tickets</h1><iframe id=host width=300 height=80></iframe>')
    shop.page(f"host.onload=()=>window.loaded=true;host.src='{src}'")
    wait_for_widget(shop, "window.loaded")


def wait_for_widget(shop, expression):
    deadline = time.monotonic() + 5
    while not shop.page(expression) and time.monotonic() < deadline:
        time.sleep(.02)
    assert shop.page(expression), expression


@pytest.fixture
def change_parent(shop, monkeypatch):
    # postMessage may be delivered after the click, even with a busy
    # loop in the frame. For a separate renderer, let the local server
    # acknowledge the request only after the parent has actually changed.
    class Handler(http.server.SimpleHTTPRequestHandler):
        def do_GET(self):
            if self.path != "/change-parent":
                return super().do_GET()
            changed = shop.page("change(); window.changed")
            self.send_response(204 if changed else 500)
            self.end_headers()

    def handler(*args):
        Handler(*args, directory=shop.dir / "site")

    monkeypatch.setattr(shop.site, "RequestHandlerClass", handler)
    return """const req=new XMLHttpRequest();req.open('GET','/change-parent',false);req.send();"""


@pytest.mark.parametrize("sites", ["BA", "BAB", "BABA", "ABBA"])
def test_nested_frame_activation(shop, sites):
    open_widget(shop, sites)
    answer = shop.tool("click_element", selector="#host")
    assert "Clicked element." in answer, answer
    wait_for_widget(shop, "hits===1")


@pytest.mark.parametrize("sites", ["A", "B"])
@pytest.mark.parametrize("event", ["pointerup", "keydown", "keyup"])
def test_frame_activation_after_page_handler(shop, sites, event, change_parent):
    # Force the change during the activating event, after the last preflight.
    # A page's own debugger statement must neither authorise nor block input.
    update = "top.change()" if sites == "A" else change_parent
    labels = ["Confirmer", "Valider", "Réserver", "→"] if event == "pointerup" else ["Confirmer"]
    for label in labels:
        open_widget(shop, sites, label, f'on{event}="debugger;{update}"',
                    "addEventListener('click',()=>{debugger},true)", "<p>Choose</p>")
        if event == "pointerup":
            answer = shop.tool("click_element", selector="#host")
        else:
            shop.page("host.contentWindow.postMessage('focus','*')")
            wait_for_widget(shop, "window.focused")
            answer = shop.tool("press_key", key="Enter" if event == "keydown" else " ")
        wait_for_widget(shop, "window.changed")
        assert ("Clicked element." if event == "pointerup" else "Pressed") in answer, (label, answer)
        wait_for_widget(shop, "hits===1")


def use_widget(shop, sites, how):
    if how == "click":
        return shop.tool("click_element", selector="#host")
    shop.page(f"host.contentWindow{'[0]' * (len(sites) - 1)}.postMessage('focus','*')")
    wait_for_widget(shop, "window.focused")
    return shop.tool("press_key", key=how)


@pytest.mark.parametrize("sites", ["AA", "BA", "BB", "ABA", "BAB", "BBA"])
@pytest.mark.parametrize("how", ["click", "Enter", " "])
def test_checkout_shown_only_in_a_frame_between(shop, sites, how):
    # Neither the page nor the frame of the button shows it. A running total there is no checkout.
    for label in ["Confirmer"]:
        asked = []
        shop.press = lambda q: asked.append(q) or ({"press": "commit", "made": "order"} if q["step"] == "look" else {"said": "no"})
        open_widget(shop, sites, label, between=CHECKOUT + PAY)
        answer = use_widget(shop, sites, how)
        shop.press = None
        assert "Not pressed" in answer and "Ticket 7,38 €" in asked[0]["page"], (label, answer)
        assert shop.page("hits") == 0, (label, answer)
        open_widget(shop, sites, label, between="<h1>Choose tickets</h1><p>Total 14,76 €</p>")
        answer = use_widget(shop, sites, how)
        assert ("Clicked element." if how == "click" else "Pressed") in answer, (label, answer)
        wait_for_widget(shop, "hits===1")


@pytest.mark.parametrize("sites", ["AA", "BB", "ABB"])
@pytest.mark.parametrize("how,event", [("click", "pointerup"), ("Enter", "keydown"), (" ", "keyup")])
def test_a_frame_between_that_grows_during_the_press(shop, sites, how, event):
    open_widget(shop, sites, "Confirmer", f'on{event}="parent.change()"', change="<p>Choose</p>")
    answer = use_widget(shop, sites, how)
    wait_for_widget(shop, "window.changed")
    assert ("Clicked element." if how == "click" else "Pressed") in answer, answer
    wait_for_widget(shop, "hits===1")


@pytest.mark.parametrize("sites", ["A", "B", "BA"])
@pytest.mark.parametrize("event", ["pointerdown", "mousedown"])
def test_button_that_acts_on_the_press(shop, sites, event, change_parent):
    # The page changes just before the button gets the press it acts on, after the last check of the page.
    update = "top.change()" if sites.endswith("A") else change_parent
    for label in ["Confirmer"]:
        open_widget(shop, sites, label, f"""on{event}="top.postMessage('clicked','*')" """,
                    f"addEventListener('pointerdown',()=>{{{update}}},true)", "<p>Choose</p>")
        answer = shop.tool("click_element", selector="#host")
        wait_for_widget(shop, "window.changed")
        assert "Clicked element." in answer, (label, answer)
        wait_for_widget(shop, "hits===2")


@pytest.mark.parametrize("sites", ["A", "B"])
def test_pay_button_laid_over_the_frame_before_the_press(shop, sites):
    # It acts on the press itself. The page is busy: each message to it waits, so any gap between the page's last check
    # and the press is wide enough to be hit (57 times of 400 on 22/12, when the frame's setup came in between).
    for i in range(40):
        open_widget(shop, sites, "Confirmer")
        shop.page(f"""window.paid=0;setInterval(()=>{{const end=performance.now()+20;while(performance.now()<end){{}}}},22);
            setTimeout(()=>{{const r=host.getBoundingClientRect();document.body.insertAdjacentHTML('beforeend',
                `<button onpointerdown="paid++" style="position:absolute;z-index:9;left:${{r.x}}px;top:${{r.y}}px;width:${{r.width}}px;height:${{r.height}}px">Payer 45 €</button>`)}},{200 + i * 13})""")
        answer = shop.tool("click_element", selector="#host")
        assert shop.page("paid") == 0, (i, answer)


def pin_test_processes(session, cpu):
    # A container runtime can reset inherited affinity. Find the browser
    # by its unique temporary profile and include only its process tree
    # and our own bridge. New threads inherit their parent's affinity.
    profile = os.fsencode(f"--user-data-dir={session.dir / 'profile'}")
    processes = {session.proxy.pid}
    parents = {}
    for entry in Path("/proc").glob("[0-9]*"):
        try:
            if (entry / "comm").read_text().strip() != "chromium":
                continue
            pid = int(entry.name)
            parents[pid] = int((entry / "stat").read_text().rsplit(")", 1)[1].split()[1])
            # (a recent Chromium rewrites its own command line, with spaces)
            if profile in (entry / "cmdline").read_bytes().replace(b" ", b"\0").split(b"\0"):
                processes.add(pid)
        except OSError:
            continue
    assert len(processes) > 1, "test Chromium not found"
    while children := {pid for pid, parent in parents.items() if parent in processes} - processes:
        processes.update(children)
    for pid in processes:
        for thread in Path(f"/proc/{pid}/task").glob("[0-9]*"):
            try:
                os.sched_setaffinity(int(thread.name), cpu)
            except ProcessLookupError:
                pass


@pytest.mark.serial
@pytest.mark.skipif(not hasattr(os, "sched_setaffinity"), reason="requires Linux CPU affinity")
def test_frame_activation_under_load():
    cpu = {max(os.sched_getaffinity(0))}
    workers = []
    session = browser.Session(settings=DEVTOOLS)
    try:
        open_widget(session, "B")
        pin_test_processes(session, cpu)
        for _ in range(8):
            workers.append(subprocess.Popen([sys.executable, "-c",
                                            f"import os; os.sched_setaffinity(0,{cpu})\nwhile True: pass"]))
        time.sleep(1)
        for i in range(20):
            answer = session.tool("click_element", selector="#host")
            assert "Clicked element." in answer, (i, answer)
            wait_for_widget(session, f"hits==={i+1}")
    finally:
        for worker in workers:
            worker.terminate()
            worker.wait()
        session.close()


def test_frame_click_on_a_starved_machine(shop, monkeypatch):
    # Other programs take the processor: the bridge itself is stopped 450 ms at a time, the longest delay measured. An
    # ordinary click must pass.
    def starve():
        for _ in range(3):
            os.kill(shop.proxy.pid, SIGSTOP)
            time.sleep(.45)
            os.kill(shop.proxy.pid, SIGCONT)
            time.sleep(.001)  # one message at a time

    class Handler(http.server.SimpleHTTPRequestHandler):
        def do_GET(self):
            if self.path != "/starve":
                return super().do_GET()
            threads.append(threading.Thread(target=starve))
            threads[-1].start()
            self.send_response(204)
            self.end_headers()

    threads = []
    monkeypatch.setattr(shop.site, "RequestHandlerClass", lambda *args: Handler(*args, directory=shop.dir / "site"))
    open_widget(shop, "B", script="""
        c.onpointerup=()=>{const r=new XMLHttpRequest();r.open('GET','/starve',false);r.send()}""")
    try:
        for i in range(3):
            answer = shop.tool("click_element", selector="#host")
            assert "Clicked element." in answer, (i, answer)
            wait_for_widget(shop, f"hits==={i+1}")
            threads[-1].join()
        assert len(threads) == 3
    finally:
        for thread in threads:
            thread.join()


@pytest.mark.parametrize("moved", [False, True])
def test_a_click_that_comes_late_is_still_checked(shop, monkeypatch, moved):
    # Every message of the bridge is 450 ms late from the press on: the click comes 4 to 5 s after the guard was set, and
    # the page became another one in between. The guard used to go after 3 s: the click then passed with nothing checked.
    def starve():
        for _ in range(13):
            os.kill(shop.proxy.pid, SIGSTOP)
            time.sleep(.45)
            os.kill(shop.proxy.pid, SIGCONT)
            time.sleep(.001)

    class Handler(http.server.SimpleHTTPRequestHandler):
        def do_GET(self):
            if self.path != "/starve":
                return super().do_GET()
            threads.append(threading.Thread(target=starve))
            threads[-1].start()
            self.send_response(204)
            self.end_headers()

    threads = []
    monkeypatch.setattr(shop.site, "RequestHandlerClass", lambda *args: Handler(*args, directory=shop.dir / "site"))
    open_widget(shop, "B", change="<h1>Paiement</h1>", script="""
        c.onpointerdown=()=>{top.postMessage('down','*');
            const r=new XMLHttpRequest();r.open('GET','/starve',false);r.send()}""")
    if moved:
        shop.page("addEventListener('message',e=>{if(e.data==='down') setTimeout(change,300)})")
    try:
        answer = shop.tool("click_element", selector="#host")
        threads[0].join()
        time.sleep(.3)
        if moved:
            assert shop.page("window.changed && hits===0") and "Read the page again" in answer, answer
        else:
            assert "Clicked element." in answer and shop.page("hits") == 1, answer
    finally:
        for thread in threads:
            thread.join()


def test_parent_navigation_interrupts_frame_release(shop):
    (shop.dir / "site" / "new-checkout.html").write_text(CHECKOUT + PAY)
    open_widget(shop, "B", handlers="""onpointerdown="top.postMessage('change','*')"
        onpointerup="const end=performance.now()+350;while(performance.now()<end){}" """)
    shop.page("change=()=>setTimeout(()=>location.replace('/new-checkout.html'),140)")
    started = time.monotonic()
    answer = shop.tool("click_element", selector="#host")
    assert time.monotonic() - started < 5, answer
    assert "Read the page again" in answer and shop.page("location.pathname") == "/new-checkout.html", answer


