"""« Se connecter avec… » on the Rust engine, end to end: a service (a fake one: its sign-in and its MCP address) that
refuses every call without its current access token. The agent gets its tools once connected, calls one, goes on after
the bridge renewed the token (in the same turn too), and loses them once disconnected. A service whose key is in its
headers (GitHub, Home Assistant, one written by hand) works beside it."""
import json
import re
import time

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_connections import FakeService, sign_in
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send


class Service(FakeService):
    """FakeService whose /mcp answers only with the token of now, and /by-key only with the key « key-1 »."""

    def __init__(self):
        self.seen = []   # (path, method, authorization, accepted)
        self.sessions = set()   # /by-key's own, gone when it restarts
        super().__init__()

    def _handler(self):
        fake = self

        class Handler(super()._handler()):
            def do_POST(self):
                if self.path not in ("/mcp", "/by-key"):
                    return super().do_POST()
                asked, given = self.body(), self.headers.get("authorization") or ""
                wanted = "Bearer key-1" if self.path == "/by-key" else f"Bearer at-{fake.generation}"
                fake.seen.append((self.path, asked["method"], given, given == wanted))
                if given != wanted:
                    return self.send(401, {"error": "invalid_token"})
                headers = []
                if self.path == "/by-key" and asked["method"] == "initialize":
                    fake.sessions.add(f"session-{len(fake.seen)}")
                    headers = [("mcp-session-id", f"session-{len(fake.seen)}")]
                elif self.path == "/by-key" and self.headers.get("mcp-session-id") not in fake.sessions:
                    return self.send(404, {"jsonrpc": "2.0", "id": asked["id"], "error": {"code": -32001, "message": "Session not found"}})
                result = {"initialize": {"protocolVersion": "2025-03-26", "capabilities": {}, "serverInfo": {"name": "x"}},
                          "tools/list": {"tools": [{"name": "search", "description": "Search the pages.",
                                                    "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}},
                                                    "annotations": {"readOnlyHint": True}}]},
                          "tools/call": {"content": [{"type": "text", "text": f"PAGE-{fake.generation}"}]}}[asked["method"]]
                self.send(200, {"jsonrpc": "2.0", "id": asked["id"], "result": result}, headers)

        return Handler


def test_a_connected_service_works_until_it_is_disconnected(bridges):
    service, calls = Service(), []
    service.expires_in = 312   # renewed once it has less than 300 s left

    def answer(request):
        if not request.get("stream") or not calls:
            return {"content": "Fait."}
        name = calls.pop(0)
        if name == "renewed":
            assert wait_until(lambda: service.generation == 2, timeout=60)
            time.sleep(1)   # its new token handed over
            name = calls.pop(0)
        return {"tool_calls": [{"index": 0, "id": f"tc_{len(service.seen)}", "type": "function",
                                "function": {"name": name, "arguments": json.dumps({"q": "devis"})}}]}

    model = MockOpenAI(answer).start()

    def prepare(b):
        b.config["hermes"]["isolated"] = b.config["agents"]["Wellness"]["isolated"] = True
        hub = b.config["agents"]["Wellness"]["hermes_url"].split("/p/")[0]   # one of this install's own agents
        b.config["hermes"].update(hub_url=hub, bin=str(bridges.fakebin / "hermes"))
        b.config["agents"]["Wellness"]["hermes_url"] = hub + "/p/wellness"
        b.config["connections"] = {"urls": {"notion": f"{service.base}/mcp"}, "refresh_seconds": 1}
        folder = next((b.root).rglob("profiles/wellness/config.yaml")).parent
        with (folder / "config.yaml").open("a") as out:   # as services.rs `add` writes one with a key
            out.write(f"  keyed:\n    url: {service.base}/by-key\n    headers:\n      Authorization: Bearer ${{KEYED}}\n"
                      "    trust: untrusted\n")
        with (folder / ".env").open("a") as out:
            out.write("KEYED=key-1\n")

    try:
        bridge = _setup_rust_bridge(bridges, model.url, prepare=prepare)
        thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]

        def ask(key, *tools):
            before = len(model.calls)
            calls[:] = tools
            assert send(bridge, thread, "connection-" + key, "Cherche le devis").status_code == 200
            assert wait_until(lambda: len(model.calls) > before and not calls
                              and page(bridge, thread)["pending"]["run"] is None, timeout=90)
            return [c for c in model.calls[before:] if c.get("stream")]

        first = ask("before", "mcp__keyed__search")
        assert "mcp__notion__search" not in json.dumps(first[0]) and "PAGE-0" in json.dumps(first[-1]["messages"]), service.seen
        service.sessions.clear()   # it restarted: its tool works all the same, in a new session
        assert "PAGE-0" in json.dumps(ask("restarted", "mcp__keyed__search")[-1]["messages"][-3:]), service.seen
        _, back = sign_in(bridge, service, agents=["wellness"])
        done = bridge.post("/v1/connections/callback", headers=AUTH, json={"url": back})
        assert done.status_code == 200 and done.json()["state"] == "connected", done.text
        turn = ask("connected", "mcp__notion__search", "renewed", "mcp__notion__search")
        assert "mcp__notion__search" in json.dumps(turn[0]["tools"]) + json.dumps(turn[0]["messages"]), service.seen
        said = json.dumps(turn[-1]["messages"])
        assert "PAGE-1" in said and "PAGE-2" in said, (service.seen, said[-1500:])
        assert "PAGE-2" in json.dumps(ask("after", "mcp__notion__search")[-1]["messages"][-3:]), service.seen
        assert all(ok for path, _, _, ok in service.seen), service.seen
        assert bridge.delete("/v1/connections/notion", headers=AUTH).status_code == 200
        gone = ask("gone")
        assert "mcp__notion__search" not in json.dumps(gone[0]["tools"]), "its tools left"
        log = bridge.log_path.read_text()
        assert not re.findall(r"\b(?:at|rt|key)-\d\b", log)
    finally:
        model.stop()
        service.close()
