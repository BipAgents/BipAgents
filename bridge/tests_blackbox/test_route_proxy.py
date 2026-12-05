"""bbkit/route_proxy.py, the real-condition journeys' proxy (serve_journeys_routes.py, docs/release-journeys.md
« Conditions réelles »), on its own: no bridge. A tailnet that is up, down (reset at once) or a black hole (never
answers, what it swallowed kept); a delay on every answer, never on TLS's own handshake; a change reaching the
connections already open; the control port the phones' tests call."""
import http.server
import socket
import ssl
import sys
import threading
import time

import httpx
import pytest

from bbkit.imap import _self_signed
from bbkit.route_proxy import RouteProxy
from bbkit.servers import free_port

# Timings are what this file reads: alone, after the parallel pass (scripts/blackbox-parallel.sh), never beside 12 workers
# at the load's peak (05/12 review: not in durations.json, it ran first); its upper bounds keep room for a loaded machine
# and still tell one delay from two (1.5 s each: an answer delayed twice, or the TLS handshake delayed too, takes 3 s)
pytestmark = pytest.mark.serial
ONE_DELAY_MAX = 2.9   # one 1.5-s delay plus the machine's own time, below two delays (3 s)


class _Hello(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        body = b'{"ok": true}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def _serve(tls: bool):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", free_port()), _Hello)
    if tls:
        server.socket = _self_signed().wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


@pytest.fixture()
def proxy():
    plain, secure = _serve(False), _serve(True)
    p = RouteProxy().start()
    p.tailnet_target = ("127.0.0.1", plain.server_address[1])
    p.door_target = ("127.0.0.1", secure.server_address[1])   # (the bridge's door is on 127.0.0.2: Linux only)
    yield p
    p.stop()
    plain.shutdown()
    secure.shutdown()


def _timed(client, url):
    t0 = time.monotonic()
    resp = client.get(url)
    return resp, time.monotonic() - t0


def test_up_down_and_blackhole(proxy):
    with httpx.Client(timeout=5) as client:
        assert client.get(f"{proxy.tailnet_url}/v1/status").json() == {"ok": True}
    proxy.set(tailnet="down")
    t0 = time.monotonic()
    with pytest.raises(httpx.TransportError):
        httpx.get(f"{proxy.tailnet_url}/v1/agents", timeout=5)
    assert time.monotonic() - t0 < 3, "« down » must fail at once, as a name not found (never its 5-s timeout)"
    proxy.set(tailnet="blackhole")   # no connection ever made (Linux: the SYN dropped): the connect times out
    t0 = time.monotonic()
    with pytest.raises(httpx.ConnectTimeout if sys.platform.startswith("linux") else httpx.TimeoutException):
        httpx.get(f"http://127.0.0.1:{proxy.tailnet_port}/v1/agents", timeout=1.5)
    assert time.monotonic() - t0 >= 1.4
    proxy.set(tailnet="hang")   # accepted, never answered: what it was asked is kept
    t0 = time.monotonic()
    with pytest.raises(httpx.ReadTimeout):
        httpx.get(f"{proxy.tailnet_url}/v1/notebook/summary", timeout=1.5)
    assert time.monotonic() - t0 >= 1.4
    assert any("held GET /v1/notebook/summary" in p for p in proxy.state()["tailnet_paths"])
    counts = proxy.state()["counts"]
    assert counts["tailnet_reset"] >= 1 and counts["tailnet_held"] == 1
    proxy.set(tailnet="blackhole")
    proxy.set(tailnet="up")   # the port answers again
    assert httpx.get(f"{proxy.tailnet_url}/v1/status", timeout=5).json() == {"ok": True}
    # the door, meanwhile, answers (its certificate is its own: the apps pin it)
    assert httpx.get(f"{proxy.door_url}/v1/status", verify=False, timeout=5).json() == {"ok": True}


def test_a_change_reaches_the_connections_already_open(proxy):
    with httpx.Client(timeout=3) as client:
        assert client.get(f"{proxy.tailnet_url}/a").status_code == 200   # a kept-alive connection now
        proxy.set(tailnet="down")
        with pytest.raises(httpx.TransportError):
            client.get(f"{proxy.tailnet_url}/b")
    with httpx.Client(timeout=1.5) as client:
        proxy.set(tailnet="up")
        assert client.get(f"{proxy.tailnet_url}/c").status_code == 200
        proxy.set(tailnet="blackhole")   # an open connection freezes: nothing comes back
        with pytest.raises(httpx.TransportError):
            client.get(f"{proxy.tailnet_url}/d")


def test_the_delay_is_per_answer_never_on_the_handshake(proxy):
    proxy.set(delay=1.5)
    with httpx.Client(timeout=10) as client:
        _, first = _timed(client, f"{proxy.tailnet_url}/x")
        _, second = _timed(client, f"{proxy.tailnet_url}/y")
    assert 1.4 <= first < ONE_DELAY_MAX and 1.4 <= second < ONE_DELAY_MAX, (first, second)
    with httpx.Client(timeout=10, verify=False) as client:
        _, first = _timed(client, f"{proxy.door_url}/x")    # a new TLS connection: the handshake not delayed
        _, second = _timed(client, f"{proxy.door_url}/y")   # the same connection
    assert 1.4 <= first < ONE_DELAY_MAX and 1.4 <= second < ONE_DELAY_MAX, (first, second)
    proxy.set(delay=0)
    with httpx.Client(timeout=10, verify=False) as client:
        _, quick = _timed(client, f"{proxy.door_url}/z")
    assert quick < 1.4, quick   # (below the 1.5-s delay: none)


def test_the_control_port(proxy):
    state = httpx.get(f"{proxy.control_url}/route?tailnet=blackhole&delay=3&reset=1", timeout=5).json()
    assert state["tailnet"] == "blackhole" and state["delay"] == 3 and state["counts"]["tailnet"] == 0
    assert httpx.get(f"{proxy.control_url}/route?tailnet=sideways", timeout=5).status_code == 400
    assert httpx.get(f"{proxy.control_url}/route", timeout=5).json()["tailnet"] == "blackhole"
    with socket.create_connection(("127.0.0.1", proxy.control_port), timeout=5) as raw:   # one line, as curl sends it
        raw.sendall(b"GET /route?tailnet=up&delay=0 HTTP/1.1\r\nHost: x\r\n\r\n")
        assert b'"tailnet": "up"' in raw.recv(4096)


def test_the_tailnet_in_https_as_tailscale_serve_ends_it(tmp_path):
    from bbkit.route_proxy import tailnet_certificate
    plain = _serve(False)
    context, ca = tailnet_certificate(tmp_path)
    (tmp_path / "ca.pem").write_text(ca)
    p = RouteProxy(tailnet_tls=context).start()
    p.tailnet_target = ("127.0.0.1", plain.server_address[1])
    try:
        assert p.tailnet_url.startswith("https://localhost:")
        trust = ssl.create_default_context(cafile=str(tmp_path / "ca.pem"))   # the CA the phone is given
        with httpx.Client(verify=trust, timeout=5) as client:
            assert client.get(f"{p.tailnet_url}/v1/status").json() == {"ok": True}
            p.set(delay=1.5)
            _, took = _timed(client, f"{p.tailnet_url}/v1/agents")
            assert 1.4 <= took < ONE_DELAY_MAX, took
        p.set(tailnet="down", delay=0)
        t0 = time.monotonic()
        with pytest.raises(httpx.TransportError):
            httpx.get(f"{p.tailnet_url}/v1/agents", verify=trust, timeout=5)
        assert time.monotonic() - t0 < 3   # (never its 5-s timeout)
        p.set(tailnet="hang")   # its HTTPS answered, the request swallowed: what was asked is kept
        with pytest.raises(httpx.ReadTimeout):
            httpx.get(f"{p.tailnet_url}/v1/notifications/unread", verify=trust, timeout=1.5)
        assert any("held GET /v1/notifications/unread" in x for x in p.state()["tailnet_paths"])
    finally:
        p.stop()
        plain.shutdown()

