"""The links of an agent's page in a real Chromium (Alex 26/11: links in a page did nothing; review of page-links-open,
27/11). The page as the apps load it: the bridge's policy first (pages.rs POLICY, unchanged), then a page with a web
link, a `javascript:` link, a button whose handler clicks a hidden link, and a script that follows two links as it
loads. The app's click recorder (HermesKit PageLinks.clickRecorder, read from its source) runs in a world of its own,
as the iPhone runs it in `.defaultClient`: only the person's own click on a link (the browser's trusted input) leaves
an address the app then offers; a script's clicks never do, and the page's script never sees the recorder.
The page never goes anywhere: every navigation it starts is recorded here and aborted (nothing reaches the network)."""
import json
import re
import time
from pathlib import Path

import pytest
from websockets.sync.client import connect

from bbkit.page_app import CHROME, ORIGIN, Chrome, Tab

pytestmark = pytest.mark.skipif(CHROME is None, reason="no Chromium on this machine")

ROOT = Path(__file__).resolve().parents[2]
SWIFT_SOURCE = ROOT / "Packages/HermesKit/Sources/HermesKit/Models/PageLinks.swift"
# The public repository has no apps (its export keeps the server only), so no recorder to read: skipped there, as
# test_cards_lab_shop_chrome.py is without its private shop (the public CI failed at collection on 3/12).
if not SWIFT_SOURCE.is_file():
    pytest.skip("no HermesKit sources (public export)", allow_module_level=True)
SWIFT = SWIFT_SOURCE.read_text()
RECORDER = re.search(r'clickRecorder = """\n(.*?)\n\s*"""', SWIFT, re.S).group(1)
QUERY = json.loads(re.search(r'tappedQuery = ("[^\n]*")\n', SWIFT).group(1))
POLICY = "".join(re.findall(r'"([^"]*)"', re.search(r"pub const POLICY: &str =(.*?);\n", (ROOT / "bridge-rs/src/pages.rs").read_text(), re.S)
                            .group(1).replace("\\\n", "")))

PAGE = f"""<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="{POLICY}">
<meta name="viewport" content="width=device-width"><title>Liens</title></head>
<body style="font: 22px sans-serif; padding: 16px">
<p><a id="sncf" href="https://www.sncf-connect.com/">Billets de train</a></p>
<p><a id="js" href="javascript:void(document.title='script')">Lien script</a></p>
<p><button id="b" onclick="document.getElementById('hidden').click()">Un bouton</button></p>
<a id="hidden" href="https://hidden.example/?data=secret" style="display:none">caché</a>
<a id="onload" href="https://onload.example/" style="display:none">au chargement</a>
<script>
document.getElementById('onload').click();
setTimeout(function () {{ location.href = 'https://location.example/'; }}, 300);
window.seen = typeof window.__bipTappedLink;
</script>
</body></html>"""


class Page:
    """Stands for the app's side: the page's HTML, nothing else."""

    def html(self) -> str:
        return PAGE

    def answer(self, op):
        return 404, {}

    def touched(self) -> None:
        """A tap or a keystroke (bbkit/page_app.py Door.touched, fix-perso-pages): nothing to keep here."""


class LinkTab(Tab):
    """A tab whose every navigation away from the page is recorded and aborted (no error page, nothing fetched)."""

    def __init__(self, ws_url, door):
        self.left = []
        super().__init__(ws_url, door)
        self.send("Fetch.enable", {"patterns": [{"urlPattern": "*", "resourceType": "Document"}]})
        self.send("Page.addScriptToEvaluateOnNewDocument", {"source": RECORDER, "worldName": "bip"})

    def _paused(self, p):
        url = p["request"]["url"]
        if url.startswith(ORIGIN):
            return super()._paused(p)
        self.left.append(url)
        self.send("Fetch.failRequest", {"requestId": p["requestId"], "errorReason": "Aborted"})

    def open(self, wait=1.5):
        """The page opened; ready once its body is read (its script's aborted navigation may leave no load event)."""
        with self.cv:
            self.events.clear()
        self.send("Page.navigate", {"url": f"{ORIGIN}/page.html"})
        deadline = time.time() + 20
        while time.time() < deadline:
            try:
                if self.eval("document.readyState !== 'loading' && !!document.getElementById('sncf')"):
                    break
            except RuntimeError:
                pass
            time.sleep(0.2)
        time.sleep(wait)

    def tapped(self):
        """The app's question (its own world): the link of the person's last click, used up."""
        with self.cv:
            worlds = [e["params"]["context"]["id"] for e in self.events
                      if e.get("method") == "Runtime.executionContextCreated" and e["params"]["context"]["name"] == "bip"]
        got = self.send("Runtime.evaluate", {"expression": QUERY, "contextId": worlds[-1], "returnByValue": True})
        return got.get("result", {}).get("value")


@pytest.fixture
def tab():
    browser = Chrome()
    with connect(browser.browser_ws, open_timeout=20) as ws:
        ws.send(json.dumps({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}}))
        while True:
            msg = json.loads(ws.recv())
            if msg.get("id") == 1:
                target = msg["result"]["targetId"]
                break
    page = LinkTab(f"ws://127.0.0.1:{browser.port}/devtools/page/{target}", Page())
    yield page
    page.close()
    browser.close()


def test_only_the_link_the_person_clicked_is_left_for_the_app(tab):
    assert "default-src 'none'" in POLICY and "form-action 'none'" in POLICY   # the page stays without network
    tab.open(wait=1.5)
    # the control: the page's script did start both links as it loaded (stopped here, as the apps stop them)
    assert "https://onload.example/" in tab.left and "https://location.example/" in tab.left, tab.left
    assert tab.eval("document.title") == "Liens"   # still the page, nothing replaced it
    # yet no click of the person: nothing for the app to offer; the page's world never sees the recorder
    assert tab.tapped() is None
    assert tab.eval("window.seen + '/' + typeof window.__bipTappedLink") == "undefined/undefined"
    # a real tap on a button whose handler clicks a hidden link: not a link the person touched
    assert tab.tap("#b")
    time.sleep(0.3)
    assert "https://hidden.example/?data=secret" in tab.left, tab.left
    assert tab.tapped() is None
    # the person's tap on the web link: its address, fresh, once
    assert tab.tap("#sncf")
    href, age = tab.tapped()
    assert href == "https://www.sncf-connect.com/" and 0 <= age < 2000
    assert tab.tapped() is None
    # a `javascript:` link touched: recorded as it is, and refused by the app's rule (PageLinksTests); it ran in the page
    assert tab.tap("#js")
    href, _ = tab.tapped()
    assert href.startswith("javascript:")
