"""The gym exercises of an agent's page (bridge-rs/src/exercises.rs): `<div data-exo="front plank">` shows its still
picture, a tap plays the movement in 3D through the maps' door, as the apps let it through (bbkit/page_app.py), under
the page's own policy and guard; the bridge asks a release for a few pieces only, and refuses what isn't the
catalogue's.

Needs a Chromium with software WebGL (`BIP_CHROME`), and for the pictures and the 3D the release's folder
(`BIP_EXERCISES`: exercises.bin, 80 MB, scripts/exercises/pack.py): skipped without."""
import http.server
import os
import re
import threading

import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, media_of, text_of
from bbkit.page_app import CHROME, Chrome, Door, wait_until

FOLDER = os.environ.get("BIP_EXERCISES", "")
real = pytest.mark.skipif(not FOLDER or CHROME is None, reason="no BIP_EXERCISES folder or no Chromium")

PAGE = """<html lang="fr"><h1>Séance</h1><div class="card"><h2>Planche</h2><div data-exo="front plank"></div></div>
<div class="card"><h2>Tirage</h2><div data-exo='Band rows' data-sex="f"></div></div>
<div class="card"><h2>Rien</h2><div data-exo="band pull apart"></div></div><div id="more"></div><div style="height:3000px"></div>
<script>const more = [{nom: "Pompes", exo: "push-ups"}];
document.getElementById("more").innerHTML = more.map(m => `<div class="card"><h2>${m.nom}</h2><div data-exo="${m.exo}"></div></div>`).join("");</script>"""


class Release:
    """The release's download, by pieces, as GitHub gives them (`junk`: other bytes; « endless »: they never stop)."""

    def __init__(self, junk=False):
        self.asked, self.sent = [], 0
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                first, last = map(int, re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers["Range"]).groups())
                outer.asked.append((self.path, last - first + 1))
                data = bytes(last - first + 1)
                if not junk:
                    with open(os.path.join(FOLDER, "exercises.bin"), "rb") as whole:
                        whole.seek(first)
                        data = whole.read(last - first + 1)
                self.send_response(206)
                if junk == "endless":
                    self.end_headers()
                    try:
                        while True:
                            outer.sent += self.wfile.write(bytes(1 << 20))
                    except OSError:
                        return
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def log_message(self, *args):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()


def test_other_bytes_are_refused_and_the_page_is_made_all_the_same(bridges):
    release = Release(junk=True)
    bridge = bridges.new("exo", lambda c: c["maps"].update({"exercises_url": release.url})).start()
    give_token(bridge)
    result = call(bridge, "create_page", {"html": PAGE, "title": "Séance"})
    said = text_of(result)
    assert result["isError"] is False and "« band pull apart » (closest: Band " in said and "MEDIA:" in said
    assert len(release.asked) == 3 and all(re.fullmatch(r"/exercices-3d-[\d-]+/exercises\.bin", path) for path, _ in release.asked)
    assert not list((bridge.state_dir / "exercises").glob("*"))
    html = bridge.get("/v1/media", params={"path": media_of(result)}, headers=AUTH).text
    assert '"front plank":["Front Plank on Elbows"' in html and "data:image/webp" not in html
    for path in ["0/1", "999999/999999"]:
        assert bridge.get(f"/v1/maps/tiles/exo/0/{path}.pbf", headers=AUTH).status_code == 404
    release.close()


def test_a_release_that_never_stops_is_left_at_once(bridges):
    release = Release(junk="endless")   # review 28/12: 11 GB of memory in 8 s
    bridge = bridges.new("exo", lambda c: c["maps"].update({"exercises_url": release.url})).start()
    give_token(bridge)
    assert call(bridge, "create_page", {"html": PAGE, "title": "Séance"})["isError"] is False
    assert len(release.asked) == 3 and release.sent < 64 << 20, release.sent
    release.close()


@real
def test_a_tap_plays_the_movement_and_it_stops_off_the_screen(bridges):
    release = Release()
    bridge = bridges.new("exo", lambda c: c["maps"].update({"exercises_url": release.url})).start()
    give_token(bridge)
    result = call(bridge, "create_page", {"html": PAGE, "title": "Séance"})
    # the three stills, a few KB each, and nothing else yet
    assert len(release.asked) == 3 and sum(size for _, size in release.asked) < 90_000
    chrome = Chrome("--use-angle=swiftshader", "--enable-unsafe-swiftshader")
    try:
        tab = chrome.tab(Door(bridge.url, AUTH, media_of(result)))
        # before any script runs (Android's conversation, until the first touch): the pictures of the page's own tags
        tab.send("Emulation.setScriptExecutionDisabled", {"value": True})
        tab.open()
        assert tab.eval("[...document.querySelectorAll('[data-exo] > .bip-exo > img')].map(i => i.naturalWidth)") == [640, 640]
        tab.send("Emulation.setScriptExecutionDisabled", {"value": False})
        tab.open()
        shown = "[...document.querySelectorAll('.bip-exo > img')].filter(i => i.src.startsWith('data:') && i.naturalWidth === 640).length"
        assert tab.eval(shown) == 3, tab.errors()   # the one a script draws too, through the guard
        assert wait_until(lambda: tab.eval("document.documentElement.classList.contains('bip-exo-3d')"))
        assert tab.tap(".bip-exo")
        live = "document.querySelectorAll('.bip-exo.live > canvas').length"
        assert wait_until(lambda: tab.eval(live) == 1, 30), tab.errors()
        # « À éviter », not « Erreur »: Alex took it for a failure (28/12); its words are what VoiceOver reads
        assert tab.eval("(b => [b.textContent, b.getAttribute('aria-label')])(document.querySelector('.bip-exo-wrong'))") == ["À éviter", None]
        assert tab.tap(".bip-exo-wrong") and tab.eval("document.querySelector('.bip-exo-wrong').textContent") == "Hanches qui s’affaissent"
        # a tap on a muscle names it, on the right movement (two more mistakes, then it)
        for _ in range(3):
            tab.tap(".bip-exo-wrong")
        said = "document.querySelector('.bip-exo-wrong').textContent"
        assert tab.eval(said) == "✓" and wait_until(lambda: tab.eval(said) == "À éviter", 5)
        x, y, w, h = tab.eval("(r => [r.x, r.y, r.width, r.height])(document.querySelector('.bip-exo').getBoundingClientRect())")
        named = lambda: tab.eval("document.querySelector('.bip-exo-name').textContent")
        wait_until(lambda: tab.tap_at(x + w * 0.45, y + h * 0.4) or named(), 5)
        assert named() in ("Fessiers", "Abdominaux", "Quadriceps"), named()
        # the other body, everywhere in the page
        assert tab.tap(".bip-exo-who") and wait_until(lambda: tab.eval(live) == 1, 30)
        assert wait_until(lambda: tab.eval("[...document.querySelectorAll('.bip-exo > img')].every(i => i.src.startsWith('blob:') && i.naturalWidth === 640)"))
        # one at a time
        assert tab.tap(".bip-exo", 1)
        assert wait_until(lambda: tab.eval("document.querySelectorAll('.bip-exo')[1].classList.contains('live')"), 30)
        assert tab.eval("document.querySelectorAll('canvas').length") == 1
        tab.eval("scrollTo(0, 3000)")
        assert wait_until(lambda: tab.eval("document.querySelectorAll('canvas').length") == 0)
        assert tab.errors() == []
        # the network gone: what was seen plays again
        release.close()
        tab.open()
        assert wait_until(lambda: tab.eval("document.documentElement.classList.contains('bip-exo-3d')"))
        tab.tap(".bip-exo")
        assert wait_until(lambda: tab.eval(live) == 1, 30), tab.errors()
    finally:
        chrome.close()
