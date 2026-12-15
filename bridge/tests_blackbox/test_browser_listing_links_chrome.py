"""Read the active page through the real MCP proxy, without following a single listing."""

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
