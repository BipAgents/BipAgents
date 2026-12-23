"""The agents' only way out (bridge-rs/src/sandbox.rs, sandbox_sites.rs, send_guard.rs): an HTTP proxy that lets every
agent READ any public site and guards what it SENDS (owner decision 2026-10-28, « bloquer l'envoi d'informations sans
validation »). The sandboxes sit on a network without a route out; this container is on it and on the ordinary one.
HTTPS goes through CONNECT, to port 443; plain HTTP (Debian's apt, a browser's http:// page) as an absolute URI to
port 80. Each decision is one line of its log (`podman logs bipagents-egress`), each tunnel's byte counts too, so an
abuse complaint can be traced to an agent.

- **Who asks**: known by the address it comes from, never by what it says. The bridge writes `BIP_POLICY` (read-only
  here): per agent the hosts its person validated for sending (`data.gouv.fr`, or `*.example.org`), read again when
  it changes. An agent's sandbox is known by its address on the sandboxes' network (`BIP_SANDBOXES`: this proxy's
  address there; the policy's `sandboxes` maps each sandbox container's address to its agent, from podman), its
  visible browser by its address on the browsers' network (`BIP_BROWSERS`, the policy's `browsers`). Until 22/11 a
  sandbox's proxy variables carried its own credentials (`http://<agent>:<token>@…`): the model read them in its
  environment and wrote them into a task (enquete-antibot); now they carry none, and credentials shown on those
  addresses are ignored. A sandbox address the policy doesn't know yet (a container just started): one `{"kind":
  "who", "address"}` line asks the bridge, and its request waits `BIP_WHO_WAIT` seconds for the answer; still unknown,
  the registries only. Credentials are honoured on the connectors' network only, and only a connector's (`BIP_STRICT`,
  below); an agent's token opens nothing anywhere once `BIP_SANDBOXES` is set (without it, as before: this file's
  tests and an older bridge). No identity: the registries only (a 407 asks a client that waits for it to send its
  credentials, never on the sandboxes' or browsers' networks).
- **Reading is open**: an agent reaches any public name on HTTPS (its browser on plain HTTP too) — never an address,
  nor a name of this machine's networks, nor one that resolves to a private, loopback, link-local, shared (Tailscale
  100.64/10) or reserved address; the connection goes to the address checked, never resolved again. The
  `Proxy-Authorization` header is never passed on.
- **No site needs the person's OK** (owner, 09/12/2026: « retirer toutes les validations de demandes d'envoi de
  données sur les sites »): the tunnel is opaque (never any TLS interception) and nothing an agent sends a site is
  counted against a budget nor raises a card. What is refused, with its reason said so the agent tells its person in
  one sentence: a host on the public phishing, scam and ransomware lists (`BIP_DANGER`, sorted 8-byte digests written
  by the bridge, send_check.rs: `danger_name`), and a name that carries data (`suspect_name`: DNS exfiltration's
  shape). The content checks (a card's number, a secret, an encoded blob) are the browser's, which sees what it sends
  (browser_mcp.rs); a program's sends are opaque here. The package registries keep their ceiling (`registry_hour`,
  `registry_day` per agent: npm takes publishes too), never a card.
- **Where the counts live**: in this process's memory, written to `counts.json` next to `BIP_USAGE` when they moved
  (every few seconds at most, at each cut and at a clean stop), and read back at start the same day: a restart of the
  proxy hands out no new registry or download allowance (11/11 audit R-1). At most `MAX_OPEN_PER_CLIENT` connections per client address and
  `MAX_OPEN_TOTAL` in all, a request head of at most `HEADER_LIMIT` bytes, and a per-tunnel write buffer of at most
  `WRITE_BUFFER` (the proxy stops reading one side when the other does not read), so a sandbox or a flooding site
  cannot run the proxy out of memory.
- **On the offer's servers** (limits the bridge sets, 0 = none): `download_day` bytes received per agent per day,
  `connections_minute` new connections per agent per minute, and `BIP_BLOCKLIST` (piracy and torrent trackers' names,
  one per line, refused with their subdomains). Each refusal says so plainly.
- **Connectors** (bridge-rs/src/connectors_run.rs): a policy entry with `"connector": true` (`conn-<id>`) reaches its
  approved hosts only, on HTTPS — never the registries, never another site — and is not counted (its sites were
  approved with it). A connection that arrives on one of `BIP_STRICT`'s addresses (this proxy's address on the
  connectors' network) is held to that: a connector's own credentials or nothing.
- **Bot checks and captcha-solving services** (22/11, enquete-antibot; bridge-rs/src/bot_hosts.rs has the same
  lists, a test reads them here): their hosts (`NEVER_CHECKS`, `NEVER_SOLVERS`, each with its subdomains) are never
  reached by a sandbox's program, a connector or a client nobody knows, and never validated for sending, even if a
  list holds one. The agent's visible browser still reaches a check's host (counted as any site not validated: it
  gets past a check by itself when it can, and one that still blocks is handed to the person), never a solving
  service.
- **Refusals read plainly**: the reason phrase says what happens: clients show it in their error, so the agent tells
  its person what it waits for, not that « the proxy » cuts it.
- **What it counted** (`BIP_USAGE`, written each minute): per agent, today's bytes sent and received, and new
  connections; the bridge shows them.
- **The phone exit** (bridge-rs/src/phone_exit/, docs/phone-exit.md; only with `BIP_EXIT_SOCK`): an agent's HTTPS
  to a site of its policy entry's `phone` list (`[{"site": "ameli.fr", "minimal": true}]`: the site and its
  subdomains; with `minimal`, its static-file hosts such as `assets.` or `img.` still go direct) goes to the bridge's
  hub over that unix socket instead of out of this machine (« EXIT host 443 agent », then « OK » and the raw stream,
  or « ERR reason »). The hub and the phone check it again (the sessions, the name, the address the phone resolves,
  the ClientHello's server name). Never the datacenter instead: no phone, the tunnel is refused, its reason said.
  Counted and guarded like any other tunnel. When a site starts or stops going through the phone, the tunnels to it
  still open the other way are closed (`switch_tunnels`, every second): Chrome reuses an open connection, which
  would otherwise keep showing the datacenter's challenge after the person accepted (lab, 6/11).

Reference for parity tests and benchmarks only. The bridge now runs bip-egress (bridge-rs/egress).
"""
import array
import asyncio
import base64
import bisect
import hashlib
import hmac
import ipaddress
import json
import math
import os
import signal
import socket
import sys
import time

REGISTRIES = {h.strip().lower().rstrip(".") for h in os.environ.get("BIP_ALLOW", "").split(",") if h.strip()}
PORT = int(os.environ.get("BIP_PORT", "3128"))
POLICY = os.environ.get("BIP_POLICY", "")
REPORTS = os.environ.get("BIP_REPORTS", "")
USAGE = os.environ.get("BIP_USAGE", "")
BLOCKLIST = os.environ.get("BIP_BLOCKLIST", "")
DANGER_LIST = os.environ.get("BIP_DANGER", "")
STRICT = {a.strip() for a in os.environ.get("BIP_STRICT", "").split(",") if a.strip()}
BROWSERS = {a.strip() for a in os.environ.get("BIP_BROWSERS", "").split(",") if a.strip()}
SANDBOXES = {a.strip() for a in os.environ.get("BIP_SANDBOXES", "").split(",") if a.strip()}
# an unknown sandbox address: how long its request waits for the bridge to say whose it is (seconds)
WHO_WAIT = float(os.environ.get("BIP_WHO_WAIT", "8") or 8)
# the same address asked about at most once in so long
WHO_EVERY = 10.0
WAIT = 30
HOUR = 3600
REPORTS_MAX = 256 * 1024
# What the bridge does not set: the guard's starting points (send_guard.rs has the same).
LIMITS = {"download_day": 0, "connections_minute": 0,
          # what may be SENT to the package registries, per sandbox (its agent and its address together), per hour
          # and per day: installing never raises a card, but npm's registry also takes publishes (11/11 audit PI-3).
          # A cold `npm install` of ~2 500 packages sends about 3 MB of requests (estimate, see the commit)
          "registry_hour": 6 * 1024 * 1024, "registry_day": 24 * 1024 * 1024}
USAGE_EVERY = 60
# the counts written for a restart (`save_counts`) at most so often, and at each cut
COUNTS_EVERY = 10
COUNTS = os.path.join(os.path.dirname(USAGE), "counts.json") if USAGE else ""
# one client address: so many connections open at once at most; a request head of at most so many bytes
MAX_OPEN_PER_CLIENT = 128
MAX_OPEN_TOTAL = 384
HEADER_LIMIT = 16 * 1024
# a tunnel's side that does not read: at most so much waits in the proxy for it (asyncio's write buffer)
WRITE_BUFFER = 16 * 1024
EXIT_SOCK = os.environ.get("BIP_EXIT_SOCK", "")
# the first label under a routed site that marks static files (bridge-rs phone_exit/checks.rs STATIC_LABELS)
STATIC_LABELS = frozenset(("assets", "static", "statics", "cdn", "img", "images", "image", "media", "medias", "fonts",
                           "font", "css", "js", "pics", "photos", "thumbs", "video", "videos"))

_policy = {"stamp": None, "agents": {}, "browsers": {}, "sandboxes": {}, "limits": dict(LIMITS)}
# address -> when the bridge was last asked whose sandbox it is
_asked_who = {}
_blocklist = {"stamp": None, "names": frozenset()}
_danger = {"stamp": None, "digests": array.array("Q")}
# agent -> today's counts
_days = {}
# agent -> [minute start, new connections]
_minutes = {}
# agent, and "@" + the client's address -> [hour start, bytes, day, bytes] sent to registries
_registries = {}
# client address -> connections open now
_open_by_client = {}


def normal(host):
    return host.strip().lower().rstrip(".")


def today():
    return time.strftime("%Y-%m-%d", time.gmtime())


# the tunnels open now: [agent, host, through the phone, client writer, site writer]
_open_tunnels = []


def load_policy():
    """The policy file, read again when it changed (a missing or broken file: nobody known)."""
    if not POLICY:
        return _policy
    try:
        info = os.stat(POLICY)
        stamp = (info.st_mtime_ns, info.st_size, info.st_ino)
    except OSError:
        _policy.update(stamp=None, agents={}, browsers={}, sandboxes={}, limits=dict(LIMITS))
        return _policy
    if stamp != _policy["stamp"]:
        try:
            with open(POLICY, encoding="utf-8") as f:
                data = json.load(f)
        except (OSError, ValueError):
            data = {}
        data = data if isinstance(data, dict) else {}
        agents, browsers, limits = data.get("agents"), data.get("browsers"), dict(LIMITS)
        sandboxes = data.get("sandboxes")
        for name, value in (data.get("limits") or {}).items() if isinstance(data.get("limits"), dict) else ():
            if name in LIMITS and isinstance(value, int) and not isinstance(value, bool) and value >= 0:
                limits[name] = value
        _policy.update(stamp=stamp, agents=agents if isinstance(agents, dict) else {},
                       browsers=browsers if isinstance(browsers, dict) else {},
                       sandboxes=sandboxes if isinstance(sandboxes, dict) else {}, limits=limits)
    return _policy


def policy():
    """The agents' keys and hosts."""
    return load_policy()["agents"]


def limit(name):
    return load_policy()["limits"].get(name, LIMITS[name])


def who(header):
    """The agent whose credentials these are (`Basic base64(agent:token)`), else None."""
    if not header:
        return None
    scheme, _, value = header.strip().partition(" ")
    if scheme.lower() != "basic":
        return None
    try:
        name, _, token = base64.b64decode(value.strip(), validate=True).decode("utf-8").partition(":")
    except (ValueError, UnicodeDecodeError):
        return None
    entry = policy().get(name)
    if not isinstance(entry, dict) or not token or not isinstance(entry.get("key"), str):
        return None
    key = hashlib.sha256(token.encode("utf-8")).hexdigest()
    return name if hmac.compare_digest(key, entry["key"]) else None


def browser_of(address):
    """The agent whose visible browser has this address on the browsers' network, else None."""
    agent = load_policy()["browsers"].get(address)
    return agent if isinstance(agent, str) and isinstance(policy().get(agent), dict) else None


def sandbox_of(address):
    """The agent whose sandbox has this address on the sandboxes' network, else None (never a connector's entry)."""
    agent = load_policy()["sandboxes"].get(address)
    return agent if isinstance(agent, str) and isinstance(policy().get(agent), dict) and not connector(agent) else None


def ask_who(address):
    """The bridge asked whose sandbox this address is (one line, at most once per `WHO_EVERY` per address)."""
    now = time.time()
    if now - _asked_who.get(address, 0) < WHO_EVERY:
        return
    if len(_asked_who) > 4096:
        _asked_who.clear()
    _asked_who[address] = now
    append_report({"kind": "who", "address": address[:64], "at": int(now)})


async def sandbox_known(address):
    """`sandbox_of`, after asking the bridge and waiting up to `WHO_WAIT` for its answer when the address is unknown."""
    agent = sandbox_of(address)
    if agent is not None or not address:
        return agent
    ask_who(address)
    deadline = time.time() + WHO_WAIT
    while time.time() < deadline:
        await asyncio.sleep(0.2)
        agent = sandbox_of(address)
        if agent is not None:
            return agent
    return None


def identity(local, peer, auth):
    """Who asks, from the proxy's address the connection reached (`local`) and its own (`peer`): a browser or a sandbox
    by its address (credentials ignored there), a connector by its credentials on the connectors' network only, an
    agent's credentials nowhere once the sandboxes are known by address (`BIP_SANDBOXES`). None: nobody known (a
    sandbox still unknown is waited for by the caller, `sandbox_known`)."""
    if local in BROWSERS:
        return browser_of(peer)
    if local in SANDBOXES:
        return sandbox_of(peer)
    named = who(auth)
    if local in STRICT:
        return named if connector(named) or not SANDBOXES else None
    return None if SANDBOXES else named


def host_matches(host, pattern):
    pattern = normal(pattern)
    if pattern.startswith("*."):
        base = pattern[2:]
        return host.endswith("." + base) and len(host) > len(base) + 1
    return host == pattern


def connector(agent):
    """A connector's credentials (`"connector": true`): its approved hosts only."""
    entry = policy().get(agent) if agent else None
    return isinstance(entry, dict) and entry.get("connector") is True


def allowed(host, port, wanted, agent=None, strict=False, browser=False):
    """Registries for anyone (HTTPS, and plain HTTP for apt); any public name for a known agent (HTTPS; its browser on
    plain HTTP too). `strict` (the connectors' network) or a connector's credentials: that connector's hosts on HTTPS,
    nothing else."""
    host = normal(host)
    if port != wanted:
        return False
    held = strict or connector(agent)
    if held:
        if not connector(agent) or wanted != 443:
            return False
        hosts = policy().get(agent, {}).get("hosts") or []
        return any(isinstance(p, str) and host_matches(host, p) for p in hosts)
    if host in REGISTRIES:
        return True
    if agent is None or (wanted == 80 and not browser):
        return False
    return not local_name(host)


def blocked_name(host):
    """A name of the offer's blocklist (piracy, torrent trackers), or a subdomain of one."""
    if not BLOCKLIST:
        return False
    try:
        info = os.stat(BLOCKLIST)
        stamp = (info.st_mtime_ns, info.st_size, info.st_ino)
    except OSError:
        _blocklist.update(stamp=None, names=frozenset())
        return False
    if stamp != _blocklist["stamp"]:
        names = set()
        try:
            with open(BLOCKLIST, encoding="utf-8", errors="replace") as f:
                for line in f:
                    line = line.split("#", 1)[0].strip().lower().rstrip(".")
                    if line and " " not in line:
                        names.add(line)
        except OSError:
            names = set()
        _blocklist.update(stamp=stamp, names=frozenset(names))
    names = _blocklist["names"]
    if not names:
        return False
    host = normal(host)
    labels = host.split(".")
    return any(".".join(labels[i:]) in names for i in range(len(labels) - 1))


def danger_name(host):
    """A host, or one of its parent domains, on the public phishing, scam and ransomware lists: `BIP_DANGER`, sorted
    8-byte digests (the first 8 bytes of each name's SHA-256, big-endian), written by the bridge (send_check.rs)."""
    if not DANGER_LIST:
        return False
    try:
        info = os.stat(DANGER_LIST)
        stamp = (info.st_mtime_ns, info.st_size, info.st_ino)
    except OSError:
        _danger.update(stamp=None, digests=array.array("Q"))
        return False
    if stamp != _danger["stamp"]:
        digests = array.array("Q")
        try:
            with open(DANGER_LIST, "rb") as f:
                body = f.read()
            digests.frombytes(body[:len(body) - len(body) % 8])
            if sys.byteorder == "little":
                digests.byteswap()
        except OSError:
            digests = array.array("Q")
        _danger.update(stamp=stamp, digests=digests)
    digests = _danger["digests"]
    if not digests:
        return False
    labels = normal(host).split(".")
    for i in range(len(labels) - 1):
        key = int.from_bytes(hashlib.sha256(".".join(labels[i:]).encode()).digest()[:8], "big")
        at = bisect.bisect_left(digests, key)
        if at < len(digests) and digests[at] == key:
            return True
    return False


def entropy(text):
    counts = {}
    for c in text:
        counts[c] = counts.get(c, 0) + 1
    return -sum(n / len(text) * math.log2(n / len(text)) for n in counts.values())


def suspect_name(host):
    """A name that carries data (DNS exfiltration's shape): a label of 40 characters or more that reads as random (high
    entropy, and digits mixed in or few vowels: never words), or three labels of 25 or more. Ordinary hosts (a CDN's `d1a2b3c4d5.cloudfront.net`, a bucket's 32 hex characters)
    are far from it."""
    labels = normal(host).split(".")
    random = [label for label in labels if len(label) >= 25 and entropy(label) > 3.5
              and (sum(c.isdigit() for c in label) >= len(label) / 10 or sum(c in "aeiou" for c in label) < len(label) / 5)]
    return any(len(label) >= 40 for label in random) or len(random) >= 3


# bot checks' own hosts and captcha-solving services (bridge-rs/src/bot_hosts.rs: the same lists), with subdomains
NEVER_CHECKS = (
    "challenges.cloudflare.com", "hcaptcha.com", "recaptcha.net", "captcha-delivery.com", "api-js.datadome.co",
    "perimeterx.net", "px-cloud.net", "px-cdn.net", "arkoselabs.com", "funcaptcha.com", "geetest.com", "geevisit.com",
    "awswaf.com", "friendlycaptcha.com", "frcapi.com", "mtcaptcha.com", "pxchk.net", "px-client.net",
    "friendlycaptcha.eu", "smartcaptcha.yandexcloud.net", "captcha.qq.com", "captcha.qcloud.com", "captcha.gtimg.com",
)
NEVER_SOLVERS = (
    "2captcha.com", "rucaptcha.com", "anti-captcha.com", "capsolver.com", "capmonster.cloud", "deathbycaptcha.com",
    "nopecha.com", "azcaptcha.com", "captchaai.com", "nextcaptcha.com", "solvecaptcha.com", "ez-captcha.com",
    "cap.guru", "bestcaptchasolver.com", "imagetyperz.com", "endcaptcha.com", "9kw.eu", "truecaptcha.org",
    "anycaptcha.com", "captchas.io", "nocaptchaai.com", "capbypass.com", "multibot.in",
)


def never(host):
    """What `host` is: a captcha-solving service ("solver"), a bot check's host ("check"), or neither (None)."""
    host = normal(host)
    hit = lambda names: any(host == n or host.endswith("." + n) for n in names)  # noqa: E731
    if hit(NEVER_SOLVERS):
        return "solver"
    if hit(NEVER_CHECKS):
        return "check"
    return None


LOCAL_SUFFIXES = ("localhost", "local", "internal", "lan", "home", "arpa", "test", "invalid", "localdomain")


def local_name(host):
    """An address, or a name of this machine or its networks (never opened to reading)."""
    last = host.rsplit(".", 1)[-1]
    return literal(host) or "." not in host or last in LOCAL_SUFFIXES or not last.isalpha() and not last.startswith("xn--")


# IPv6 prefixes that carry an IPv4 address (NAT64, its local-use prefix, 6to4): no route of ours goes through them,
# and behind a NAT64 / 6to4 gateway they reach whatever IPv4 is inside (192.168.1.1 as 64:ff9b::c0a8:101). Python's
# own verdict on them changed between versions (3.9 calls 2002::/16 global): refused here whatever it says.
WRAPPED = tuple(ipaddress.ip_network(n) for n in ("64:ff9b::/96", "64:ff9b:1::/48", "2002::/16"))


def public(address):
    """An address of the internet, not of this machine or a network it is on."""
    try:
        ip = ipaddress.ip_address(address.split("%", 1)[0])
    except ValueError:
        return False
    if ip.version == 6 and any(ip in net for net in WRAPPED):
        return False
    if ip.version == 6 and ip.ipv4_mapped:
        ip = ip.ipv4_mapped
    if ip.version == 4 and ip in ipaddress.ip_network("100.64.0.0/10"):
        return False   # shared address space: Tailscale's addresses, a carrier's NAT
    return ip.is_global and not (ip.is_private or ip.is_loopback or ip.is_link_local or ip.is_multicast
                                 or ip.is_reserved or ip.is_unspecified)


def literal(host):
    try:
        ipaddress.ip_address(host.strip("[]"))
        return True
    except ValueError:
        return False


async def resolve(host, port):
    """The host's public addresses (none: refused). An address literal is never let through."""
    if literal(host):
        return []
    loop = asyncio.get_running_loop()
    try:
        found = await asyncio.wait_for(loop.getaddrinfo(host, port, type=socket.SOCK_STREAM), WAIT)
    except Exception as exc:
        log(f"name-not-found ({type(exc).__name__}: {str(exc)[:120]})", "RESOLVE", host)
        return None
    addresses = [info[4][0] for info in found]
    if not addresses or not all(public(a) for a in addresses):
        return []
    return addresses


def log(verdict, method, target, agent=None):
    who = f" [{agent}]" if agent else ""
    print(f"{time.strftime('%Y-%m-%dT%H:%M:%S')} {verdict}{who} {method} {target[:200]}", flush=True)


def append_report(row):
    """One line for the bridge (it reads and empties the file)."""
    if not REPORTS:
        return
    line = json.dumps(row) + "\n"
    try:
        if os.path.exists(REPORTS) and os.path.getsize(REPORTS) > REPORTS_MAX:
            return   # the bridge isn't reading them: nothing more
        fd = os.open(REPORTS, os.O_WRONLY | os.O_APPEND | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        try:
            os.write(fd, line.encode("utf-8"))
        finally:
            os.close(fd)
    except OSError:
        pass


# --- the counts ----------------------------------------------------------------------------------------------------

def new_day(day, since):
    return {"day": day, "since": since, "sent": 0, "received": 0, "connections": 0, "download_logged": False}


def day_of(agent):
    """The agent's counts for today (new ones at midnight UTC)."""
    now, day = time.time(), today()
    entry = _days.get(agent)
    if entry is None or entry["day"] != day:
        entry = new_day(day, now)
        _days[agent] = entry
        if len(_days) > 4096:
            _days.clear()
            _days[agent] = entry
    return entry


def too_many_connections(agent):
    """A new connection for `agent`: False, or True past `connections_minute`."""
    most = limit("connections_minute")
    now = time.time()
    window = _minutes.get(agent)
    if window is None or now - window[0] >= 60:
        window = [now, 0]
        _minutes[agent] = window
        if len(_minutes) > 4096:
            _minutes.clear()
            _minutes[agent] = window
    window[1] += 1
    day_of(agent)["connections"] += 1
    return bool(most) and window[1] > most


def download_over(agent):
    most = limit("download_day")
    return bool(most) and day_of(agent)["received"] >= most


def registry_window(sender):
    """[hour start, bytes this hour, day, bytes today] sent to the registries by `sender`."""
    now, day = time.time(), today()
    window = _registries.get(sender)
    if window is None:
        window = [now, 0, day, 0]
        if len(_registries) > 4096:
            _registries.clear()
        _registries[sender] = window
    if now - window[0] >= HOUR:
        window[0], window[1] = now, 0
    if window[2] != day:
        window[2], window[3] = day, 0
    return window


def registry_over(senders):
    """Whether `senders` (a sandbox's agent and its address: ONE budget, whether it shows its credentials or not)
    sent the registries all they may: "day", "hour", or None."""
    windows = [registry_window(s) for s in senders]
    if any(w[3] >= limit("registry_day") for w in windows):
        return "day"
    if any(w[1] >= limit("registry_hour") for w in windows):
        return "hour"
    return None


def registry_take(senders, size):
    """`size` more bytes to a registry: True within the ceilings (counted for each of `senders`), else False (and the
    ceiling marked reached, so new connections are refused until the window passes)."""
    windows = [registry_window(s) for s in senders]
    hour, day = limit("registry_hour"), limit("registry_day")
    if any(w[1] + size > hour or w[3] + size > day for w in windows):
        for w in windows:
            if w[1] + size > hour:
                w[1] = max(w[1], hour)
            if w[3] + size > day:
                w[3] = max(w[3], day)
        return False
    for w in windows:
        w[1] += size
        w[3] += size
    return True


class Guard:
    """One tunnel of a known agent: its bytes counted for the day (sent, received: the offer's download limit). To a
    registry (`registry`: who sends, an agent or a client address without credentials, then `agent` is None): what it
    sends counted against the registries' ceiling, with no card. Nothing else is counted against any budget: since
    09/12/2026 no site needs the person's OK (send_check.rs)."""

    def __init__(self, agent, host, registry=None):
        self.agent, self.host = agent, host
        self.registry = registry
        self.up = 0          # every byte the client sent through (the log's figure)
        self.down = 0
        self.cut = None      # why the tunnel was cut: "download", "registry"

    def sending(self, data):
        """`data` the client sends: True to pass it on, False to cut the tunnel (`self.cut` says why)."""
        self.up += len(data)
        if self.registry is not None and not registry_take(self.registry, len(data)):
            self.cut = "registry"
            log(f"cut (registry: sending limit reached, {self.up} bytes in this tunnel)", "SEND", self.host,
                self.agent or self.registry[-1])
            save_counts()
            return False
        if self.agent is not None:
            day_of(self.agent)["sent"] += len(data)
        return True

    def receiving(self, data):
        self.down += len(data)
        if self.agent is None:
            return True
        day = day_of(self.agent)
        day["received"] += len(data)
        if download_over(self.agent):
            self.cut = "download"
            if not day["download_logged"]:
                day["download_logged"] = True
                log("download-limit", "DAY", f"{day['received']} bytes", self.agent)
            return False
        return True


def close(writer):
    try:
        writer.close()
    except Exception:
        pass


async def pipe_up(reader, up_writer, writer, guard):
    """The client's bytes to the site, counted (the registries' ceiling)."""
    try:
        while True:
            data = await reader.read(65536)
            if not data:
                break
            if guard is not None and not guard.sending(data):
                break
            up_writer.write(data)
            await up_writer.drain()
    except Exception:
        pass
    finally:
        close(up_writer)
        if guard is not None and guard.cut == "registry":
            close(writer)


async def pipe_down(up_reader, writer, up_writer, guard):
    """The site's bytes to the client, counted (the offer's daily download limit)."""
    try:
        while True:
            data = await up_reader.read(65536)
            if not data:
                break
            if guard is not None and not guard.receiving(data):
                break
            writer.write(data)
            await writer.drain()
    except Exception:
        pass
    finally:
        if guard is not None and guard.cut == "download":
            close(up_writer)
        close(writer)


# --- the refusals --------------------------------------------------------------------------------------------------

NOT_CONNECTOR = "Site not approved for this connector - your person approves its sites with it"
NOT_OPEN = "Site not allowed - only package registries without your own access"
NOT_HTTPS = "Only HTTPS sites are reachable (https://, port 443)"
PRIVATE = "Private address not allowed"
BLOCKED = "Site refused on this service (piracy or torrent tracker)"
DOWNLOADS = "Download limit for today reached - retry tomorrow, or ask your person"
PHONE_PAUSED = "Phone exit paused - this site goes through your person's phone, which is not relaying now"
PHONE_REFUSED = "Site refused by the phone exit"
PHONE_FAILED = "Bad Gateway (the phone could not reach the site)"
CONNECTIONS = "Too many new connections - wait a minute"
UNKNOWN_BROWSER = "Unknown browser"
UNKNOWN_SANDBOX = "Sandbox not recognised yet - retry in a moment"
BOT_CHECK = "Bot check refused - it is your person's to pass: stop, no retry, tell them"
SOLVER = "Captcha-solving service refused on BipAgents"
REGISTRY_HOUR = "Package registries paused - too much was sent to them, retry within the hour"
REGISTRY_DAY = "Package registries paused - too much was sent to them today, retry tomorrow"
TOO_MANY_OPEN = "Too many connections open at once - close some, then retry"
DANGER = "Site refused - it is on a public list of phishing or scam sites: nothing was sent, tell your person"
SUSPECT_NAME = "Site name refused - it looks like data encoded into a name: nothing was sent, tell your person"
BODIES = {
    REGISTRY_HOUR: "What your programs send to the package registries is limited per hour and per day, and the "
                   "hour's limit was reached: installs wait until it clears, within the hour. Tell your person if it "
                   "blocks their work.",
    REGISTRY_DAY: "What your programs send to the package registries is limited per hour and per day, and today's "
                  "limit was reached: installs wait until tomorrow (midnight UTC). Tell your person if it blocks "
                  "their work.",
    DANGER: "This site is on a public list of phishing, scam or ransomware sites: nothing was sent to it. Tell your "
            "person in one plain sentence what you did not send, to which site and why; don't reach it another way.",
    SUSPECT_NAME: "This name carries a long encoded block, the shape of data smuggled out through names: nothing was "
                  "sent. Tell your person in one plain sentence what you did not send and why; don't retry another "
                  "way.",
    TOO_MANY_OPEN: "Your programs hold too many connections to the proxy open at once: close some, then retry.",
    BOT_CHECK: "This host serves bot checks (a captcha, « verify you are human »). Your programs never reach it: a check "
               "is your person's to pass, in your browser (« Prendre la main »). Don't try again and don't go round it "
               "(no other proxy, identity, headless browser or captcha service): tell them in one short sentence.",
    SOLVER: "Captcha-solving services are never used on BipAgents. If a captcha blocks you, tell your person: they can "
            "take over your browser (« Prendre la main »).",
    UNKNOWN_SANDBOX: "Your sandbox has just started and is not recognised yet: only the package registries are "
                     "reachable until it is. Retry in a moment; no proxy settings or credentials are needed.",
    NOT_CONNECTOR: "This connector may only reach the sites your person approved with it.",
    NOT_OPEN: "Only the package registries can be reached without your own access.",
    NOT_HTTPS: "Your programs reach sites over HTTPS only.",
    PRIVATE: "Addresses of this machine and its networks are never reachable.",
    BLOCKED: "Known piracy and torrent tracker sites are refused on BipAgents' servers.",
    DOWNLOADS: "Your downloads for today reached this server's daily limit. Tell your person.",
    CONNECTIONS: "Too many new connections in a minute: wait a moment, then go on more slowly.",
    PHONE_PAUSED: "Your person set this site to go through their phone. Ask them to start the relay, then retry.",
    PHONE_REFUSED: "The phone exit refused this site or address.",
}


def refusal(agent, strict, wanted, port=443):
    """The reason phrase of a refusal: what happens, in words the agent repeats to its person."""
    if strict or connector(agent):
        return NOT_CONNECTOR
    if agent and (wanted != 443 or port != 443):
        return NOT_HTTPS
    return PRIVATE if agent else NOT_OPEN


async def answer(writer, status, reason, extra=""):
    body = (BODIES.get(reason) or f"{status} {reason}.") + "\n"
    body = body.encode()
    writer.write(f"HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\n{extra}"
                 f"Content-Length: {len(body)}\r\nConnection: close\r\n\r\n".encode() + body)
    try:
        await writer.drain()
    except Exception:
        pass
    writer.close()


def split_authority(authority, default_port):
    if authority.startswith("["):
        host, _, rest = authority[1:].partition("]")
        port = rest[1:] if rest.startswith(":") else str(default_port)
    elif ":" in authority:
        host, port = authority.rsplit(":", 1)
    else:
        host, port = authority, str(default_port)
    return host, int(port) if port.isdigit() else -1


def headers_of(rest):
    """The request's header lines (name, raw line), without the blank end."""
    lines = rest.split(b"\r\n")
    out = []
    for line in lines:
        if not line:
            continue
        name = line.split(b":", 1)[0].strip().lower().decode("latin-1")
        out.append((name, line))
    return out


def phone_exit(host, agent):
    """This agent's tunnel to this host goes through its person's phone (the hub checks again): a site of its
    `phone` list, but a static-file host of a site with the minimal route goes direct."""
    if not EXIT_SOCK or agent is None or connector(agent):
        return False
    entry = policy().get(agent)
    routes = entry.get("phone") if isinstance(entry, dict) else None
    host = normal(host)
    for route in routes if isinstance(routes, list) else []:
        site = normal(route.get("site", "")) if isinstance(route, dict) else ""
        if not site or not (host == site or host.endswith("." + site)):
            continue
        if route.get("minimal") and host != site and host[:-len(site) - 1].rsplit(".", 1)[-1] in STATIC_LABELS:
            return False
        return True
    return False


class PhoneRefused(Exception):
    pass


async def connect_phone(host, port, agent):
    """The hub's stream to the site through the phone, or PhoneRefused with the hub's reason."""
    try:
        reader, writer = await asyncio.wait_for(asyncio.open_unix_connection(EXIT_SOCK), WAIT)
    except Exception:
        raise PhoneRefused("paused") from None
    try:
        name = "".join(c for c in (agent or "-") if c.isalnum() or c in "-_.")[:64] or "-"
        writer.write(f"EXIT {host} {port} {name}\n".encode())
        await writer.drain()
        line = await asyncio.wait_for(reader.readline(), WAIT)
    except Exception:
        close(writer)
        raise PhoneRefused("paused") from None
    if line.startswith(b"OK"):
        return reader, writer
    close(writer)
    raise PhoneRefused(line[4:].decode("latin-1").strip()[:40] or "paused")


def phone_answer(reason):
    """The refusal the agent reads: paused (it waits, its person is asked), refused, or the site unreachable (the
    browser tool tells the agent the hub's exact reason, docs/phone-exit.md §7)."""
    reason = reason.replace("-", "_")
    if reason in ("paused", "off", "timeout", "rate", "expired", "wifi_only", "phone"):
        return 503, PHONE_PAUSED
    if reason in ("dns", "connect"):
        return 502, PHONE_FAILED
    return 403, PHONE_REFUSED


async def connect(addresses, port):
    last = None
    for address in addresses:
        try:
            return await asyncio.wait_for(asyncio.open_connection(address, port, limit=HEADER_LIMIT), WAIT)
        except Exception as exc:
            last = exc
    raise last or OSError("no address")


def ends(writer):
    """This proxy's address the client reached, and the client's address."""
    try:
        local = (writer.get_extra_info("sockname") or ("",))[0]
        peer = (writer.get_extra_info("peername") or ("",))[0]
    except Exception:
        local, peer = "", ""
    return local, peer


async def serve(reader, writer):
    """One connection, within its client address's share: at most MAX_OPEN_PER_CLIENT open at once (a sandbox holding
    hundreds of unfinished request heads could otherwise run the proxy out of memory, and a restart used to reset
    every count, 11/11 review R-1)."""
    _, peer = ends(writer)
    if _open_by_client.get(peer, 0) >= MAX_OPEN_PER_CLIENT or sum(_open_by_client.values()) >= MAX_OPEN_TOTAL:
        log("blocked (too many connections open)", "-", peer)
        return await answer(writer, 429, TOO_MANY_OPEN)
    _open_by_client[peer] = _open_by_client.get(peer, 0) + 1
    try:
        await handle(reader, writer)
    finally:
        _open_by_client[peer] -= 1
        if _open_by_client[peer] <= 0:
            del _open_by_client[peer]


async def start(host="0.0.0.0", port=None):
    """The proxy's server: each request head at most HEADER_LIMIT bytes (asyncio's stream limit)."""
    return await asyncio.start_server(serve, host, PORT if port is None else port, limit=HEADER_LIMIT)


async def handle(reader, writer):
    try:
        head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), WAIT)
    except Exception:
        writer.close()
        return
    first, _, rest = head.partition(b"\r\n")
    parts = first.decode("latin-1").split()
    if len(parts) != 3:
        return await answer(writer, 400, "Bad Request")
    method, target, version = parts
    headers = headers_of(rest)
    local, peer = ends(writer)
    strict = local in STRICT
    browser = local in BROWSERS
    sandbox = local in SANDBOXES and not browser
    auth = "" if browser or sandbox else next((line.split(b":", 1)[1].decode("latin-1") for name, line in headers
                                               if name == "proxy-authorization"), "")
    agent = identity(local, peer, auth)
    if browser and agent is None:
        log("unknown-browser", method, peer)
        return await answer(writer, 403, UNKNOWN_BROWSER)
    if method.upper() == "CONNECT":
        host, port = split_authority(target, 443)
        wanted = 443
        request = b""
    elif target.lower().startswith("http://"):
        authority, _, path = target[7:].partition("/")
        host, port = split_authority(authority, 80)
        wanted = 80
        # the Host line is the requested host's, never the client's own (RFC 9112 §3.2.2; 27/10 audit: a registry
        # name in the request line, another site in Host, on a shared front)
        kept = b"".join(line + b"\r\n" for name, line in headers if name not in ("proxy-authorization",
                                                                                   "proxy-connection", "host"))
        named = normal(host) + (f":{port}" if port != 80 else "")
        request = f"{method} /{path} {version}\r\nHost: {named}\r\n".encode("latin-1") + kept + b"\r\n"
    else:
        return await answer(writer, 400, "Bad Request")
    host = normal(host)
    kind = never(host)
    if kind == "solver" or (kind == "check" and not browser):
        # a check is the person's to pass in the browser; a solving service, never (bot_hosts.rs)
        log(f"blocked ({'captcha-solving service' if kind == 'solver' else 'bot check'})", method, target,
            agent or peer)
        return await answer(writer, 403, SOLVER if kind == "solver" else BOT_CHECK)
    if sandbox and agent is None:
        if host in REGISTRIES:
            ask_who(peer)   # learnt for its next request; installs never wait
        else:
            # a sandbox just started: the bridge says whose it is (podman), its request waits a moment for it
            agent = await sandbox_known(peer)
            if agent is None:
                log("unknown-sandbox", method, f"{peer} {target}")
                return await answer(writer, 403, UNKNOWN_SANDBOX)
    if not allowed(host, port, wanted, agent, strict, browser):
        if agent is None and not auth and wanted == 443 and port == 443 and not browser and not sandbox:
            # a client that sends its credentials only when asked (the registries need none)
            log("ask-credentials", method, target)
            return await answer(writer, 407, "Proxy Authentication Required",
                                'Proxy-Authenticate: Basic realm="bipagents"\r\n')
        log("blocked", method, target, agent)
        return await answer(writer, 403, refusal(agent, strict, wanted, port))
    counted = agent is not None and not connector(agent)
    # the registries' budget is the sandbox's, credentials or not: its agent's and its address's together
    senders = (agent, "@" + peer) if agent is not None else ("@" + peer,)
    over = registry_over(senders) if host in REGISTRIES else None
    if over:
        log(f"blocked (registry sending limit, {over})", method, target, agent or senders[-1])
        return await answer(writer, 403, REGISTRY_DAY if over == "day" else REGISTRY_HOUR)
    if counted and host not in REGISTRIES and blocked_name(host):
        log("blocked (blocklist)", method, target, agent)
        return await answer(writer, 403, BLOCKED)
    if counted and download_over(agent):
        log("blocked (download limit)", method, target, agent)
        return await answer(writer, 403, DOWNLOADS)
    if counted and host not in REGISTRIES and danger_name(host):
        log("blocked (danger list)", method, target, agent)
        return await answer(writer, 403, DANGER)
    if counted and host not in REGISTRIES and suspect_name(host):
        log("blocked (encoded name)", method, target, agent)
        return await answer(writer, 403, SUSPECT_NAME)
    if agent is not None and too_many_connections(agent):
        log("blocked (connections per minute)", method, target, agent)
        return await answer(writer, 429, CONNECTIONS)
    if phone_exit(host, agent):
        if wanted != 443:
            log("blocked (phone exit: HTTPS only)", method, target, agent)
            return await answer(writer, 403, NOT_HTTPS)
        try:
            up_reader, up_writer = await connect_phone(host, port, agent)
        except PhoneRefused as exc:
            status, reason = phone_answer(str(exc))
            log(f"blocked (phone exit: {exc})", method, target, agent)
            return await answer(writer, status, reason)
        log("allowed (phone exit)", method, target, agent)
        return await tunnel(reader, writer, up_reader, up_writer, method, target, agent, host, b"", counted, browser,
                            senders)
    addresses = await resolve(host, port)
    if addresses == []:
        log("blocked-address", method, target, agent)
        return await answer(writer, 403, PRIVATE)
    if addresses is None:
        # the reason is in the client's error (« 502 Bad Gateway (site name not found) »), so the agent says it
        log("failed (name not found)", method, target, agent)
        return await answer(writer, 502, "Bad Gateway (site name not found)")
    try:
        up_reader, up_writer = await connect(addresses, port)
    except Exception as exc:
        log(f"failed ({type(exc).__name__}: {str(exc)[:120]})", method, target, agent)
        return await answer(writer, 502, "Bad Gateway (site unreachable)")
    log("allowed", method, target, agent)
    return await tunnel(reader, writer, up_reader, up_writer, method, target, agent, host, request, counted, browser,
                        senders)


async def tunnel(reader, writer, up_reader, up_writer, method, target, agent, host, request, counted, browser,
                 senders=None):
    """The client's stream to the site (or the phone exit's), counted and guarded."""
    registry = senders if senders and normal(host) in REGISTRIES and not connector(agent) else None
    guard = Guard(agent if counted else None, host, registry) if counted or registry else None
    for side in (writer, up_writer):
        try:
            side.transport.set_write_buffer_limits(high=WRITE_BUFFER)
        except Exception:
            pass
    entry = [agent, normal(host), phone_exit(host, agent), writer, up_writer]
    _open_tunnels.append(entry)
    try:
        await carry(reader, writer, up_reader, up_writer, method, target, agent, request, guard)
    finally:
        if entry in _open_tunnels:
            _open_tunnels.remove(entry)


def switch_tunnels():
    """The tunnels whose way changed (a site now through the phone, or no longer) closed: the browser opens new ones,
    which go the new way. Never a site of the phone left on the datacenter."""
    for entry in list(_open_tunnels):
        agent, host, phone, writer, up_writer = entry
        if agent is not None and phone_exit(host, agent) != phone:
            log("closed (phone exit switched)", "CONNECT", f"{host}:443", agent)
            close(up_writer)
            close(writer)
            _open_tunnels.remove(entry)


async def keep_switching():
    while True:
        await asyncio.sleep(1)
        try:
            switch_tunnels()
        except Exception as exc:   # never the proxy down for this
            print(f"switch_tunnels: {exc!r}", flush=True)


async def carry(reader, writer, up_reader, up_writer, method, target, agent, request, guard):
    if request:
        if guard is not None and not guard.sending(request) and guard.cut == "registry":
            close(up_writer)
            over = registry_over(guard.registry)
            return await answer(writer, 403, REGISTRY_DAY if over == "day" else REGISTRY_HOUR)
        up_writer.write(request)
    else:
        writer.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
    started = time.time()
    await asyncio.gather(pipe_up(reader, up_writer, writer, guard), pipe_down(up_reader, writer, up_writer, guard))
    if guard is not None:
        log(f"closed up={guard.up} down={guard.down} secs={int(time.time() - started)}", method,
            target, agent)


# --- what it counted -----------------------------------------------------------------------------------------------

def usage():
    """Today's counts per agent, for the bridge."""
    day = today()
    agents = {name: {"sent": e["sent"], "received": e["received"], "connections": e["connections"]}
              for name, e in _days.items() if e["day"] == day}
    return {"day": day, "at": int(time.time()), "agents": agents}


def write_json(path, value):
    if not path:
        return
    tmp = path + ".part"
    try:
        try:
            os.unlink(tmp)
        except FileNotFoundError:
            pass
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        try:
            os.write(fd, (json.dumps(value) + "\n").encode("utf-8"))
        finally:
            os.close(fd)
        os.replace(tmp, path)
    except OSError:
        pass


def write_usage():
    write_json(USAGE, usage())


def counts_state():
    """What a restart must not forget: today's totals per agent, the registries' windows."""
    now, day = time.time(), today()
    return {"v": 1, "day": day, "at": int(now),
            "days": {a: e for a, e in _days.items() if e["day"] == day},
            "registries": {s: w for s, w in _registries.items() if w[2] == day}}


_saved = {"body": None}


def save_counts():
    """Written only when something moved since the last write (an idle place does not touch the file: the backups
    look at it, 11/11 review B-2)."""
    state = counts_state()
    body = json.dumps({k: v for k, v in state.items() if k != "at"}, sort_keys=True)
    if body == _saved["body"]:
        return
    _saved["body"] = body
    write_json(COUNTS, state)


def same_kind(value, default):
    """A saved value of the field's kind (a number for a number, a flag for a flag, a day for a day)."""
    if isinstance(default, bool) or isinstance(value, bool):
        return isinstance(default, bool) and isinstance(value, bool)
    if isinstance(default, (int, float)):
        return isinstance(value, (int, float))
    return type(value) is type(default)


def load_counts():
    """The counts a previous run of the proxy wrote today, if any (a broken file: none)."""
    try:
        with open(COUNTS, encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError):
        return
    if not isinstance(data, dict) or data.get("v") != 1 or data.get("day") != today():
        return
    for agent, saved in (data.get("days") or {}).items():
        if isinstance(saved, dict):
            entry = new_day(today(), time.time())
            entry.update({k: v for k, v in saved.items() if k in entry and same_kind(v, entry[k])})
            _days[agent] = entry
    for sender, window in (data.get("registries") or {}).items():
        if isinstance(window, list) and len(window) == 4:
            _registries[sender] = window
    log(f"counts restored ({len(_days)} agents, written at {data.get('at')})", "START", COUNTS)


async def keep_counts():
    while True:
        await asyncio.sleep(COUNTS_EVERY)
        save_counts()


async def keep_usage():
    while True:
        await asyncio.sleep(USAGE_EVERY)
        write_usage()


def refresh_browser_neighbors():
    """A replacement keeps its IP but gets a new MAC. Chrome's container may still use the old MAC for
    tens of seconds. An empty datagram to the local discard port makes Linux ask each browser for its
    address by ARP, updating the browser's entry for us too. No raw socket or network capability needed."""
    for local in BROWSERS:
        try:
            network = ipaddress.IPv4Interface(local + "/24").network
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_DONTROUTE, 1)
                sock.bind((local, 0))
                sock.setblocking(False)
                for address in load_policy()["browsers"]:
                    try:
                        peer = ipaddress.IPv4Address(address)
                        # Only assigned browser slots on this link (send_guard.rs browser_ip), never a name.
                        if peer in network and 10 <= peer.packed[-1] <= 250:
                            sock.sendto(b"", (str(peer), 9))
                    except (ValueError, OSError):
                        continue
        except (ValueError, OSError):
            pass  # best effort: never prevent the listener from starting


async def main():
    load_counts()
    server = await start()
    refresh_browser_neighbors()
    print(f"agents' proxy on :{PORT}, registries: {', '.join(sorted(REGISTRIES))}; agents from "
          f"{POLICY or 'nowhere'}; open, known-bad sites refused", flush=True)
    loop = asyncio.get_running_loop()
    loop.create_task(keep_usage())
    loop.create_task(keep_counts())
    if EXIT_SOCK:
        loop.create_task(keep_switching())
    stopped = loop.create_future()
    for sig in (signal.SIGTERM, signal.SIGINT):
        loop.add_signal_handler(sig, lambda: stopped.done() or stopped.set_result(None))
    async with server:
        await stopped
        # a clean stop (podman stop): the counts kept for the next start, at once, then out — leaving the block would
        # wait for every open connection since Python 3.12 (11/11 review S-1), until podman's SIGKILL
        save_counts()
        write_usage()
        os._exit(0)


if __name__ == "__main__":
    asyncio.run(main())
