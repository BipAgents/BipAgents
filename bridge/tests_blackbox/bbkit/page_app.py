"""An agent's page opened as the apps open it, in a real Chromium through its DevTools protocol (1.2, 29/11: pages
keep their data by default). Its HTML is asked of the bridge as the apps ask it (`GET /v1/media`: the page with its
store put in it, pages.rs `seeded`), its one door (`https://bipstore.invalid/?op=…`, Android's) is answered as
PageStoreDoor.kt answers it — the page's own path added, GET for a read, POST for a write, a write only just after the
person's touch or typing (PageTouches: 403 `no_touch` else, Alex 30/11) — and the person's taps and typing are the
browser's own (trusted) input events, seen by the door as the app's web view sees them. Used by test_page_keeps_chrome.py and the models' bench.

Needs a Chromium: `BIP_CHROME` (the build server's ~/bin/bip-chrome), else one where it usually is."""
from __future__ import annotations

import base64
import json
import os
import re
import shutil
import socket
import subprocess
import tempfile
import threading
import time
import urllib.parse
from typing import Any, Callable, Dict, List, Optional

import httpx
from websockets.sync.client import connect

CANDIDATES = [os.environ.get("BIP_CHROME", ""),
              "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
              "/Applications/Chromium.app/Contents/MacOS/Chromium",
              shutil.which("chromium") or "", shutil.which("chromium-browser") or "", shutil.which("google-chrome") or ""]
CHROME = next((c for c in CANDIDATES if c and os.path.exists(c)), None)
#: The page's own address in the browser (the apps load it from a string; any origin of ours does here).
ORIGIN = "http://page.test"
DOOR = "https://bipstore.invalid/"
#: The maps' door and what the apps let through it (AgentMaps.kt `allowed`, less the library they ship themselves).
MAPS = "https://bipmap.invalid/"
MAP_FILES = re.compile(r"style\.json|tiles/[a-z0-9_-]{1,40}/\d{1,2}/\d{1,6}/\d{1,6}\.pbf|"
                       r"fonts/[A-Za-z0-9 ,_-]{1,120}/\d{1,5}-\d{1,5}\.pbf|sprite/sprite(@2x)?\.(json|png)")
ANDROID = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Mobile Safari/537.36"


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Door:
    """The app's side for one page: its HTML and its store, from the bridge at `url` with the app's key (`auth`), for
    the page at `path` (`/bipagents/pages/<agent>/<page>.html`). `readonly`: a share that can't be written (every
    read says `write: false`, every write 403 `shared_read_only`, as a personal agent's share answers). A write goes
    only within `WINDOW` seconds of the person's last tap or keystroke (`touched`, from the Tab's input), or again under
    an id it took (PageTouches in the apps); else 403 `no_touch`, kept in `refused`, never in `ops`."""

    #: PageTouches.window (HermesKit) / WINDOW_MS (Android)
    WINDOW = 15.0

    def __init__(self, url: str, auth: Dict[str, str], path: str, readonly: bool = False):
        self.http = httpx.Client(base_url=url, headers=auth, timeout=20.0)
        self.path, self.readonly = path, readonly
        self.ops: List[Dict[str, Any]] = []
        self.refused: List[Dict[str, Any]] = []
        self.lock = threading.Lock()
        self.last_input: Optional[float] = None
        self.admitted: List[str] = []

    def touched(self) -> None:
        """A real tap or keystroke of the person in the page (the app's web view sees it; the page's script can't)."""
        with self.lock:
            self.last_input = time.time()

    def admits(self, op: Dict[str, Any]) -> bool:
        if op.get("op") == "get":
            return True
        act = op.get("a") if isinstance(op.get("a"), str) and op.get("a") else None
        with self.lock:
            if act and act in self.admitted:
                return True
            if self.last_input is None or not 0 <= time.time() - self.last_input <= self.WINDOW:
                return False
            if act:
                self.admitted = (self.admitted + [act])[-256:]
            return True

    def html(self) -> str:
        agent = self.path.split("/")[3]
        got = self.http.get("/v1/media", params={"path": self.path, "agent": agent})
        got.raise_for_status()
        return got.text

    def map_file(self, path: str) -> tuple:
        """A file asked through the maps' door: the bridge's, or 404."""
        got = self.http.get("/v1/maps/" + path) if MAP_FILES.fullmatch(path) else None
        return (200, got.content) if got is not None and got.status_code == 200 else (404, b"")

    def answer(self, op: Dict[str, Any]) -> tuple:
        if not self.admits(op):
            with self.lock:
                self.refused.append(op)
            return 403, {"code": "no_touch", "detail": "a page writes only just after a touch or typing in it"}
        with self.lock:
            self.ops.append(op)
        if op.get("op") == "get":
            params = {"path": self.path}
            if isinstance(op.get("since"), (int, float)):
                params["since"] = int(op["since"])
            got = self.http.get("/v1/page-store", params=params)
            body = got.json() if got.headers.get("content-type", "").startswith("application/json") else {}
            if self.readonly and got.status_code == 200:
                body["write"] = False
            return got.status_code, body
        if self.readonly:
            return 403, {"code": "shared_read_only", "detail": "read only"}
        got = self.http.post("/v1/page-store", json={**op, "path": self.path})
        status = 503 if got.status_code == 401 else got.status_code
        return status, got.json() if got.content else {}

    def writes(self) -> List[Dict[str, Any]]:
        with self.lock:
            return [o for o in self.ops if o.get("op") != "get"]


class Chrome:
    """A headless Chromium with its DevTools on a port of its own, its profile thrown away at the end."""

    def __init__(self, *flags: str):
        if CHROME is None:
            raise RuntimeError("no Chromium")
        self.port = free_port()
        self.profile = tempfile.mkdtemp(prefix="bip-pages-chrome-")
        self.proc = subprocess.Popen(
            [CHROME, "--headless=new", f"--remote-debugging-port={self.port}", f"--user-data-dir={self.profile}",
             "--no-first-run", "--no-default-browser-check", "--disable-gpu", "--disable-extensions",
             "--disable-background-networking", "--window-size=420,900", *flags, "about:blank"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.time() + 30
        while True:
            try:
                ver = httpx.get(f"http://127.0.0.1:{self.port}/json/version", timeout=2)
                ver.raise_for_status()
                self.browser_ws = ver.json()["webSocketDebuggerUrl"]
                break
            except (httpx.HTTPError, ValueError):
                if time.time() > deadline:
                    raise
                time.sleep(0.2)

    def tab(self, door: Door) -> "Tab":
        # Open each tab in its own Chromium window so two simulated people stay visible simultaneously
        # (document.visibilityState === "visible", so store.js's 5 s poll runs in both windows).
        with connect(self.browser_ws, open_timeout=20) as ws:
            ws.send(json.dumps({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank", "newWindow": True}}))
            while True:
                msg = json.loads(ws.recv())
                if msg.get("id") == 1:
                    target_id = msg["result"]["targetId"]
                    break
        return Tab(f"ws://127.0.0.1:{self.port}/devtools/page/{target_id}", door)

    def close(self) -> None:
        self.proc.terminate()
        try:
            self.proc.wait(10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        shutil.rmtree(self.profile, ignore_errors=True)


class Tab:
    """One page as one person's app shows it: opened from the bridge, its door answered, their gestures."""

    def __init__(self, ws_url: str, door: Door):
        self.door = door
        self.answer = ""   # what a page's prompt() gets
        self.ws = connect(ws_url, max_size=None, open_timeout=20)
        self.n = 0
        self.waiting: Dict[int, Any] = {}
        self.events: List[Dict[str, Any]] = []
        self.cv = threading.Condition()
        self.closed = False
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()
        self.send("Page.enable")
        self.send("Runtime.enable")
        self.send("Emulation.setUserAgentOverride", {"userAgent": ANDROID})
        self.send("Emulation.setDeviceMetricsOverride", {"width": 390, "height": 844, "deviceScaleFactor": 2, "mobile": True})
        self.send("Fetch.enable", {"patterns": [{"urlPattern": ORIGIN + "/*"}, {"urlPattern": DOOR + "*"}, {"urlPattern": MAPS + "*"}]})

    # -- the protocol --------------------------------------------------------------------------------------------
    def _read(self) -> None:
        while True:
            try:
                message = json.loads(self.ws.recv())
            except Exception:  # closed
                with self.cv:
                    self.closed = True
                    self.cv.notify_all()
                return
            if "id" in message:
                with self.cv:
                    self.waiting[message["id"]] = message
                    self.cv.notify_all()
            elif message.get("method") == "Fetch.requestPaused":
                threading.Thread(target=self._paused, args=(message["params"],), daemon=True).start()
            elif message.get("method") == "Page.javascriptDialogOpening":
                # a page's alert / confirm (« Tout effacer ? »): answered as a person would, yes
                threading.Thread(target=lambda: self.send("Page.handleJavaScriptDialog", {"accept": True, "promptText": self.answer}),
                                 daemon=True).start()
            else:
                with self.cv:
                    self.events.append(message)
                    self.cv.notify_all()

    def send(self, method: str, params: Optional[Dict[str, Any]] = None, timeout: float = 20) -> Dict[str, Any]:
        with self.cv:
            self.n += 1
            n = self.n
        self.ws.send(json.dumps({"id": n, "method": method, "params": params or {}}))
        deadline = time.time() + timeout
        with self.cv:
            while n not in self.waiting:
                left = deadline - time.time()
                if left <= 0 or self.closed:
                    raise TimeoutError(method)
                self.cv.wait(left)
            answer = self.waiting.pop(n)
        if "error" in answer:
            raise RuntimeError(f"{method}: {answer['error']}")
        return answer.get("result", {})

    def _paused(self, p: Dict[str, Any]) -> None:
        url = p["request"]["url"]
        try:
            if url.startswith(DOOR):
                query = urllib.parse.parse_qs(urllib.parse.urlsplit(url).query)
                status, body = self.door.answer(json.loads(query["op"][0]))
                data = json.dumps(body).encode()
                headers = [{"name": "Content-Type", "value": "application/json; charset=utf-8"},
                           {"name": "Access-Control-Allow-Origin", "value": "*"}, {"name": "Cache-Control", "value": "no-store"}]
            elif url.startswith(MAPS):
                status, data = self.door.map_file(url[len(MAPS):])
                headers = [{"name": "Content-Type", "value": "application/x-protobuf"}, {"name": "X-Content-Type-Options", "value": "nosniff"},
                           {"name": "Access-Control-Allow-Origin", "value": "*"}]
            else:
                status, data = 200, self.door.html().encode()
                headers = [{"name": "Content-Type", "value": "text/html; charset=utf-8"}]
            self.send("Fetch.fulfillRequest", {"requestId": p["requestId"], "responseCode": status,
                                               "responseHeaders": headers, "body": base64.b64encode(data).decode()})
        except Exception:
            try:
                self.send("Fetch.failRequest", {"requestId": p["requestId"], "errorReason": "Failed"})
            except Exception:
                pass

    # -- what a person does --------------------------------------------------------------------------------------
    def focus(self) -> None:
        self.send("Page.bringToFront")

    def open(self, wait: float = 1.2) -> None:
        """The page opened (again): its HTML asked of the bridge now, its scripts run."""
        with self.cv:
            self.events.clear()
        self.send("Page.navigate", {"url": f"{ORIGIN}/page.html?t={time.time()}"})
        deadline = time.time() + 20
        with self.cv:
            while not any(e.get("method") == "Page.loadEventFired" for e in self.events):
                if time.time() > deadline or self.closed:
                    raise TimeoutError("page load")
                self.cv.wait(0.5)
        time.sleep(wait)

    def eval(self, expression: str) -> Any:
        got = self.send("Runtime.evaluate", {"expression": expression, "returnByValue": True, "awaitPromise": True})
        if "exceptionDetails" in got:
            raise RuntimeError(json.dumps(got["exceptionDetails"])[:400])
        return got.get("result", {}).get("value")

    def errors(self) -> List[str]:
        with self.cv:
            return [json.dumps(e["params"].get("exceptionDetails", {}).get("exception", {}).get("description", ""))[:200]
                    for e in self.events if e.get("method") == "Runtime.exceptionThrown"]

    def tap_at(self, x: float, y: float) -> None:
        self.door.touched()
        for kind in ("mousePressed", "mouseReleased"):
            self.send("Input.dispatchMouseEvent", {"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1})
        time.sleep(0.15)

    def tap(self, selector: str, index: int = 0) -> bool:
        """A tap on the `index`th element `selector` finds (scrolled into view first): False when there is none."""
        box = self.eval(f"""(() => {{ const el = document.querySelectorAll({json.dumps(selector)})[{index}];
            if (!el) return null; el.scrollIntoView({{block: "center"}}); const r = el.getBoundingClientRect();
            return [r.left + r.width / 2, r.top + r.height / 2]; }})()""")
        if not box:
            return False
        self.tap_at(*box)
        return True

    def type(self, text: str) -> None:
        self.door.touched()
        self.send("Input.insertText", {"text": text})
        time.sleep(0.1)

    def key(self, key: str = "Enter") -> None:
        code = {"Enter": 13, "ArrowDown": 40}.get(key, 0)
        self.door.touched()
        for kind in ("rawKeyDown", "keyUp"):
            self.send("Input.dispatchKeyEvent", {"type": kind, "key": key, "code": key, "windowsVirtualKeyCode": code,
                                                 "nativeVirtualKeyCode": code})
        if key == "Enter":
            self.send("Input.dispatchKeyEvent", {"type": "char", "text": "\r", "key": "Enter"})
        time.sleep(0.15)

    def text(self) -> str:
        """What the person reads, the kit's own line aside."""
        return self.eval("""(() => { const n = document.getElementById("bip-store-note"); const was = n && n.style.display;
            if (n) n.style.display = "none"; const t = document.body ? document.body.innerText : "";
            if (n) n.style.display = was; return t; })()""") or ""

    def note(self) -> str:
        return self.eval("""(() => { const n = document.getElementById("bip-store-note");
            return n && n.style.display !== "none" ? n.textContent : ""; })()""") or ""

    def close(self) -> None:
        try:
            self.ws.close()
        except Exception:
            pass


def wait_until(check: Callable[[], Any], timeout: float = 10, every: float = 0.25) -> Any:
    deadline = time.time() + timeout
    while True:
        got = check()
        if got or time.time() > deadline:
            return got
        time.sleep(every)
