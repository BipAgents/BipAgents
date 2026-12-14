"""Adapter for the original pytest assertions. EGRESS_TEST_BIN is cargo test's executable.
Only the test build understands stdin commands or connects to a local stand-in site."""
import json
import os
import socket
import subprocess
import weakref
from contextlib import ExitStack
from types import SimpleNamespace


def command():
    return [os.environ["EGRESS_TEST_BIN"], "--exact", "tests::python_driver", "--nocapture"]


def stop(proc):
    proc.stdin.close()
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()


class Relay:
    socket = socket

    def __init__(self):
        self.proc = subprocess.Popen(command(), env=dict(os.environ, EGRESS_FIXTURE="1"), text=True,
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        weakref.finalize(self, stop, self.proc)
        (self.HEADER_LIMIT, self.MAX_OPEN_PER_CLIENT, self.MAX_OPEN_TOTAL, self.WRITE_BUFFER,
         self.DANGER, self.BOT_CHECK, body, hour, day) = self.call("constants")
        self.BODIES = {self.BOT_CHECK: body}
        self.LIMITS = {"registry_hour": hour, "registry_day": day}
        self.site = None
        self.connect = None
        self._open_tunnels = []

    def call(self, *args):
        self.proc.stdin.write(json.dumps(args) + "\n")
        self.proc.stdin.flush()
        for line in self.proc.stdout:
            if line.startswith("RESULT "):
                return json.loads(line[7:])
        raise RuntimeError(f"Rust fixture exited ({self.proc.poll()}) during {args[0]}")

    def refresh_browser_neighbors(self):
        # Rust supplies the socket options, local address, payload and peers. Return each
        # result to the Rust loop, including the first simulated unreachable browser.
        with ExitStack() as stack:
            print("NEIGHBORS", file=self.proc.stdin, flush=True)
            for line in self.proc.stdout:
                if line.startswith("RESULT "):
                    return
                if not line.startswith("SOCKET "):
                    continue
                op, data, target = json.loads(line[7:])
                try:
                    if op == "bind":
                        sock = stack.enter_context(self.socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
                        sock.bind(tuple(data))
                        sock.setsockopt(*target)
                        sock.setblocking(False)
                    else:
                        assert op == "sendto"
                        sock.sendto(bytes(data), tuple(target))
                except OSError:
                    print("error", file=self.proc.stdin, flush=True)
                else:
                    print("ok", file=self.proc.stdin, flush=True)
        raise RuntimeError("Rust fixture exited during neighbor announcement")

    def __getattr__(self, name):
        if name in ("who", "limit", "public", "blocked_name", "danger_name", "suspect_name", "never", "phone_exit",
                    "day_of", "registry_over", "save_counts", "write_usage", "load_counts"):
            return lambda *args: self.call(name, *args)
        if name in ("_days", "_registries", "_open_by_client"):
            return self.call("open" if name == "_open_by_client" else name[1:])
        raise AttributeError(name)

    def allowed(self, host, port, wanted, agent=None, strict=False, browser=False):
        return self.call("allowed", host, port, wanted, agent, strict, browser)

    async def resolve(self, host, port):
        return self.call("resolve", host, port)

    async def start(self, host, port):
        port = self.call("start", self.site, self.MAX_OPEN_PER_CLIENT, self.MAX_OPEN_TOTAL, self.WRITE_BUFFER)
        # Keep the process alive for the assertions on its counters after through().
        return SimpleNamespace(sockets=[SimpleNamespace(getsockname=lambda: (host, port))], close=lambda: None)

    def switch_tunnels(self):
        for tunnel in self._open_tunnels.copy():
            agent, host, phone, client, site = tunnel
            if self.call("route_changed", host, agent, phone):
                client.close()
                site.close()
                self._open_tunnels.remove(tunnel)
