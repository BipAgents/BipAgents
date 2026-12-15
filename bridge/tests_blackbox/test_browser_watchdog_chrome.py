"""2/12 (Alex's aibox, agent Vie): the agent's visible browser looked stuck. Its container ran, Chrome's GPU process at
~28 % CPU without end, nothing asked of it; only a call over 115 s ever ended anything, and only the MCP server. The
bridge now watches each agent's browser (browser_watchdog.rs): does it answer, and what CPU it uses. It is restarted
(`systemctl --user try-restart bipagents-browser-<agent>`: its profile kept, never one stopped meanwhile) when it stopped answering, or burned CPU for
ten minutes with nothing going on; never during an action or the person's hold, at most once per quarter of an hour,
and never in a loop.

A real Chromium (`BIP_CHROME`) stands for the browser: frozen (SIGSTOP on its main process: its DevTools port takes
the connection and never answers), or busy on a page whose script burns CPU. The bridge's watch runs with minutes of a
second (`BIP_TEST_BROWSER_WATCH_SECONDS=1`); `podman` and `systemctl` are the suite's fakes, `podman inspect` answering
the Chromium's process, whose cgroup the bridge reads its CPU from."""
import http.server
import json
import os
import shutil
import signal
import subprocess
import tempfile
import threading
import time
from pathlib import Path

import httpx
import pytest

from bbkit.common import AUTH, sse
from bbkit.servers import free_port, wait_until
from test_card_payments_chrome import CHROME

pytestmark = pytest.mark.skipif(CHROME is None, reason="no Chromium on this machine")

RESTARTED = "browser watchdog: browser restarted"
GAVE_UP = "browser watchdog: 3 restarts did not help, left alone until the bridge starts again"

PAGES = {
    "/plain.html": "<title>Secret title of the page</title><p>plain</p>",
    # about 80 % of one core, the page still answering between its bursts
    "/burn.html": "<title>Burn</title><p>burn</p>"
                  "<script>setInterval(() => { const t = Date.now(); while (Date.now() - t < 80); }, 100)</script>",
}


class Pages(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = PAGES.get(self.path.split("?")[0])
        if body is None:
            self.send_response(404)
            self.end_headers()
            return
        data = ("<!doctype html><meta charset=utf-8>" + body).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass


@pytest.fixture
def site():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Pages)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{server.server_address[1]}"
    server.shutdown()


def main_process(port):
    """The Chromium listening on `port`: its browser process (not a child of it, nor the podman client of a wrapper)."""
    wanted = f"--remote-debugging-port={port}".encode()
    for entry in Path("/proc").iterdir():
        if not entry.name.isdigit():
            continue
        try:
            # Chrome can rewrite argv as a single process title after startup.
            # Match whole flags in both representations, still excluding child processes.
            command = (entry / "cmdline").read_bytes().replace(b"\0", b" ").split()
            name = (entry / "comm").read_text().strip()
        except OSError:
            continue
        if wanted in command and not any(a.startswith(b"--type=") for a in command) and name in (
                "chromium", "chrome", "chromium-browse", "brave", "Brave Browser", "Google Chrome"):
            return int(entry.name)
    return None


class Chromium:
    def __init__(self, url):
        self.port = free_port()
        self.profile = tempfile.mkdtemp(prefix="bip-chrome-")
        self.proc = subprocess.Popen([CHROME, "--headless=new", f"--remote-debugging-port={self.port}",
                                      f"--user-data-dir={self.profile}", "--no-first-run", "--no-default-browser-check",
                                      "--window-size=1366,768", url],
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        assert wait_until(self.answers, timeout=30)
        assert wait_until(lambda: main_process(self.port) is not None, timeout=10)
        self.pid = main_process(self.port)
        self.stopped = False

    def answers(self):
        try:
            return httpx.get(f"http://127.0.0.1:{self.port}/json/version", timeout=2).status_code == 200
        except httpx.HTTPError:
            return False

    def freeze(self):
        os.kill(self.pid, signal.SIGSTOP)
        self.stopped = True

    def thaw(self):
        if self.stopped:
            os.kill(self.pid, signal.SIGCONT)
            self.stopped = False

    def close(self):
        self.thaw()
        self.proc.terminate()
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=10)
        shutil.rmtree(self.profile, ignore_errors=True)


@pytest.fixture
def chromium(site):
    made = []

    def start(path="/plain.html"):
        browser = Chromium(site + path)
        made.append(browser)
        return browser

    yield start
    for browser in made:
        browser.close()


def watched_bridge(bridges, fakes, browser, cpu=True):
    """A bridge whose agent Vie has `browser` as its visible browser, watched every second. cpu=False: its container
    is never found (`podman inspect` fails), so no CPU is measured and only the answers count: the test Chromium's
    cgroup is the whole test session's (other workers' Chromes, the bridges), busy on a loaded build server, and a
    restart for CPU must not stand in for the one a test waits for (3/12: red once, in a parallel run under load)."""
    bridge = bridges.new()
    bridge.config["agents"]["Vie"] = {"hermes_url": fakes.down.url, "hermes_key": "v" * 32,
                                      "desktop_vnc": f"tcp://127.0.0.1:{free_port()}"}
    folder = bridge.data / "browsers" / "vie"
    folder.mkdir(parents=True)
    (folder / "ports.json").write_text(json.dumps({"cdp": browser.port, "vnc": free_port()}))
    # its container's first process, whose cgroup holds the browser's CPU
    if cpu:
        bridge.commands.rule("podman", ["inspect", "--format", "{{.State.Pid}}", "bipagents-browser-vie"],
                             stdout=f"{browser.pid}\n")
    else:
        bridge.commands.rule("podman", ["inspect", "--format", "{{.State.Pid}}", "bipagents-browser-vie"], exit=125,
                             stderr="Error: no such container")
    bridge.env_extra["BIP_TEST_BROWSER_WATCH_SECONDS"] = "1"
    bridge.start()
    return bridge, folder


def restarts(bridge, agent="vie"):
    return [c for c in bridge.commands.of("systemctl") if c == ["--user", "try-restart", f"bipagents-browser-{agent}"]]


def looks_inside(bridge, agent="vie"):
    """The watchdog's looks into the container right before a restart (browser_watchdog.rs `going_on_command`)."""
    return [c for c in bridge.commands.of("podman")
            if c[:4] == ["exec", f"bipagents-browser-{agent}", "sh", "-c"] and "bipagents-calls" in c[4]
            and "date +%s" in c[4]]


def lines(bridge, msg):
    return [e for e in bridge.logs() if e.get("msg") == msg]


def keep_touching(path, stop):
    """bip-browser-mcp marking a call that runs (`acted`, every 15 s of one; here every half second)."""
    def run():
        while not stop.is_set():
            path.touch()
            time.sleep(0.5)
    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    return thread


def test_a_frozen_browser_is_restarted_once_and_said_in_one_line(bridges, fakes, chromium):
    browser = chromium()
    bridge, folder = watched_bridge(bridges, fakes, browser, cpu=False)
    time.sleep(4)
    assert restarts(bridge) == []                     # it answers: left alone
    browser.freeze()
    frozen = time.monotonic()
    # three missed looks (a second each here, each probe 2 s at most): a deadline, not the time it takes on a calm server
    assert wait_until(lambda: restarts(bridge), timeout=90), bridge.log_tail()
    # after three looks with no answer, not before
    assert time.monotonic() - frozen > 3
    # the line comes once `systemctl` returned, a moment after the fake noted the call (8/12: red once on the CI)
    assert wait_until(lambda: lines(bridge, RESTARTED), timeout=10), bridge.log_tail()
    said = lines(bridge, RESTARTED)
    assert len(said) == 1, said
    assert said[0]["agent"] == "vie" and "stopped answering" in said[0]["reason"] and said[0]["ok"] is True, said
    assert looks_inside(bridge), "a look into its container right before"
    # never anything of its page in the bridge's log
    assert "Secret title" not in bridge.log_path.read_text(errors="replace")
    # nobody was working with it: nothing to tell an agent
    assert not (folder / "restarted").exists()
    # still frozen (the fake restart changed nothing): not restarted again within the quarter of an hour (15 s here)
    time.sleep(8)
    assert len(restarts(bridge)) == 1


def test_a_browser_in_use_or_held_is_left_alone(bridges, fakes, chromium):
    browser = chromium()
    bridge, folder = watched_bridge(bridges, fakes, browser)
    # a call runs (bip-browser-mcp marks it): frozen, but never restarted meanwhile
    stop = threading.Event()
    keep_touching(folder / "acted", stop)
    browser.freeze()
    time.sleep(12)
    assert restarts(bridge) == [], bridge.log_tail()
    stop.set()
    # the person holds it (« Prendre la main »): the same
    (folder / "hold.token").write_text("ab12cd34")
    time.sleep(1)
    os.utime(folder / "acted", (time.time() - 600, time.time() - 600))
    time.sleep(10)
    assert restarts(bridge) == [] and looks_inside(bridge) == [], bridge.log_tail()
    # a call its container still counts (the gates' counts, looked at right before): the same
    bridge.commands.rule("podman", ["exec", "bipagents-browser-vie", "sh", "-c"], exit=4)
    (folder / "hold.token").unlink()
    assert wait_until(lambda: len(looks_inside(bridge)) >= 2, timeout=20), bridge.log_tail()
    assert restarts(bridge) == [], bridge.log_tail()
    # nothing going on any more: restarted
    bridge.commands.clear_rules()
    bridge.commands.rule("podman", ["inspect", "--format", "{{.State.Pid}}", "bipagents-browser-vie"],
                         stdout=f"{browser.pid}\n")
    assert wait_until(lambda: restarts(bridge), timeout=20), bridge.log_tail()


def test_the_persons_hold_from_the_app_keeps_the_watchdog_away(bridges, fakes, chromium):
    browser = chromium()
    bridge, folder = watched_bridge(bridges, fakes, browser)
    taken = bridge.post("/v1/agents/vie/desktop/control", headers=AUTH, json={"take": True})
    assert taken.status_code == 200 and taken.json()["you_hold"] is True, taken.text
    browser.freeze()
    time.sleep(12)
    assert restarts(bridge) == [], bridge.log_tail()
    browser.thaw()
    given = bridge.post("/v1/agents/vie/desktop/control", headers=AUTH, json={"take": False})
    assert given.status_code == 200, given.text
    browser.freeze()
    assert wait_until(lambda: restarts(bridge), timeout=40), bridge.log_tail()


def test_a_page_burning_cpu_is_restarted_only_after_its_minutes(bridges, fakes, chromium, site):
    browser = chromium("/burn.html")
    bridge, folder = watched_bridge(bridges, fakes, browser)
    burning = time.monotonic()
    time.sleep(6)
    assert restarts(bridge) == [], bridge.log_tail()   # it answers, and its ten minutes (seconds here) are not over
    assert wait_until(lambda: restarts(bridge), timeout=30), bridge.log_tail()
    assert time.monotonic() - burning >= 10
    assert wait_until(lambda: lines(bridge, RESTARTED), timeout=10), bridge.log_tail()
    said = lines(bridge, RESTARTED)
    assert len(said) == 1 and "% CPU for 10 minutes with nothing going on" in said[0]["reason"], said
    assert "stopped answering" not in said[0]["reason"]


def test_a_page_burning_cpu_while_the_agent_works_with_it_is_left_alone(bridges, fakes, chromium):
    browser = chromium("/burn.html")
    bridge, folder = watched_bridge(bridges, fakes, browser)
    stop = threading.Event()
    keep_touching(folder / "acted", stop)
    try:
        time.sleep(16)
        assert restarts(bridge) == [], bridge.log_tail()
    finally:
        stop.set()


def test_the_agent_working_with_it_is_told_with_its_next_browser_answer(bridges, fakes, chromium):
    browser = chromium()
    bridge = bridges.new()
    folder = bridge.data / "browsers" / "wellness"
    folder.mkdir(parents=True)
    (folder / "ports.json").write_text(json.dumps({"cdp": browser.port, "vnc": free_port()}))
    bridge.env_extra["BIP_TEST_BROWSER_WATCH_SECONDS"] = "1"
    bridge.start()
    # a turn of Wellness that browses, followed by the bridge, still going on
    gate = threading.Event()
    fakes.hermes.add_session("api_w", [{"role": "user", "content": "Cherche le train de demain"}], title="Train")
    fakes.hermes.runs["run_w"] = [sse("tool.started", run_id="run_w", tool="mcp_stealth_navigate", preview="x"), gate,
                                  sse("run.completed", run_id="run_w", output="Voilà.")]
    try:
        assert bridge.post("/v1/watch", headers=AUTH,
                           json={"agent": "wellness", "run_id": "run_w", "session_id": "api_w"}).status_code == 200
        assert wait_until(lambda: fakes.hermes.seen("/v1/runs/run_w/events"), timeout=10)
        time.sleep(0.5)
        browser.freeze()
        assert wait_until(lambda: restarts(bridge, "wellness"), timeout=40), bridge.log_tail()
        # kept for its next browser answer (bip-browser-mcp says it, once: tests/browsers-places_browser_mcp.rs)
        assert wait_until(lambda: (folder / "restarted").exists(), timeout=5)
        mark = json.loads((folder / "restarted").read_text())
        assert mark["reason"] == "silent" and abs(mark["at"] - time.time()) < 60, mark
        assert oct((folder / "restarted").stat().st_mode & 0o777) == "0o600"
    finally:
        gate.set()


@pytest.mark.slow
def test_three_restarts_that_do_not_help_and_it_is_left_alone_which_the_log_says(bridges, fakes, chromium):
    browser = chromium()
    bridge, folder = watched_bridge(bridges, fakes, browser)
    browser.freeze()
    # the fake restart changes nothing: needed again at each quarter of an hour (15 s here)
    assert wait_until(lambda: len(restarts(bridge)) == 3, timeout=90), bridge.log_tail()
    assert wait_until(lambda: lines(bridge, GAVE_UP), timeout=40), bridge.log_tail()
    time.sleep(20)
    assert len(restarts(bridge)) == 3
    assert len(lines(bridge, GAVE_UP)) == 1
