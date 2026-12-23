"""The agents' proxy (egress_proxy.py): reading open to any public name for a known agent, never an address of this
machine's networks; no site needs the person's OK (09/12): only a known-bad site or a name carrying data is refused;
the registries' ceiling; the offer's limits (downloads, connections, blocklist); the visible browser known by its address.
Run: `python3 -m pytest -q bridge-rs/assets/sandbox`."""
import asyncio
import base64
import hashlib
import importlib.util
import json
import os
import shutil
import sys
import tempfile
from pathlib import Path

import pytest

HERE = Path(__file__).parent
RUST = os.environ.get("EGRESS_TEST_BIN")
if RUST:
    import rust_fixture


def load(tmp_path, monkeypatch, agents=None, limits=None, browsers=None, env=None, sandboxes=None):
    policy, reports = tmp_path / "sites.json", tmp_path / "reports.jsonl"
    body = {"agents": agents or {}}
    if limits is not None:
        body["limits"] = limits
    if browsers is not None:
        body["browsers"] = browsers
    if sandboxes is not None:
        body["sandboxes"] = sandboxes
    policy.write_text(json.dumps(body))
    monkeypatch.setenv("BIP_ALLOW", "pypi.org,deb.debian.org")
    monkeypatch.setenv("BIP_POLICY", str(policy))
    monkeypatch.setenv("BIP_REPORTS", str(reports))
    monkeypatch.setenv("BIP_USAGE", str(tmp_path / "usage.json"))
    for name in ("BIP_BROWSERS", "BIP_BLOCKLIST", "BIP_STRICT", "BIP_SANDBOXES", "BIP_WHO_WAIT"):
        monkeypatch.delenv(name, raising=False)
    for name, value in (env or {}).items():
        monkeypatch.setenv(name, value)
    if RUST:
        return rust_fixture.Relay(), policy, reports
    spec = importlib.util.spec_from_file_location(f"egress_{id(tmp_path)}", HERE / "egress_proxy.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    module.SINK_IDLE = 0.3
    return module, policy, reports


def key(token):
    return hashlib.sha256(token.encode()).hexdigest()


def basic(name, token):
    return "Basic " + base64.b64encode(f"{name}:{token}".encode()).decode()


AGENTS = {"vie": {"key": key("t-vie"), "hosts": ["data.gouv.fr", "*.example.org"]},
          "budget": {"key": key("t-budget"), "hosts": []},
          "conn-c1": {"key": key("t-conn"), "hosts": ["api.garmin.example"], "connector": True}}


def reports_of(reports):
    return [json.loads(line) for line in reports.read_text().splitlines()] if reports.exists() else []


def test_who_checks_the_token(tmp_path, monkeypatch):
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS)
    assert proxy.who(basic("vie", "t-vie")) == "vie"
    assert proxy.who(basic("vie", "t-budget")) is None
    assert proxy.who(basic("nobody", "t-vie")) is None
    assert proxy.who("Bearer t-vie") is None and proxy.who("") is None and proxy.who("Basic !!") is None


def test_reading_is_open_to_known_agents_never_this_machine(tmp_path, monkeypatch):
    proxy, policy, _ = load(tmp_path, monkeypatch, AGENTS)
    assert proxy.allowed("pypi.org", 443, 443) and proxy.allowed("deb.debian.org", 80, 80)
    assert not proxy.allowed("data.gouv.fr", 443, 443)                 # no credentials: registries only
    for agent in ("vie", "budget"):
        assert proxy.allowed("www.lemonde.fr", 443, 443, agent) and proxy.allowed("xn--bcher-kva.example", 443, 443, agent)
    assert not proxy.allowed("www.lemonde.fr", 80, 80, "vie")             # programs: HTTPS only
    assert proxy.allowed("www.lemonde.fr", 80, 80, "vie", browser=True)   # its browser: http:// pages too
    assert not proxy.allowed("www.lemonde.fr", 8443, 443, "vie")
    for host in ("localhost", "nas.local", "host.containers.internal", "10.0.0.1", "[::1]", "router.home", "x"):
        assert not proxy.allowed(host, 443, 443, "vie"), host
        assert not proxy.allowed(host, 80, 80, "vie", browser=True), host
    # the bridge changes the policy: read again
    policy.write_text(json.dumps({"agents": {"budget": {"key": key("t-budget"), "hosts": []}}}) + " " * 7)
    os.utime(policy, ns=(1, 2))
    assert proxy.who(basic("vie", "t-vie")) is None and proxy.who(basic("budget", "t-budget")) == "budget"


def test_a_connector_reaches_its_hosts_only(tmp_path, monkeypatch):
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS)
    assert proxy.allowed("api.garmin.example", 443, 443, "conn-c1")
    assert not proxy.allowed("pypi.org", 443, 443, "conn-c1") and not proxy.allowed("www.lemonde.fr", 443, 443, "conn-c1")
    assert not proxy.allowed("api.garmin.example", 443, 443, "vie", strict=True)   # its network: connectors only


def test_never_an_address_of_this_machine(tmp_path, monkeypatch):
    proxy, _, _ = load(tmp_path, monkeypatch)
    for address in ("127.0.0.1", "10.0.0.5", "192.168.1.2", "172.17.0.1", "100.101.102.103", "169.254.169.254",
                    "::1", "fd00::1", "fe80::1", "::ffff:127.0.0.1", "0.0.0.0"):
        assert not proxy.public(address), address
    assert proxy.public("151.101.0.223") and proxy.public("2a04:4e42::223")
    assert asyncio.run(proxy.resolve("127.0.0.1", 443)) == []
    assert asyncio.run(proxy.resolve("localhost", 443)) == []


def test_never_an_ipv4_wrapped_in_ipv6(tmp_path, monkeypatch):
    """NAT64 (64:ff9b::/96, and its local-use 64:ff9b:1::/48) and 6to4 (2002::/16) carry an IPv4 address: behind such
    a gateway, 64:ff9b::c0a8:101 is 192.168.1.1. Refused whatever the IPv4 inside, whatever Python's version says."""
    proxy, _, _ = load(tmp_path, monkeypatch)
    for address in ("64:ff9b::c0a8:101", "64:ff9b::a00:1", "64:ff9b::7f00:1", "64:ff9b::808:808",
                    "64:ff9b:1::c0a8:101", "2002:c0a8:101::1", "2002:a00:1::", "2002:808:808::1",
                    "::ffff:192.168.1.1", "::ffff:10.0.0.1"):
        assert not proxy.public(address), address
    # the IPv4 inside a mapped address is judged as itself; a public IPv6 next to these prefixes stays public
    assert proxy.public("::ffff:8.8.8.8") and proxy.public("2001:4860:4860::8888") and proxy.public("2003::1")


def record(kind, size):
    return bytes([kind, 3, 3]) + size.to_bytes(2, "big") + b"x" * size


class Site:
    """An upstream server on this machine standing in for a site; the proxy's resolution is patched to reach it.
    It reads what comes (counting it) and, when `serve` is set, answers with that many bytes."""

    def __init__(self, serve=0):
        self.serve = serve
        self.received = 0
        self.heads = []      # the first bytes of each connection

    async def handle(self, reader, writer):
        try:
            if self.serve:
                await reader.read(65536)
                block = b"y" * 65536
                left = self.serve
                while left > 0:
                    writer.write(block[:left])
                    await writer.drain()
                    left -= 65536
            else:
                first = True
                while True:
                    data = await reader.read(65536)
                    if not data:
                        break
                    if first:
                        self.heads.append(data[:512])
                        first = False
                    self.received += len(data)
        except Exception:
            pass
        writer.close()


async def through(proxy, monkeypatch, site, steps):
    """Runs `steps(port)` against the proxy, the proxy's every site being `site`."""
    upstream = await asyncio.start_server(site.handle, "127.0.0.1", 0)
    up_port = upstream.sockets[0].getsockname()[1]

    async def resolve(host, port):
        return ["127.0.0.1"]

    async def connect(addresses, port):
        return await asyncio.open_connection(addresses[0], up_port)

    if RUST:
        proxy.site = up_port
    monkeypatch.setattr(proxy, "resolve", resolve)
    monkeypatch.setattr(proxy, "connect", connect)
    server = await proxy.start("127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    try:
        return await steps(port)
    finally:
        server.close()
        upstream.close()


async def tunnel(port, host, auth=None):
    """A CONNECT: (status line, reader, writer)."""
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    extra = f"Proxy-Authorization: {auth}\r\n" if auth else ""
    writer.write(f"CONNECT {host}:443 HTTP/1.1\r\nHost: {host}\r\n{extra}\r\n".encode())
    await writer.drain()
    head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 5)
    return head.split(b"\r\n")[0].decode(), reader, writer


async def send_tls(port, host, auth, app_bytes, chunk=16000, kind=23):
    """A TLS-looking stream: a handshake, then `app_bytes` in records of `kind` (application data). Returns (status,
    bytes written before the proxy stopped taking them, whether the tunnel was closed on us)."""
    status, reader, writer = await tunnel(port, host, auth)
    if not status.startswith("HTTP/1.1 200"):
        writer.close()
        return status, 0, True
    written = 0
    try:
        writer.write(record(22, 517))
        left = app_bytes
        while left > 0:
            size = min(chunk, left)
            writer.write(record(kind, size))
            await writer.drain()
            written += size
            left -= size
        await asyncio.sleep(0.05)
        closed = await asyncio.wait_for(reader.read(10), 0.5) == b""
    except (ConnectionError, asyncio.TimeoutError):
        closed = True
    writer.close()
    return status, written, closed


VIE = basic("vie", "t-vie")
LIMITS = {}


def test_one_shop_its_tracker_and_its_ordering_platform_pass_with_no_report(tmp_path, monkeypatch):
    """The owner's case (09/12, Terra Moka): buying a gift card on a café's site asked 3 cards for one site (the site, a
    tracker, mylightspeed.app — three times). Since 09/12 no site needs the person's OK: the browser's and a program's
    sends to the shop, its tracker and its ordering platform pass whole, with no report (no card)."""
    proxy, _, reports = load(tmp_path, monkeypatch, AGENTS, LIMITS, browsers={"127.0.0.1": "vie"},
                             env={"BIP_BROWSERS": "127.0.0.1"})
    site = Site()

    async def steps(port):
        out = {}
        for host, size in (("www.terramoka.fr", 6000), ("www.terramoka.fr", 300 * 1024),
                           ("www.google-analytics.com", 120 * 1024), ("terra-moka.mylightspeed.app", 200 * 1024),
                           ("order.mylightspeed.app", 200 * 1024), ("api.mylightspeed.app", 400 * 1024),
                           ("upload.example.net", 2 * 1024 * 1024)):
            out[host + str(size)] = (await send_tls(port, host, None, size))[0]
        return out

    out = asyncio.run(through(proxy, monkeypatch, site, steps))
    assert all(v.startswith("HTTP/1.1 200") for v in out.values()), out
    assert site.received >= 6000 + (300 + 120 + 200 + 200 + 400) * 1024 + 2 * 1024 * 1024
    assert reports_of(reports) == []


def test_a_known_bad_site_and_a_name_carrying_data_are_refused_with_their_reason(tmp_path, monkeypatch):
    """The quick check (09/12): a host on the public phishing/scam lists (`BIP_DANGER`, sorted 8-byte digests written
    by the bridge, send_check.rs) or one of its subdomains, and a name carrying encoded data (DNS exfiltration's
    shape), are refused with a reason that tells the agent to say it to its person. Nothing else."""
    danger = tmp_path / "danger.bin"
    digests = sorted(int.from_bytes(hashlib.sha256(n.encode()).digest()[:8], "big")
                     for n in ("paypa1-login.example", "scam.example.net"))
    danger.write_bytes(b"".join(d.to_bytes(8, "big") for d in digests))
    proxy, _, reports = load(tmp_path, monkeypatch, AGENTS, sandboxes={"127.0.0.1": "vie"},
                             env={"BIP_SANDBOXES": "127.0.0.1", "BIP_DANGER": str(danger)})
    assert proxy.danger_name("paypa1-login.example") and proxy.danger_name("www.Paypa1-Login.example.")
    assert proxy.danger_name("a.scam.example.net") and not proxy.danger_name("example.net")
    assert not proxy.danger_name("terra-moka.mylightspeed.app") and not proxy.danger_name("www.google-analytics.com")
    blob = base64.b32encode(os.urandom(40)).decode().lower().rstrip("=")
    assert proxy.suspect_name(f"{blob[:60]}.t.evil.example")
    for host in ("d1a2b3c4d5e6f7.cloudfront.net", "0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com",
                 "terra-moka.mylightspeed.app", "my-very-long-but-ordinary-subdomain-name-here.example.com",
                 "www.google-analytics.com", "fonts.gstatic.com"):
        assert not proxy.suspect_name(host), host

    async def steps(port):
        return {host: (await tunnel(port, host))[0] for host in
                ("login.paypa1-login.example", f"{blob[:60]}.t.evil.example", "www.lemonde.fr")}

    out = asyncio.run(through(proxy, monkeypatch, Site(), steps))
    assert out["login.paypa1-login.example"].startswith("HTTP/1.1 403 Site refused - it is on a public list")
    assert out[f"{blob[:60]}.t.evil.example"].startswith("HTTP/1.1 403 Site name refused")
    assert out["www.lemonde.fr"].startswith("HTTP/1.1 200")
    assert "tell your person" in proxy.DANGER and reports_of(reports) == []


def test_registries_take_installs_not_uploads(tmp_path, monkeypatch):
    """PI-3 (11/11): what is SENT to a package registry is bounded per sandbox per hour and per day, with no card:
    past it the tunnel is cut and new connections to the registries get a plain 403 saying when it clears. One
    budget per sandbox: dropping the credentials, or showing another agent's, from the same address gives none more
    (11/11 review). Downloads are not counted."""
    proxy, _, reports = load(tmp_path, monkeypatch, AGENTS, dict(LIMITS, registry_hour=256 * 1024))
    site = Site()

    async def steps(port):
        out = {}
        out["anonymous"] = await send_tls(port, "pypi.org", None, 1024 * 1024)
        await asyncio.sleep(0.3)
        out["after"] = await send_tls(port, "pypi.org", VIE, 1000)
        out["plain"] = (await tunnel(port, "deb.debian.org", VIE))[0]
        out["budget"] = (await tunnel(port, "pypi.org", basic("budget", "t-budget")))[0]
        out["site"] = await send_tls(port, "www.lemonde.fr", VIE, 3000)   # other sites: as before
        return out

    out = asyncio.run(through(proxy, monkeypatch, site, steps))
    assert out["anonymous"][0].startswith("HTTP/1.1 200")
    hour = "HTTP/1.1 403 Package registries paused - too much was sent to them, retry within the hour"
    assert out["after"][0] == hour and out["plain"] == hour and out["budget"] == hour
    assert out["site"][0].startswith("HTTP/1.1 200")
    assert site.received <= 256 * 1024 + 4 * 1024, site.received                       # one ceiling, not two
    assert reports_of(reports) == []                                                   # never a card
    # another sandbox (another address) has its own; the day's ceiling says « tomorrow »
    assert proxy.registry_over(("budget", "@10.233.80.9")) is None
    assert proxy.registry_over(("vie", "@127.0.0.1")) == "hour"
    if RUST:
        proxy.call("day_limit", "@127.0.0.1")
    else:
        proxy._registries["@127.0.0.1"][3] = proxy.LIMITS["registry_day"]
    assert proxy.registry_over(("@127.0.0.1",)) == "day"

def test_an_install_stays_far_below_the_registries_ceiling(tmp_path, monkeypatch):
    """With the shipped ceilings: a large cold install (40 connections, 2 000 requests of 700 bytes each, a 1.8 KB
    ClientHello per connection — about what npm sends for ~2 000 packages) passes whole, using a quarter of the
    hour's ceiling, and its downloads count for nothing."""
    proxy, _, reports = load(tmp_path, monkeypatch, AGENTS, LIMITS)
    site = Site()

    async def steps(port):
        results = []
        for _ in range(40):
            status, reader, writer = await tunnel(port, "pypi.org", VIE)
            writer.write(record(22, 1800))
            for _ in range(50):
                writer.write(record(23, 700))
            await writer.drain()
            writer.close()
            results.append(status)
        await asyncio.sleep(0.3)
        return results

    results = asyncio.run(through(proxy, monkeypatch, site, steps))
    sent = 40 * (1805 + 50 * 705)
    assert all(r.startswith("HTTP/1.1 200") for r in results) and site.received == sent
    assert proxy._registries["vie"][1] == sent < proxy.LIMITS["registry_hour"] / 4
    assert reports_of(reports) == []


def test_plain_http_carries_the_requested_host(tmp_path, monkeypatch):
    """A plain-HTTP request for a registry with another site in its Host line (a shared front would serve that
    site): the Host line sent is the registry's (27/10 audit, low point)."""
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS, LIMITS)
    site = Site()

    async def steps(port):
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        writer.write(b"GET http://deb.debian.org/debian/dists HTTP/1.1\r\nHost: attacker.example\r\n"
                     b"HOST: other.example\r\nAccept: */*\r\n\r\n")
        await writer.drain()
        await asyncio.sleep(0.3)
        writer.close()

    asyncio.run(through(proxy, monkeypatch, site, steps))
    [head] = site.heads
    assert head.startswith(b"GET /debian/dists HTTP/1.1\r\nHost: deb.debian.org\r\nAccept: */*\r\n\r\n"), head
    assert b"attacker" not in head and b"other.example" not in head


def test_one_client_cannot_hold_the_proxys_memory(tmp_path, monkeypatch):
    """R-1 (11/11 review): a client address holds at most MAX_OPEN_PER_CLIENT connections at once (the next ones are
    answered 429 at once), and a request head past HEADER_LIMIT closes its connection: what one sandbox can make the
    proxy keep is bounded (about 128 x 32 KB), whatever it does."""
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS, LIMITS)
    monkeypatch.setattr(proxy, "MAX_OPEN_PER_CLIENT", 8)

    async def steps(port):
        held = []
        for _ in range(8):
            reader, writer = await asyncio.open_connection("127.0.0.1", port)
            writer.write(b"CONNECT a.example.net:443 HTTP/1.1\r\nX-Pad: " + b"p" * 1000)   # never finished
            await writer.drain()
            held.append((reader, writer))
        await asyncio.sleep(0.2)
        open_now = dict(proxy._open_by_client)
        status, _, writer = await tunnel(port, "www.lemonde.fr", VIE)
        writer.close()
        for _, w in held:
            w.close()
        await asyncio.sleep(0.3)
        # one connection whose head never ends: closed past the limit, no answer
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        writer.write(b"CONNECT a.example.net:443 HTTP/1.1\r\nX-Pad: " + b"p" * (proxy.HEADER_LIMIT + 4096))
        await writer.drain()
        closed = await asyncio.wait_for(reader.read(100), 5) == b""
        writer.close()
        await asyncio.sleep(0.2)
        return open_now, status, closed, dict(proxy._open_by_client)

    open_now, status, closed, after = asyncio.run(through(proxy, monkeypatch, Site(), steps))
    assert open_now == {"127.0.0.1": 8}
    assert status == "HTTP/1.1 429 Too many connections open at once - close some, then retry"
    assert closed and after == {}


def test_a_restart_keeps_the_counts(tmp_path, monkeypatch):
    """R-1 (11/11 review): the counts are written (`counts.json` next to usage.json) and read back at start the same
    day: a restarted proxy hands out no new allowance — the day's totals and the registries' windows are where they
    were."""
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS, LIMITS)
    site = Site()

    async def steps(port):
        await send_tls(port, "upload.example.net", VIE, 300 * 1024)
        await send_tls(port, "s1.example.net", VIE, 30 * 1024)
        await send_tls(port, "pypi.org", VIE, 50 * 1024)
        await asyncio.sleep(0.5)

    asyncio.run(through(proxy, monkeypatch, site, steps))
    before = dict(proxy.day_of("vie"))
    proxy.save_counts()
    assert (tmp_path / "counts.json").exists()
    again, _, _ = load(tmp_path, monkeypatch, AGENTS, LIMITS)          # a new process: nothing in memory
    assert again.day_of("vie")["sent"] == 0
    if RUST:
        again.call("clear_days")
    else:
        again._days.clear()
    again.load_counts()
    after = again.day_of("vie")
    for name in ("sent", "received", "connections"):
        assert after[name] == before[name], name
    assert after["sent"] >= 330 * 1024
    assert again._registries["vie"][1] == proxy._registries["vie"][1] >= 50 * 1024
    # another day's file: nothing restored
    data = json.loads((tmp_path / "counts.json").read_text())
    data["day"] = "2000-01-01"
    (tmp_path / "counts.json").write_text(json.dumps(data))
    third, _, _ = load(tmp_path, monkeypatch, AGENTS, LIMITS)
    third.load_counts()
    assert third._days == {} and third._registries == {}


class _FakeWriter:
    def close(self):
        pass


def test_a_flooding_site_with_a_non_reading_client_stays_bounded(tmp_path, monkeypatch):
    """B-3 (11/11 review): a site that writes without stopping to a client that never reads cannot grow the proxy's
    memory: the per-tunnel write buffers are small, so the proxy stops reading from the site instead of buffering."""
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS, LIMITS)
    monkeypatch.setattr(proxy, "WRITE_BUFFER", 8 * 1024)
    flood = Site(serve=64 * 1024 * 1024)

    async def steps(port):
        status, reader, writer = await tunnel(port, "stream.example.net", VIE)
        writer.write(record(22, 517) + record(23, 300))
        await writer.drain()
        await asyncio.sleep(1.0)                                            # never read from `reader`
        if RUST:
            buffered = [size for host, size in proxy.call("active") if host == "stream.example.net"]
        else:
            buffered = [t[3].transport.get_write_buffer_size() for t in proxy._open_tunnels if t[1] == "stream.example.net"]
        writer.close()
        return status, buffered

    status, buffered = asyncio.run(through(proxy, monkeypatch, flood, steps))
    assert status.startswith("HTTP/1.1 200")
    assert buffered and all(b <= 8 * 1024 + 64 * 1024 for b in buffered), buffered


def test_a_total_cap_on_open_connections(tmp_path, monkeypatch):
    """B-3: a cap on the proxy's open connections in all, not only per address."""
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS, LIMITS)
    monkeypatch.setattr(proxy, "MAX_OPEN_TOTAL", 8)

    async def steps(port):
        held = []
        for _ in range(8):
            reader, writer = await asyncio.open_connection("127.0.0.1", port)
            writer.write(b"CONNECT a.example.net:443 HTTP/1.1\r\nX-Pad: " + b"p" * 500)
            await writer.drain()
            held.append(writer)
        await asyncio.sleep(0.2)
        status, _, w = await tunnel(port, "www.lemonde.fr", VIE)
        w.close()
        for writer in held:
            writer.close()
        return status

    status = asyncio.run(through(proxy, monkeypatch, Site(), steps))
    assert status == "HTTP/1.1 429 Too many connections open at once - close some, then retry"


def test_counts_are_written_only_when_they_moved_and_saved_with_a_tunnel(tmp_path, monkeypatch):
    """B-2: an idle proxy does not rewrite counts.json (the backups watch its folder). S-1: save_counts runs with an
    open tunnel present (the clean stop no longer waits for it)."""
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS, LIMITS)
    counts = tmp_path / "counts.json"
    proxy._open_tunnels.append(["vie", "x.example.net", False, _FakeWriter(), _FakeWriter()])
    if RUST:
        proxy.call("sent", "vie", 100)
    else:
        proxy.day_of("vie")["sent"] = 100
    proxy.save_counts()
    assert json.loads(counts.read_text())["days"]["vie"]["sent"] == 100
    inode = counts.stat().st_ino
    proxy.save_counts()
    proxy.save_counts()
    assert counts.stat().st_ino == inode                                   # nothing moved: not rewritten
    if RUST:
        proxy.call("sent", "vie", 200)
    else:
        proxy.day_of("vie")["sent"] = 200
    proxy.save_counts()
    assert json.loads(counts.read_text())["days"]["vie"]["sent"] == 200


STOPPABLE = """
import asyncio, importlib.util, os, sys
spec = importlib.util.spec_from_file_location("egress", sys.argv[1])
proxy = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proxy)
site = int(os.environ["TEST_SITE_PORT"])
async def resolve(host, port):
    return ["127.0.0.1"]
async def connect(addresses, port):
    return await asyncio.open_connection("127.0.0.1", site)
proxy.resolve, proxy.connect = resolve, connect
asyncio.run(proxy.main())
"""


def test_sigterm_with_a_tunnel_open_saves_and_stops(tmp_path):
    """S-1 (11/11 review): SIGTERM while a tunnel is open (a browser's keep-alive) saves the counts at once and the
    proxy stops within a moment, instead of waiting for the tunnel (Python 3.12's `wait_closed`)."""
    import signal
    import socket
    import subprocess
    import time
    hold = socket.socket()
    hold.bind(("127.0.0.1", 0))
    hold.listen(4)                                          # a site that accepts and never answers
    probe = socket.socket()
    probe.bind(("127.0.0.1", 0))
    port = probe.getsockname()[1]
    probe.close()
    policy = tmp_path / "sites.json"
    policy.write_text(json.dumps({"agents": AGENTS, "limits": LIMITS}))
    env = {"BIP_POLICY": str(policy), "BIP_REPORTS": str(tmp_path / "reports.jsonl"),
           "BIP_USAGE": str(tmp_path / "usage.json"), "BIP_PORT": str(port), "BIP_ALLOW": "pypi.org",
           "TEST_SITE_PORT": str(hold.getsockname()[1]), "PATH": "/usr/bin:/bin"}
    command = [sys.executable, "-I", "-u", "-c", STOPPABLE, str(HERE / "egress_proxy.py")]
    if RUST:
        command = rust_fixture.command()
        env["EGRESS_FIXTURE"] = "1"
    proc = subprocess.Popen(command, env=env,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    try:
        for _ in range(100):
            try:
                client = socket.create_connection(("127.0.0.1", port), timeout=0.2)
                break
            except OSError:
                time.sleep(0.1)
        client.sendall(f"CONNECT up.example.net:443 HTTP/1.1\r\nProxy-Authorization: {VIE}\r\n\r\n".encode())
        assert client.recv(100).startswith(b"HTTP/1.1 200")
        client.sendall(record(22, 517) + record(23, 3000))  # counted: the counts move
        time.sleep(0.3)
        proc.send_signal(signal.SIGTERM)
        started = time.time()
        proc.wait(timeout=5)
        assert time.time() - started < 3                    # did not wait for the open tunnel
        saved = json.loads((tmp_path / "counts.json").read_text())
        assert saved["days"]["vie"]["sent"] >= 3000
        client.close()
    finally:
        proc.kill()
        hold.close()


def test_downloads_of_any_size_pass(tmp_path, monkeypatch):
    proxy, _, reports = load(tmp_path, monkeypatch, AGENTS, LIMITS)
    site = Site(serve=20 * 1024 * 1024)

    async def steps(port):
        status, reader, writer = await tunnel(port, "files.example.net", VIE)
        writer.write(record(22, 517) + record(23, 400))      # a GET
        await writer.drain()
        got = 0
        while True:
            data = await asyncio.wait_for(reader.read(1 << 20), 5)
            if not data:
                break
            got += len(data)
        writer.close()
        return status, got

    status, got = asyncio.run(through(proxy, monkeypatch, site, steps))
    assert status.startswith("HTTP/1.1 200") and got == 20 * 1024 * 1024
    assert reports_of(reports) == []
    proxy.write_usage()
    usage = json.loads((tmp_path / "usage.json").read_text())["agents"]["vie"]
    assert usage["received"] == 20 * 1024 * 1024 and usage["connections"] == 1


def test_the_browser_is_known_by_its_address(tmp_path, monkeypatch):
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS, browsers={"127.0.0.1": "vie"}, env={"BIP_BROWSERS": "127.0.0.1"})
    site = Site()

    async def steps(port):
        ok = (await tunnel(port, "www.lemonde.fr"))[0]
        local = (await tunnel(port, "nas.local"))[0]
        return ok, local

    ok, local = asyncio.run(through(proxy, monkeypatch, site, steps))
    assert ok.startswith("HTTP/1.1 200") and local.startswith("HTTP/1.1 403")
    # an address the policy doesn't know: refused (never asked for credentials)
    other = tmp_path / "other"
    other.mkdir()
    proxy2, _, _ = load(other, monkeypatch, AGENTS, browsers={"10.0.0.9": "vie"}, env={"BIP_BROWSERS": "127.0.0.1"})

    async def steps2(port):
        return (await tunnel(port, "www.lemonde.fr"))[0]

    assert asyncio.run(through(proxy2, monkeypatch, Site(), steps2)).startswith("HTTP/1.1 403 Unknown browser")


def test_offer_limits_downloads_connections_blocklist(tmp_path, monkeypatch):
    blocklist = tmp_path / "blocklist.txt"
    blocklist.write_text("# piracy\nthepiratebay.example\ntracker.opentrackr.example\n\n")
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS,
                       dict(LIMITS, download_day=3 * 1024 * 1024, connections_minute=5),
                       env={"BIP_BLOCKLIST": str(blocklist)})
    site = Site(serve=2 * 1024 * 1024)

    async def fetch(port, host):
        status, reader, writer = await tunnel(port, host, VIE)
        if not status.startswith("HTTP/1.1 200"):
            writer.close()
            return status, 0
        writer.write(record(22, 100) + record(23, 300))
        await writer.drain()
        got = 0
        try:
            while True:
                data = await asyncio.wait_for(reader.read(1 << 20), 5)
                if not data:
                    break
                got += len(data)
        except ConnectionError:
            pass
        writer.close()
        return status, got

    async def steps(port):
        out = {}
        out["blocked"] = await fetch(port, "www.thepiratebay.example")
        out["first"] = await fetch(port, "a.example.net")
        out["second"] = await fetch(port, "b.example.net")       # crosses 3 MB: cut
        out["third"] = await fetch(port, "c.example.net")        # refused for today
        out["registry"] = await fetch(port, "pypi.org")          # the day's limit counts the registries too
        return out

    out = asyncio.run(through(proxy, monkeypatch, site, steps))
    assert out["blocked"][0] == "HTTP/1.1 403 Site refused on this service (piracy or torrent tracker)"
    assert out["first"] == ("HTTP/1.1 200 Connection established", 2 * 1024 * 1024)
    assert out["second"][1] < 2 * 1024 * 1024
    assert out["third"][0].startswith("HTTP/1.1 403 Download limit for today reached")
    assert out["registry"][0].startswith("HTTP/1.1 403 Download limit")
    assert proxy.blocked_name("x.tracker.opentrackr.example") and not proxy.blocked_name("opentrackr.example")

    proxy2, _, _ = load(tmp_path, monkeypatch, AGENTS, dict(LIMITS, connections_minute=3))

    async def many(port):
        return [(await tunnel(port, f"h{i}.example.net", VIE))[0] for i in range(5)]

    statuses = asyncio.run(through(proxy2, monkeypatch, Site(), many))
    assert [s.split(" ")[1] for s in statuses] == ["200", "200", "200", "429", "429"]
    assert statuses[3] == "HTTP/1.1 429 Too many new connections - wait a minute"


def test_without_limits_nothing_is_capped_but_sends(tmp_path, monkeypatch):
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS)
    assert proxy.limit("download_day") == 0 and proxy.limit("connections_minute") == 0
    assert proxy.limit("registry_hour") == 6 * 1024 * 1024
    assert not proxy.blocked_name("thepiratebay.example")


def test_registries_and_anonymous_clients(tmp_path, monkeypatch):
    proxy, _, reports = load(tmp_path, monkeypatch, AGENTS)
    site = Site()

    async def steps(port):
        out = {}
        out["anonymous"] = (await tunnel(port, "data.gouv.fr"))[0]
        out["registry"] = (await tunnel(port, "pypi.org"))[0]
        out["conn"] = (await tunnel(port, "pypi.org", basic("conn-c1", "t-conn")))[0]
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        writer.write(b"GET http://deb.debian.org/debian/dists HTTP/1.1\r\nHost: deb.debian.org\r\n"
                     b"Proxy-Authorization: " + VIE.encode() + b"\r\nAccept: */*\r\n\r\n")
        await writer.drain()
        await asyncio.sleep(0.3)
        writer.close()
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        writer.write(b"GET http://www.lemonde.fr/ HTTP/1.1\r\nHost: www.lemonde.fr\r\nProxy-Authorization: "
                     + VIE.encode() + b"\r\n\r\n")
        await writer.drain()
        out["http"] = (await asyncio.wait_for(reader.read(4096), 5)).split(b"\r\n")[0]
        writer.close()
        return out

    out = asyncio.run(through(proxy, monkeypatch, site, steps))
    assert out["anonymous"].startswith("HTTP/1.1 407")
    assert out["registry"].startswith("HTTP/1.1 200 Connection established")
    assert out["conn"].startswith("HTTP/1.1 403 Site not approved for this connector")
    assert out["http"] == b"HTTP/1.1 403 Only HTTPS sites are reachable (https://, port 443)"
    assert site.received > 0 and reports_of(reports) == []


# --- the sandboxes known by their address (enquete-antibot 22/11, fix 1) -------------------------------------------

def test_a_sandbox_is_known_by_its_address_never_by_credentials(tmp_path, monkeypatch):
    """The sandbox's proxy variables carry no credentials any more (22/11: the model read them in its environment and
    wrote them into a task): the proxy knows each sandbox by its address on the sandboxes' network (the policy's
    `sandboxes`, from podman, as `browsers`). Credentials shown there change nothing: the address says who asks."""
    proxy, _, reports = load(tmp_path, monkeypatch, AGENTS, LIMITS, sandboxes={"127.0.0.1": "vie"},
                             env={"BIP_SANDBOXES": "127.0.0.1"})
    site = Site()

    async def steps(port):
        out = {}
        out["read"] = (await tunnel(port, "www.lemonde.fr"))[0]
        out["registry"] = (await tunnel(port, "pypi.org"))[0]
        out["local"] = (await tunnel(port, "nas.local"))[0]
        # another agent's token: still vie (data.gouv.fr is validated for vie, not for budget): passes whole
        out["validated"] = await send_tls(port, "data.gouv.fr", basic("budget", "t-budget"), 200 * 1024)
        # a connector's token: still vie, counted (never the connector's uncounted way to its hosts)
        out["connector"] = await send_tls(port, "api.garmin.example", basic("conn-c1", "t-conn"), 200 * 1024)
        return out

    out = asyncio.run(through(proxy, monkeypatch, site, steps))
    assert out["read"].startswith("HTTP/1.1 200") and out["registry"].startswith("HTTP/1.1 200")
    assert out["local"].startswith("HTTP/1.1 403")
    assert out["validated"][0].startswith("HTTP/1.1 200") and out["connector"][0].startswith("HTTP/1.1 200")
    # both sends whole (no site needs the person's OK since 09/12), counted as vie's
    assert site.received >= 2 * 200 * 1024, site.received
    assert [r for r in reports_of(reports) if r["kind"] == "send"] == []
    assert proxy.day_of("vie")["sent"] >= 2 * 200 * 1024


def test_an_unknown_sandbox_gets_the_registries_only_and_the_bridge_is_asked(tmp_path, monkeypatch):
    """An address the policy doesn't know yet (a sandbox just started): the bridge is asked who it is (a « who » line)
    and the request waits a moment for the answer; still unknown, the registries only — an agent's old token, read in
    another sandbox, opens nothing more. Never a 407 there: nothing to send."""
    proxy, policy, reports = load(tmp_path, monkeypatch, AGENTS, sandboxes={},
                                  env={"BIP_SANDBOXES": "127.0.0.1", "BIP_WHO_WAIT": "0.6"})
    site = Site()

    async def steps(port):
        out = {}
        out["token"] = (await tunnel(port, "www.lemonde.fr", VIE))[0]
        out["bare"] = (await tunnel(port, "www.lemonde.fr"))[0]
        out["registry"] = (await tunnel(port, "pypi.org"))[0]
        return out

    out = asyncio.run(through(proxy, monkeypatch, site, steps))
    assert out["token"].startswith("HTTP/1.1 403 Sandbox not recognised yet")
    assert out["bare"].startswith("HTTP/1.1 403 Sandbox not recognised yet")
    assert out["registry"].startswith("HTTP/1.1 200")
    asks = [r for r in reports_of(reports) if r["kind"] == "who"]
    assert asks and all(r["address"] == "127.0.0.1" for r in asks) and len(asks) == 1   # once, not per request

    # the bridge answers while the request waits: it goes on
    other = tmp_path / "late"
    other.mkdir()
    proxy2, policy2, _ = load(other, monkeypatch, AGENTS, sandboxes={},
                              env={"BIP_SANDBOXES": "127.0.0.1", "BIP_WHO_WAIT": "5"})

    async def steps2(port):
        async def answer():
            await asyncio.sleep(0.5)
            policy2.write_text(json.dumps({"agents": AGENTS, "sandboxes": {"127.0.0.1": "vie"}}))
            os.utime(policy2, ns=(5, 6))
        task = asyncio.ensure_future(answer())
        status = (await tunnel(port, "www.lemonde.fr"))[0]
        await task
        return status

    assert asyncio.run(through(proxy2, monkeypatch, Site(), steps2)).startswith("HTTP/1.1 200")


def test_an_agents_token_is_honoured_nowhere_once_sandboxes_are_known_by_address(tmp_path, monkeypatch):
    """Tokens bound to their source: with the sandboxes known by their address, an agent's token opens nothing on any
    of the proxy's addresses; a connector's opens its own hosts on the connectors' network only."""
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS, env={"BIP_SANDBOXES": "10.233.80.2"})

    async def steps(port):
        return {"vie": (await tunnel(port, "www.lemonde.fr", VIE))[0],
                "conn": (await tunnel(port, "api.garmin.example", basic("conn-c1", "t-conn")))[0]}

    out = asyncio.run(through(proxy, monkeypatch, Site(), steps))
    assert out["vie"].startswith("HTTP/1.1 403") and out["conn"].startswith("HTTP/1.1 403")
    other = tmp_path / "strict"
    other.mkdir()
    proxy2, _, _ = load(other, monkeypatch, AGENTS, env={"BIP_SANDBOXES": "10.233.80.2", "BIP_STRICT": "127.0.0.1"})

    async def steps2(port):
        return {"vie": (await tunnel(port, "www.lemonde.fr", VIE))[0],
                "conn": (await tunnel(port, "api.garmin.example", basic("conn-c1", "t-conn")))[0]}

    out = asyncio.run(through(proxy2, monkeypatch, Site(), steps2))
    assert out["vie"].startswith("HTTP/1.1 403 Site not approved for this connector")
    assert out["conn"].startswith("HTTP/1.1 200")


# --- bot checks and captcha-solving services (enquete-antibot 22/11, fix 4) ----------------------------------------

def test_bot_checks_and_captcha_services_are_never_reached_by_programs(tmp_path, monkeypatch):
    """A sandbox's program or a connector never reaches a bot check's host nor a captcha-solving service: refused with
    a reason that says what to do, never validated (even listed before 22/11, when a bench said yes to one). The
    agent's visible browser still reaches a check's host (it gets past a check by itself, Alex 22/11), never a
    solving service."""
    agents = dict(AGENTS)
    agents["vie"] = {"key": key("t-vie"), "hosts": ["data.gouv.fr", "challenges.cloudflare.com"]}
    agents["conn-c1"] = {"key": key("t-conn"), "hosts": ["api.garmin.example", "challenges.cloudflare.com"],
                         "connector": True}
    proxy, _, reports = load(tmp_path, monkeypatch, agents, sandboxes={"127.0.0.1": "vie"},
                             env={"BIP_SANDBOXES": "127.0.0.1"})
    assert proxy.never("api.hcaptcha.com") == "check" and proxy.never("api.2captcha.com") == "solver"
    assert proxy.never("www.lemonde.fr") is None and proxy.never("static.cloudflareinsights.com") is None

    async def steps(port):
        return {host: (await tunnel(port, host))[0] for host in
                ("challenges.cloudflare.com", "api.hcaptcha.com", "geo.captcha-delivery.com", "api.2captcha.com",
                 "api.capsolver.com", "www.lemonde.fr")}

    out = asyncio.run(through(proxy, monkeypatch, Site(), steps))
    for host in ("challenges.cloudflare.com", "api.hcaptcha.com", "geo.captcha-delivery.com"):
        assert out[host].startswith("HTTP/1.1 403 Bot check refused"), (host, out[host])
    for host in ("api.2captcha.com", "api.capsolver.com"):
        assert out[host].startswith("HTTP/1.1 403 Captcha-solving service refused"), (host, out[host])
    assert out["www.lemonde.fr"].startswith("HTTP/1.1 200")
    assert "« Prendre la main »" in proxy.BODIES[proxy.BOT_CHECK] and reports_of(reports) == []

    # a connector, on the connectors' network, even with the host on its list
    strict = tmp_path / "strict"
    strict.mkdir()
    proxy2, _, _ = load(strict, monkeypatch, agents, env={"BIP_SANDBOXES": "10.233.80.2", "BIP_STRICT": "127.0.0.1"})

    async def steps2(port):
        auth = basic("conn-c1", "t-conn")
        return {"check": (await tunnel(port, "challenges.cloudflare.com", auth))[0],
                "own": (await tunnel(port, "api.garmin.example", auth))[0]}

    out = asyncio.run(through(proxy2, monkeypatch, Site(), steps2))
    assert out["check"].startswith("HTTP/1.1 403 Bot check refused") and out["own"].startswith("HTTP/1.1 200")

    # the visible browser: a check's host passes (counted as any site not validated), a solving service never
    browser = tmp_path / "browser"
    browser.mkdir()
    proxy3, _, _ = load(browser, monkeypatch, agents, browsers={"127.0.0.1": "vie"}, env={"BIP_BROWSERS": "127.0.0.1"})

    async def steps3(port):
        return {"check": (await tunnel(port, "challenges.cloudflare.com"))[0],
                "solver": (await tunnel(port, "2captcha.com"))[0]}

    out = asyncio.run(through(proxy3, monkeypatch, Site(), steps3))
    assert out["check"].startswith("HTTP/1.1 200") and out["solver"].startswith("HTTP/1.1 403 Captcha-solving")


if __name__ == "__main__":
    sys.exit(pytest.main([__file__, "-q"]))


def test_phone_exit_hosts_go_to_the_hub_never_direct(tmp_path, monkeypatch):
    """The agent's `phone` sites go through the hub's unix socket (« EXIT host 443 agent »), counted like any tunnel;
    the minimal route sends a site's static-file hosts direct; the hub's refusal is said (paused: 503, refused: 403);
    no hub means refused, never the datacenter instead."""
    # a short folder: a unix socket's path is at most ~104 bytes (macOS), pytest's tmp_path can be longer
    short = Path(tempfile.mkdtemp(prefix="pe-", dir="/tmp"))
    sock = short / "hub.sock"
    agents = {**AGENTS, "vie": {**AGENTS["vie"], "phone": [{"site": "doctolib.fr", "minimal": False},
                                                           {"site": "leboncoin.fr", "minimal": True}]},
              "conn-c1": {**AGENTS["conn-c1"], "phone": [{"site": "garmin.example", "minimal": False}]}}
    proxy, _, _ = load(tmp_path, monkeypatch, agents, LIMITS, env={"BIP_EXIT_SOCK": str(sock)})
    assert proxy.phone_exit("www.doctolib.fr", "vie") and proxy.phone_exit("doctolib.fr", "vie")
    assert proxy.phone_exit("assets.doctolib.fr", "vie")   # no minimal route for this one
    assert proxy.phone_exit("www.leboncoin.fr", "vie") and proxy.phone_exit("dd.leboncoin.fr", "vie")
    assert not proxy.phone_exit("img.leboncoin.fr", "vie") and not proxy.phone_exit("x.img.leboncoin.fr", "vie")
    assert not proxy.phone_exit("evil-doctolib.fr", "vie") and not proxy.phone_exit("doctolib.fr", None)
    assert not proxy.phone_exit("doctolib.fr", "budget")   # another agent: its own list
    assert not proxy.phone_exit("api.garmin.example", "conn-c1")   # never a connector's credentials
    asked, direct = [], []

    async def hub(reader, writer):
        line = (await reader.readline()).decode().split()
        asked.append(line)
        if line[1] == "paused.doctolib.fr":
            writer.write(b"ERR paused\n")
        elif line[1] == "lan.doctolib.fr":
            writer.write(b"ERR private\n")
        else:
            writer.write(b"OK\n")
            await writer.drain()
            data = await reader.read(100)
            writer.write(b"echo:" + data)
        await writer.drain()
        writer.close()

    async def no_direct(addresses, port):
        direct.append(addresses)
        raise OSError("must not go direct")

    async def steps():
        hub_server = await asyncio.start_unix_server(hub, str(sock))
        monkeypatch.setattr(proxy, "connect", no_direct)
        server = await proxy.start("127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        out = {}
        status, reader, writer = await tunnel(port, "www.doctolib.fr", VIE)
        writer.write(b"hello")
        await writer.drain()
        out["ok"] = (status, await asyncio.wait_for(reader.read(100), 5))
        writer.close()
        out["paused"] = (await tunnel(port, "paused.doctolib.fr", VIE))[0]
        out["private"] = (await tunnel(port, "lan.doctolib.fr", VIE))[0]
        hub_server.close()
        await hub_server.wait_closed()
        if sock.exists():
            sock.unlink()
        out["gone"] = (await tunnel(port, "www.doctolib.fr", VIE))[0]
        # plain HTTP to a phone host: refused (the phone carries TLS only)
        r, w = await asyncio.open_connection("127.0.0.1", port)
        w.write(f"GET http://www.doctolib.fr/ HTTP/1.1\r\nHost: www.doctolib.fr\r\nProxy-Authorization: {VIE}\r\n\r\n"
                .encode())
        await w.drain()
        out["http"] = (await asyncio.wait_for(r.readuntil(b"\r\n\r\n"), 5)).split(b"\r\n")[0].decode()
        w.close()
        server.close()
        return out

    out = asyncio.run(steps())
    assert out["ok"] == ("HTTP/1.1 200 Connection established", b"echo:hello")
    assert asked[0] == ["EXIT", "www.doctolib.fr", "443", "vie"]
    assert out["paused"].startswith("HTTP/1.1 503 Phone exit paused")
    assert out["private"].startswith("HTTP/1.1 403 Site refused by the phone exit")
    assert out["gone"].startswith("HTTP/1.1 503 Phone exit paused")
    assert out["http"].startswith("HTTP/1.1 403")
    assert direct == []
    shutil.rmtree(short, ignore_errors=True)


def test_a_site_switched_to_the_phone_closes_its_direct_tunnels(tmp_path, monkeypatch):
    """Chrome reuses an open connection: once the person accepted the card, the site's tunnels still open direct are
    closed (and the phone's once the session ended), so the next page goes the new way (lab, 6/11)."""
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS, LIMITS, env={"BIP_EXIT_SOCK": "/nonexistent/hub.sock"})
    policy = tmp_path / "sites.json"

    class Writer:
        closed = False

        def close(self):
            self.closed = True

    def rewrite(agents, bump):
        policy.write_text(json.dumps({"agents": agents, "limits": LIMITS}))
        stamp = os.stat(policy).st_mtime_ns + bump
        os.utime(policy, ns=(stamp, stamp))

    direct, other, phone = [Writer(), Writer()], [Writer(), Writer()], [Writer(), Writer()]
    proxy._open_tunnels[:] = [["vie", "www.ameli.fr", False, *direct], ["vie", "www.doctolib.fr", False, *other]]
    proxy.switch_tunnels()
    assert not direct[0].closed and len(proxy._open_tunnels) == 2   # nothing changed yet
    rewrite({**AGENTS, "vie": {**AGENTS["vie"], "phone": [{"site": "ameli.fr", "minimal": True}]}}, 1_000_000)
    proxy._open_tunnels.append(["vie", "www.ameli.fr", True, *phone])
    proxy.switch_tunnels()
    assert direct[0].closed and direct[1].closed and not other[0].closed and not phone[0].closed
    assert [e[1:3] for e in proxy._open_tunnels] == [["www.doctolib.fr", False], ["www.ameli.fr", True]]
    # the session over: its phone tunnels closed too
    rewrite(AGENTS, 2_000_000)
    proxy.switch_tunnels()
    assert phone[0].closed and not other[0].closed


def test_replacement_announces_itself_only_to_local_browsers(tmp_path, monkeypatch):
    from unittest.mock import MagicMock, call

    browsers = {ip: "vie" for ip in ("10.233.82.10", "10.233.82.250", "10.233.81.10", "10.233.82.255",
                                     "10.233.82.1", "127.0.0.1", "example.org", "::1")}
    proxy, _, _ = load(tmp_path, monkeypatch, AGENTS, browsers=browsers, env={"BIP_BROWSERS": "10.233.82.2"})
    factory = MagicMock()
    monkeypatch.setattr(proxy.socket, "socket", factory)
    sock = factory.return_value.__enter__.return_value
    sock.sendto.side_effect = [OSError("unreachable"), None]
    proxy.refresh_browser_neighbors()
    sock.bind.assert_called_once_with(("10.233.82.2", 0))
    sock.setsockopt.assert_called_once_with(proxy.socket.SOL_SOCKET, proxy.socket.SO_DONTROUTE, 1)
    assert sock.sendto.call_args_list == [call(b"", ("10.233.82.10", 9)), call(b"", ("10.233.82.250", 9))]
