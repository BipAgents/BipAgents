"""Read the active page through the real MCP proxy, without following a single listing."""

import json
import time

from test_signup_guard_chrome import Session, pytestmark  # noqa: F401


def test_listing_links_keep_complete_distinct_addresses_and_labels():
    browser = Session()
    try:
        names = ["Atelier", "Beffroi", "Lilas", "Treille", "Duplex"]
        paths = [f"/rooms/{i}?dates={'x' * 140}&guests=2" for i in range(len(names))]
        page = "<style>article{position:relative}article a{position:absolute;inset:0}</style><main>"
        for name, path in zip(names, paths):
            page += f'<article><h2>{name}</h2><a href="{path}"></a></article>'
        page += (f'<a href="{paths[0]}">Duplicate</a><a href="#here">Local</a>'
                 '<a hidden href="/hidden">Hidden</a><a href="mailto:test@example.org">Mail</a></main>')
        (browser.dir / "site" / "listing.html").write_text(page)
        url = browser.base + "/listing.html"
        browser.tool("navigate", url=url)
        before = browser.page("location.href")
        answer = browser.tool("get_page_links", instance_id="")
        assert answer.splitlines() == [f"{n} -> {browser.base}{p}" for n, p in zip(names, paths)]
        assert browser.page("location.href") == before == url
    finally:
        browser.close()


def test_listing_links_omit_private_parameters_in_addresses_and_labels():
    browser = Session()
    try:
        page = ('<a href="/detail?token=fake1&amp;dates=a%20b&amp;Sig=fake2&amp;sessionId=fake3'
                '&amp;access_token=fake4&amp;s%69g=fake5&amp;guests=2#id_token=fake6">'
                'Room ?session=fake7&amp;signature=fake8</a>'
                '<a href="/detail?dates=a%20b&amp;guests=2">Duplicate</a>')
        (browser.dir / "site" / "listing.html").write_text(page)
        browser.tool("navigate", url=browser.base + "/listing.html")
        answer = browser.tool("get_page_links")
        assert "fake" not in answer and "Duplicate" not in answer
        assert answer.startswith("Room") and answer.endswith("/detail?dates=a%20b&guests=2")
    finally:
        browser.close()


def test_listing_links_never_echo_a_password_field():
    browser = Session()
    try:
        (browser.dir / "site" / "private.html").write_text(
            '<input type="password" value="ExamplePassword762"><a href="/next">ExamplePassword762</a>')
        browser.tool("navigate", url=browser.base + "/private.html")
        answer = browser.tool("get_page_links")
        assert answer.startswith("Not shown: that answer held what a password field holds")
        assert "ExamplePassword762" not in answer
    finally:
        browser.close()


def test_listing_links_mark_changed_dates_guests_and_nearby_sections():
    browser = Session()
    try:
        (browser.dir / "site" / "results.html").write_text("""
            <meta charset="utf-8"><main><h1>Dates flexibles</h1>
            <a href="/a?check_in=2026-12-22&check_out=2026-12-23&adults=2">Exact</a>
            <a href="/b?arrival=20261221&departure=20261224&group_adults=1">Other</a>
            <section><h2>Dates voisines</h2><a href="/c">Suggested</a></section>
            <a href="/d">Outside</a></main>""")
        browser.tool("navigate", url=browser.base + "/results.html?checkin=2026-12-22&checkout=2026-12-23&adults=2")
        rows = browser.tool("get_page_links").splitlines()
        assert rows[0].startswith("Exact -> ") and rows[3].startswith("Outside -> "), rows
        assert rows[1].startswith("[Different search: arrival, departure, adults. Exclude] Other")
        assert rows[2].startswith("[Different search: nearby dates. Exclude] ") and "Suggested" in rows[2]
    finally:
        browser.close()


def test_elements_are_read_at_once_in_order_and_a_heavy_page_says_where_it_stopped():
    """Panel of 24/12: query_elements held a heavy page up to 115 s, and 10 s when nothing matched."""
    browser = Session()
    try:
        (browser.dir / "site" / "small.html").write_text(
            '<ul><li class="a b" data-i="1">One <b>two</b></li><li hidden>Three</li><li>Four</li></ul>')
        (browser.dir / "site" / "heavy.html").write_text(
            "<ul>" + "".join(f"<li><a href='/{i}'>Row {i}</a><i>x</i></li>" for i in range(7000)) + "</ul>")
        browser.tool("navigate", url=browser.base + "/small.html")
        rows = json.loads(browser.tool("query_elements", selector="li"))
        assert [r["text"] for r in rows] == ["One  two", "Four"], rows
        assert rows[0]["attributes"] == {"class_": "a b", "data-i": "1"} and rows[0]["children_count"] == 2
        assert len(json.loads(browser.tool("query_elements", selector="//li", visible_only=False, limit="2"))) == 2
        assert "\nNot a CSS selector" in browser.tool("query_elements", selector="li:contains('One')")
        browser.tool("navigate", url=browser.base + "/heavy.html")
        started = time.monotonic()
        row, = json.loads(browser.tool("query_elements", selector="a", text_filter="row 6999"))
        assert row["attributes"] == {"href": "/6999"}
        assert browser.tool("query_elements", selector=".none") == "[]"
        rows, note = browser.tool("query_elements", selector="li").split("\n", 1)
        assert json.loads(rows)[0]["text"] == "Row 0 x" and note.startswith("Stopped after ") and "of 7000 matches" in note
        assert time.monotonic() - started < 10
    finally:
        browser.close()
