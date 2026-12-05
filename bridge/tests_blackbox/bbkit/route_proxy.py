"""The ways a phone reaches a home's bridge, as they are in real life (docs/release-journeys.md, « Conditions
réelles »): the bridge's tailnet address and its LAN door, each behind a TCP proxy this harness can break.

    proxy = RouteProxy(door_port=D).start()            # before the bridge: its door front on 127.0.0.1:D
    proxy.tailnet_target = ("127.0.0.1", bridge.port)  # the tailnet: `tailscale serve` → the bridge's plain HTTP
    proxy.door_target = ("127.0.0.2", D)               # the door: the bridge's own HTTPS door, bound on 127.0.0.2
    proxy.set(tailnet="down")                          # or GET <control>/route?tailnet=down&delay=3

The tailnet front (`http://localhost:<port>`, the bridge's `public_url` and the QR code's `bridgeURL`) has four states:
  - `up`: forwarded to the bridge;
  - `down`: every connection reset at once (Tailscale off on the phone: its name not found, its address refused);
  - `blackhole`: no connection ever made (a tailnet address with no route: the phone's SYN never answered, until its
    connect timeout). Done at user level: a listener with no room left (backlog 0, its one place taken by the proxy
    itself), so the kernel drops every SYN (Linux; through the iPhone's ssh tunnel the Mac's end accepts, then
    nothing ever comes: the app's read timeout instead);
  - `hang`: connections accepted and never answered (the request lines it swallows kept in `tailnet_paths`: what the
    app still asks there), e.g. to see which screens still ask the tailnet.
A change closes (down) or freezes (blackhole, hang) the connections already open, as a phone's kept-alive ones would be.
`tailnet_tls` (an SSLContext, `tailnet_certificate()`): the tailnet in HTTPS, ended here as `tailscale serve` ends it
(the iPhone takes an install's QR code only with an https address; the simulator trusts the test CA,
`xcrun simctl keychain … add-root-cert`); never before a `down` reset.

The door front (`https://127.0.0.1:<door>`, the QR code's `lan.url`; the certificate is the bridge's own, the apps pin
it) always forwards to the bridge's door. `delay` (seconds, both fronts): every request reaches the bridge that much
later, so every answer comes that much later: a slow bridge that is still alive. On the door, TLS's own handshake is
never delayed (its records read on the way: only the application data after the handshake is), so 3 s means 3 s per
answer, not 9 for a new connection.

The control port answers `GET /route` (the state: mode, delay, counters, the tailnet's swallowed paths) and
`GET /route?tailnet=up|down|blackhole|hang&delay=<s>&reset=1` (changes it, then the state). The phones' tests call it (the
iPhone's through the journeys' ssh tunnel). Linux only for the door: the bridge binds 127.0.0.2, which macOS lacks.
"""
from __future__ import annotations

import asyncio
import datetime
import json
import socket
import ssl
import struct
import threading
import time
import urllib.parse
from collections import deque
from typing import Optional, Tuple

from .servers import free_port

MODES = ("up", "down", "blackhole", "hang")
HANDSHAKE, APPLICATION = 0x16, 0x17


class _Delayed:
    """One direction of a connection: chunks written in order, each no sooner than `release` says."""

    def __init__(self, writer: asyncio.StreamWriter):
        self.writer = writer
        self.queue: asyncio.Queue = asyncio.Queue()
        self.last = 0.0
        self.task = asyncio.ensure_future(self._run())

    def put(self, data: bytes, delay: float) -> None:
        loop = asyncio.get_running_loop()
        at = max(loop.time() + max(delay, 0.0), self.last)
        self.last = at
        self.queue.put_nowait((at, data))

    def end(self) -> None:
        self.queue.put_nowait((self.last, None))

    async def _run(self) -> None:
        loop = asyncio.get_running_loop()
        try:
            while True:
                at, data = await self.queue.get()
                wait = at - loop.time()
                if wait > 0:
                    await asyncio.sleep(wait)
                if data is None:
                    if self.writer.can_write_eof():
                        self.writer.write_eof()
                    return
                self.writer.write(data)
                await self.writer.drain()
        except (ConnectionError, OSError, asyncio.CancelledError):
            return


class _TlsClientSide:
    """The client's records on a TLS connection: which of its bytes are TLS's own handshake (never delayed) and which
    carry a request (delayed). TLS 1.3 sends the client's Finished as application data: the client's first application
    record, when the server already sent one of its own (its encrypted handshake), is still the handshake."""

    def __init__(self):
        self.buffer = b""
        self.first_app_done = False
        self.server_sent_app = False
        self.plain: Optional[bool] = None   # not TLS at all: every chunk is a request

    def split(self, data: bytes):
        """[(bytes, delayed?)] in order, for the complete records so far (an incomplete one waits for its rest)."""
        if self.plain is None and data:
            self.plain = data[0] != HANDSHAKE
        if self.plain:
            return [(data, True)]
        self.buffer += data
        out = []
        while len(self.buffer) >= 5:
            kind = self.buffer[0]
            length = struct.unpack(">H", self.buffer[3:5])[0]
            if len(self.buffer) < 5 + length:
                break
            record, self.buffer = self.buffer[:5 + length], self.buffer[5 + length:]
            delayed = False
            if kind == APPLICATION:
                if not self.first_app_done and self.server_sent_app:
                    self.first_app_done = True   # TLS 1.3: the client's Finished
                else:
                    self.first_app_done = True
                    delayed = True
            out.append((record, delayed))
        return out


class _ServerWatch:
    """The server's first records, until one is application data (then everything passes as it is)."""

    def __init__(self, client_side: _TlsClientSide):
        self.side = client_side
        self.buffer = b""
        self.done = False

    def see(self, data: bytes) -> None:
        if self.done:
            return
        self.buffer += data
        while len(self.buffer) >= 5:
            kind = self.buffer[0]
            length = struct.unpack(">H", self.buffer[3:5])[0]
            if kind == APPLICATION:
                self.side.server_sent_app = True
                self.done = True
                self.buffer = b""
                return
            if len(self.buffer) < 5 + length:
                return
            self.buffer = self.buffer[5 + length:]


def tailnet_certificate(folder) -> Tuple[ssl.SSLContext, str]:
    """A test CA and its certificate for `localhost` (the tailnet front's HTTPS): the server context, the CA's PEM (what
    the phone is told to trust). 30 days, P-256, SHA-256: what iOS asks of a certificate under a root added by hand.
    Key identifiers on both (05/12): Python 3.13+ verifies with VERIFY_X509_STRICT, which refuses a certificate without
    an Authority Key Identifier (aibox's Python 3.14: « Missing Authority Key Identifier »)."""
    from pathlib import Path

    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID
    import ipaddress

    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    now = datetime.datetime.now(datetime.timezone.utc)
    ca_key = ec.generate_private_key(ec.SECP256R1())
    ca_name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "BipAgents journeys tailnet CA")])
    ca = (x509.CertificateBuilder().subject_name(ca_name).issuer_name(ca_name).public_key(ca_key.public_key())
          .serial_number(x509.random_serial_number()).not_valid_before(now - datetime.timedelta(days=1))
          .not_valid_after(now + datetime.timedelta(days=30))
          .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
          .add_extension(x509.SubjectKeyIdentifier.from_public_key(ca_key.public_key()), critical=False)
          .add_extension(x509.KeyUsage(digital_signature=True, key_cert_sign=True, crl_sign=True, content_commitment=False,
                                       key_encipherment=False, data_encipherment=False, key_agreement=False,
                                       encipher_only=False, decipher_only=False), critical=True)
          .sign(ca_key, hashes.SHA256()))
    key = ec.generate_private_key(ec.SECP256R1())
    leaf = (x509.CertificateBuilder().subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "localhost")]))
            .issuer_name(ca_name).public_key(key.public_key()).serial_number(x509.random_serial_number())
            .not_valid_before(now - datetime.timedelta(days=1)).not_valid_after(now + datetime.timedelta(days=30))
            .add_extension(x509.SubjectAlternativeName([x509.DNSName("localhost"),
                                                        x509.IPAddress(ipaddress.ip_address("127.0.0.1")),
                                                        x509.IPAddress(ipaddress.ip_address("::1"))]), critical=False)
            .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]), critical=False)
            .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
            .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), critical=False)
            .add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(ca_key.public_key()), critical=False)
            .sign(ca_key, hashes.SHA256()))
    pem = lambda c: c.public_bytes(serialization.Encoding.PEM)
    (folder / "tailnet.pem").write_bytes(pem(leaf) + pem(ca))
    (folder / "tailnet.key").write_bytes(key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                                                           serialization.NoEncryption()))
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.minimum_version = ssl.TLSVersion.TLSv1_2
    context.load_cert_chain(str(folder / "tailnet.pem"), str(folder / "tailnet.key"))
    return context, pem(ca).decode()


class RouteProxy:
    def __init__(self, door_port: Optional[int] = None, tailnet_tls: Optional[ssl.SSLContext] = None):
        self.tailnet_tls = tailnet_tls
        self.tailnet_port = free_port()
        self.door_port = door_port or free_port()
        self.control_port = free_port()
        self.tailnet_target: Optional[Tuple[str, int]] = None
        self.door_target: Optional[Tuple[str, int]] = None
        self.mode = "up"
        self.delay = 0.0
        self.counts = {"tailnet": 0, "tailnet_reset": 0, "tailnet_held": 0, "door": 0, "changes": 0}
        self.tailnet_paths: deque = deque(maxlen=300)
        self.events: deque = deque(maxlen=400)
        self._open = {}   # the tailnet connections forwarded now: id → (client writer, server writer, state)
        self._loop: Optional[asyncio.AbstractEventLoop] = None
        self._thread: Optional[threading.Thread] = None
        self._ready = threading.Event()
        self._servers = []
        self._full: list = []   # blackhole: the listener with no room left and its one queued connection

    # -- addresses ------------------------------------------------------------------------------------------------
    @property
    def tailnet_url(self) -> str:
        return f"{'https' if self.tailnet_tls else 'http'}://localhost:{self.tailnet_port}"

    @property
    def door_url(self) -> str:
        return f"https://127.0.0.1:{self.door_port}"

    @property
    def control_url(self) -> str:
        return f"http://127.0.0.1:{self.control_port}"

    # -- life -----------------------------------------------------------------------------------------------------
    def start(self) -> "RouteProxy":
        self._thread = threading.Thread(target=self._run, name="route-proxy", daemon=True)
        self._thread.start()
        if not self._ready.wait(10):
            raise RuntimeError("the route proxy did not start")
        return self

    def stop(self) -> None:
        """Every front closed, every connection dropped, the thread ended."""
        if not self._loop or not self._thread or not self._thread.is_alive():
            return

        async def shutdown():
            for server in self._servers:
                if server is not None:
                    server.close()
            for item in self._full:
                item.close()
            for task in asyncio.all_tasks():
                if task is not asyncio.current_task():
                    task.cancel()
            await asyncio.sleep(0)
            self._loop.stop()

        asyncio.run_coroutine_threadsafe(shutdown(), self._loop)
        self._thread.join(10)

    def _run(self) -> None:
        self._loop = asyncio.new_event_loop()
        asyncio.set_event_loop(self._loop)
        for port, handler in ((self.tailnet_port, self._tailnet), (self.door_port, self._door),
                              (self.control_port, self._control)):
            self._servers.append(self._loop.run_until_complete(
                asyncio.start_server(handler, "127.0.0.1", port, reuse_address=True)))
        self._ready.set()
        try:
            self._loop.run_forever()
        finally:
            pending = [t for t in asyncio.all_tasks(self._loop) if not t.done()]
            for task in pending:
                task.cancel()
            if pending:
                self._loop.run_until_complete(asyncio.gather(*pending, return_exceptions=True))
            self._loop.close()

    def note(self, what: str) -> None:
        self.events.append(f"{time.strftime('%H:%M:%S')} {what}")

    # -- state ----------------------------------------------------------------------------------------------------
    def set(self, tailnet: Optional[str] = None, delay: Optional[float] = None, reset: bool = False) -> dict:
        """From any thread: the tailnet's state and the delay; `reset` puts the counters and the paths back to zero."""
        if tailnet is not None and tailnet not in MODES:
            raise ValueError(f"tailnet: one of {MODES}, not {tailnet!r}")
        if self._loop and threading.current_thread() is not self._thread:
            return asyncio.run_coroutine_threadsafe(self._set(tailnet, delay, reset), self._loop).result(10)
        raise RuntimeError("RouteProxy.set from its own loop: await _set")

    async def _set(self, tailnet: Optional[str], delay: Optional[float], reset: bool) -> dict:
        if reset:
            for k in self.counts:
                self.counts[k] = 0
            self.tailnet_paths.clear()
        if delay is not None:
            self.delay = max(0.0, float(delay))
        if tailnet is not None and tailnet != self.mode:
            before, self.mode = self.mode, tailnet
            self.counts["changes"] += 1
            for client, server, state in list(self._open.values()):   # what is open now follows the change
                state["mode"] = tailnet
                if tailnet == "down":
                    _reset(client)
                    server.close()
            if tailnet == "blackhole":
                await self._tailnet_listener(full=True)
            elif before == "blackhole":
                await self._tailnet_listener(full=False)
        self.note(f"route: tailnet {self.mode}, delay {self.delay:g} s")
        return self.state()

    async def _tailnet_listener(self, full: bool) -> None:
        """The tailnet's port: the proxy's own listener, or (blackhole) one that answers no SYN at all."""
        for item in self._full:
            item.close()
        self._full = []
        tailnet = self._servers[0] if self._servers else None
        if tailnet is not None:
            tailnet.close()   # (never wait_closed: it waits for the connections open, frozen ones included)
            self._servers[0] = None
        if not full:
            self._servers[0] = await asyncio.start_server(self._tailnet, "127.0.0.1", self.tailnet_port, reuse_address=True)
            return
        listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(("127.0.0.1", self.tailnet_port))
        listener.listen(0)
        taken = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        taken.setblocking(False)
        taken.connect_ex(("127.0.0.1", self.tailnet_port))   # its one place: every SYN after it is dropped
        await asyncio.sleep(0.05)
        self._full = [taken, listener]

    def state(self) -> dict:
        return {"tailnet": self.mode, "delay": self.delay, "counts": dict(self.counts),
                "tailnet_paths": list(self.tailnet_paths), "tailnet_url": self.tailnet_url, "door_url": self.door_url}

    # -- the fronts -----------------------------------------------------------------------------------------------
    async def _tailnet(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        self.counts["tailnet"] += 1
        mode = self.mode
        if mode == "down" or not self.tailnet_target:
            self.counts["tailnet_reset"] += 1
            _reset(writer)
            return
        if self.tailnet_tls is not None:   # the tailnet's HTTPS ended here, as by `tailscale serve`
            try:
                await asyncio.wait_for(writer.start_tls(self.tailnet_tls), timeout=15)
            except (asyncio.TimeoutError, ssl.SSLError, ConnectionError, OSError):
                writer.close()
                return
        if mode in ("blackhole", "hang"):
            self.counts["tailnet_held"] += 1
            await self._swallow(reader, writer)
            return
        try:
            up_reader, up_writer = await asyncio.open_connection(*self.tailnet_target)
        except OSError:
            _reset(writer)
            return
        state = {"mode": "up"}
        self._open[id(state)] = (writer, up_writer, state)
        try:
            await self._pipe(reader, writer, up_reader, up_writer, tls=False, state=state, front="tailnet")
        finally:
            self._open.pop(id(state), None)

    async def _door(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        self.counts["door"] += 1
        if not self.door_target:
            _reset(writer)
            return
        try:
            up_reader, up_writer = await asyncio.open_connection(*self.door_target)
        except OSError:
            _reset(writer)
            return
        await self._pipe(reader, writer, up_reader, up_writer, tls=True, state={"mode": "up"}, front="door")

    async def _swallow(self, reader, writer, first: bytes = b"") -> None:
        """A black hole: read what comes (its request lines kept), answer nothing, until the client gives up."""
        seen = first
        try:
            while True:
                self._paths(seen, "held")
                seen = await asyncio.wait_for(reader.read(65536), timeout=900)
                if not seen:
                    break
        except (asyncio.TimeoutError, ConnectionError, OSError):
            pass
        finally:
            writer.close()

    def _paths(self, chunk: bytes, how: str) -> None:
        for line in chunk.split(b"\r\n")[:1]:
            words = line.split(b" ")
            if len(words) == 3 and words[2].startswith(b"HTTP/"):
                path = words[1].decode(errors="replace").split("?")[0]
                self.tailnet_paths.append(f"{time.strftime('%H:%M:%S')} {how} {words[0].decode(errors='replace')} {path}")

    async def _pipe(self, reader, writer, up_reader, up_writer, tls: bool, state: dict, front: str) -> None:
        client_side = _TlsClientSide() if tls else None
        watch = _ServerWatch(client_side) if tls else None
        to_server = _Delayed(up_writer)

        async def upward():
            try:
                while True:
                    data = await reader.read(65536)
                    if state["mode"] in ("blackhole", "hang"):   # frozen: the rest swallowed, nothing answered
                        await self._swallow(reader, writer, data)
                        return
                    if not data:
                        break
                    if front == "tailnet":
                        self._paths(data, "up")
                    if client_side is None:
                        to_server.put(data, self.delay)
                    else:
                        for piece, delayed in client_side.split(data):
                            to_server.put(piece, self.delay if delayed else 0.0)
            except (ConnectionError, OSError):
                pass
            to_server.end()

        async def downward():
            try:
                while True:
                    data = await up_reader.read(65536)
                    if not data:
                        break
                    if state["mode"] != "up" and front == "tailnet":
                        return   # frozen or cut: nothing more reaches the phone
                    if watch is not None:
                        watch.see(data)
                    writer.write(data)
                    await writer.drain()
            except (ConnectionError, OSError):
                pass
            try:
                if state["mode"] == "up":
                    writer.close()
            except OSError:
                pass

        await asyncio.gather(upward(), downward(), return_exceptions=True)
        try:
            up_writer.close()
        except OSError:
            pass

    # -- the control port -----------------------------------------------------------------------------------------
    async def _control(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), timeout=10)
            target = head.split(b"\r\n", 1)[0].split(b" ")[1].decode()
            parsed = urllib.parse.urlparse(target)
            query = dict(urllib.parse.parse_qsl(parsed.query))
            code, body = 200, {}
            if parsed.path != "/route":
                code, body = 404, {"error": "GET /route[?tailnet=up|down|blackhole&delay=<s>&reset=1]"}
            elif query.get("tailnet") is not None and query["tailnet"] not in MODES:
                code, body = 400, {"error": f"tailnet: one of {MODES}"}
            else:
                try:
                    body = await self._set(query.get("tailnet"), float(query["delay"]) if "delay" in query else None,
                                           query.get("reset") == "1")
                except ValueError as exc:
                    code, body = 400, {"error": str(exc)}
            data = json.dumps(body).encode()
            writer.write(b"HTTP/1.1 %d OK\r\nContent-Type: application/json\r\nContent-Length: %d\r\n"
                         b"Connection: close\r\n\r\n" % (code, len(data)) + data)
            await writer.drain()
        except (asyncio.TimeoutError, asyncio.IncompleteReadError, ConnectionError, OSError, IndexError):
            pass
        finally:
            writer.close()


def _reset(writer: asyncio.StreamWriter) -> None:
    """Closes with a TCP reset (SO_LINGER 0): « refused » at once, never a slow close."""
    sock = writer.get_extra_info("socket")
    try:
        if sock is not None:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
        writer.transport.abort()
    except OSError:
        writer.close()
