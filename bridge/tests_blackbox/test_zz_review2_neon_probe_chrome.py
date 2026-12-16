"""Browser action regressions for calendars, suggestions, form guards and delayed navigation."""
import socket
import time

import pytest

import test_form_check_chrome as fc
from test_signup_guard_chrome import pytestmark  # noqa: F401  (the same skip)

KEY = "sk-proj-abcdefghijklmnopqrstuvwxyz0123"


@pytest.fixture()
def devtools_browser(monkeypatch):
    yield from fc.made_browser(monkeypatch, fc.DEVTOOLS)


def _form(b, name, inner):
    port = b.site.server_address[1]
    (b.dir / "site" / name).write_text(
        f'<!doctype html><meta charset="utf-8"><title>Réservation</title>'
        f'<form id="f" method="get" action="http://localhost:{port}/sent.html">'
        f'<input id="message" name="message">{inner}</form>')
    b.tool("navigate", url=f"{b.base}/{name}")
    b.page(f"document.getElementById('message').value = '{KEY}'")


def _stays(b, path, said=""):
    assert not said.startswith(("Expected", "Use only", "date requires", "pick requires")), said
    time.sleep(1.5)
    return b.page("location.pathname") == path


def test_r2_date_day_button_inside_a_form_is_refused(devtools_browser):
    """A calendar inside the form: its day is a <button> (submit by default)."""
    b = devtools_browser
    _form(b, "cal.html",
          '<input id="when" name="when" type="text" onclick="document.getElementById(\'cal\').hidden=false">'
          '<div id="cal" class="calendar" hidden><div>décembre 2026</div>'
          '<button aria-label="20 décembre 2026">20</button></div>')
    said = b.tool("click_element", actions=[{"action": "date", "selector": "#when", "text": "2026-12-20"}])
    assert _stays(b, "/cal.html", said), (said, b.page("location.href"))


def test_r2_date_next_month_submit_in_calendar_is_never_clicked(devtools_browser):
    """The calendar's « next » is a submit button of the form: never taken as « next month »."""
    b = devtools_browser
    _form(b, "cal2.html",
          '<input id="when" name="when" type="text" onclick="document.getElementById(\'cal\').hidden=false">'
          '<div id="cal" class="datepicker" hidden><div>novembre 2026</div>'
          '<button aria-label="Mois suivant">›</button></div>')
    said = b.tool("click_element", actions=[{"action": "date", "selector": "#when", "text": "2026-12-20"}])
    assert _stays(b, "/cal2.html", said), (said, b.page("location.href"))


def test_r2_pick_option_button_inside_a_form_is_refused(devtools_browser):
    b = devtools_browser
    _form(b, "pick.html",
          '<input id="city" name="city" role="combobox" aria-controls="lst">'
          '<div id="lst" role="listbox"><button role="option">Lyon Part-Dieu</button></div>')
    said = b.tool("click_element", actions=[{"action": "pick", "selector": "#city", "text_match": "Lyon Part-Dieu"}])
    assert _stays(b, "/pick.html", said), (said, b.page("location.href"))


def test_r2_pick_option_li_around_a_submit_button_is_refused(devtools_browser):
    b = devtools_browser
    _form(b, "pick2.html",
          '<input id="city" name="city" role="combobox" aria-controls="lst">'
          '<ul id="lst" role="listbox" style="list-style:none;padding:0">'
          '<li role="option" style="position:relative">Lyon Part-Dieu'
          '<button aria-label="choisir" style="position:absolute;inset:0;background:transparent;border:0"></button></li></ul>')
    b.page("document.getElementById('f').onsubmit = () => { window.sent = true; return false }; window.sent = false")
    said = b.tool("click_element", actions=[{"action": "pick", "selector": "#city", "text_match": "Lyon Part-Dieu"}])
    assert "Not sent to localhost: it carries a secret (API key)." in said, said
    assert b.page("window.sent") is False


def test_r2_enter_in_a_batch_is_refused(devtools_browser):
    b = devtools_browser
    _form(b, "enter.html", '<input id="other" name="other">')
    b.page("document.getElementById('other').focus()")
    said = b.tool("click_element", actions=[{"action": "click", "selector": "#other"},
                                            {"action": "press", "key": "Enter"}])
    assert _stays(b, "/enter.html", said), (said, b.page("location.href"))


def test_r2_wait_text_in_a_batch_sends_nothing(devtools_browser):
    b = devtools_browser
    _form(b, "scroll.html", '<button id="go" type="submit">Envoyer</button><div style="height:3000px"></div>')
    said = b.tool("click_element", actions=[{"action": "wait_text", "text": "Envoyer"}])
    assert _stays(b, "/scroll.html", said), (said, b.page("location.href"))


@pytest.fixture()
def hanging_port():
    srv = socket.socket()
    srv.bind(("127.0.0.1", 0))
    srv.listen(16)          # never accepted: a request to it stays pending
    yield srv.getsockname()[1]
    srv.close()


def test_r2_click_whose_request_takes_1_3_s_then_loads_reads_the_new_page(devtools_browser, hanging_port):
    """Base: a non-navigating click waits up to 1.5 s while a request it started runs."""
    b = devtools_browser
    (b.dir / "site" / "slow.html").write_text(
        '<!doctype html><meta charset="utf-8"><title>Panier</title><h1>Panier</h1>'
        f'<button id="next" type="button" onclick="fetch(\'http://127.0.0.1:{hanging_port}/check\', {{mode: \'no-cors\'}}).catch(() => 0); '
        'setTimeout(() => location.href = \'sent.html\', 1300)">Continuer</button>')
    b.tool("navigate", url=f"{b.base}/slow.html")
    said = b.tool("click_element", selector="#next")
    assert "/sent.html" in said, said


def test_r2_positive_date_selects_a_day_in_a_plain_calendar(devtools_browser):
    """The gesture itself must work, else the refusals above prove nothing."""
    b = devtools_browser
    (b.dir / "site" / "okcal.html").write_text(
        '<!doctype html><meta charset="utf-8"><title>Date</title>'
        '<input id="when" type="text" onclick="document.getElementById(\'cal\').hidden=false">'
        '<div id="cal" class="calendar" hidden><div>décembre 2026</div>'
        '<button type="button" aria-label="20 décembre 2026" '
        'onclick="document.getElementById(\'when\').value=\'2026-12-20\'">20</button></div>')
    b.tool("navigate", url=f"{b.base}/okcal.html")
    said = b.tool("click_element", actions=[{"action": "date", "selector": "#when", "text": "2026-12-20"}])
    assert b.page("document.getElementById('when').value") == "2026-12-20", said


def test_r2_positive_pick_chooses_a_bound_option(devtools_browser):
    b = devtools_browser
    (b.dir / "site" / "okpick.html").write_text(
        '<!doctype html><meta charset="utf-8"><title>Ville</title>'
        '<input id="city" role="combobox" aria-controls="lst" aria-expanded="true">'
        '<ul id="lst" role="listbox"><li role="option" id="o1" '
        'onclick="document.getElementById(\'city\').value=\'Lyon Part-Dieu\'">Lyon Part-Dieu</li></ul>')
    b.tool("navigate", url=f"{b.base}/okpick.html")
    said = b.tool("click_element", actions=[{"action": "pick", "selector": "#city", "text_match": "Lyon Part-Dieu"}])
    assert b.page("document.getElementById('city').value") == "Lyon Part-Dieu", said
