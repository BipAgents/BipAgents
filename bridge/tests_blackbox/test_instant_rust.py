"""Instant replies across a real Rust turn, with a loopback model and search service."""
import http.server
import json
import threading
from contextlib import closing
from datetime import datetime, timezone

import pytest

from bbkit.servers import wait_until
from test_lab_pilot import get
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send
from test_timeline_window_tail import Phone

AGENT = "wellness"
FIRST = "train-first"
ADDED = "train-added"
EXTRA = "train-extra"


@pytest.mark.parametrize("scoped", [False, True])
@pytest.mark.parametrize("mode", ["steered", "queued"])
def test_rust_turn_keeps_each_instant_reply(bridges, scoped, mode):
    searching, release = threading.Event(), threading.Event()

    class Search(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            searching.set()
            assert release.wait(25)
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(b'{"results":[{"title":"Train","url":"https://example.test/t","content":"09:04"}]}')

    def model(body):
        if not body.get("stream"):
            return {"content": "I am checking the trains to Lyon."}
        if searching.is_set():
            return {"content": "The train leaves at 09:04."}
        calls = [{"name": "web_search", "arguments": {"query": "train to Lyon"}}]
        return {"tool_calls": [{"index": 0, "id": "tc_train", "type": "function",
                                "function": {"name": "tool_call", "arguments": json.dumps({"calls": calls})}}]}

    search = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Search)
    threading.Thread(target=search.serve_forever, daemon=True).start()
    fake = MockOpenAI(model).start()
    try:
        bridge = _setup_rust_bridge(bridges, fake.url, f"http://127.0.0.1:{search.server_port}")
        if scoped:
            bridge.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
            bridge.restart()
        thread = get(bridge, "/v1/threads/main", agent=AGENT)["id"]
        root = f"/v1/threads/{thread}"
        first = send(bridge, thread, FIRST, "Find the cheapest train to Lyon for Saturday.", instant_first=True)
        assert first.json()["state"] == "started" and searching.wait(10), first.text

        def kept():
            with closing(bridge.db()) as db:
                return dict(db.execute("SELECT client_id,text FROM thread_instant"))

        assert wait_until(lambda: FIRST in kept(), timeout=5), (kept(), bridge.log_tail(12))
        added = send(bridge, thread, ADDED, "Before noon please", after=mode == "queued")
        assert added.json()["state"] == mode, added.text
        assert wait_until(lambda: ADDED in kept(), timeout=5), (kept(), bridge.log_tail(12))
        clients = [FIRST, ADDED]
        if mode == "steered":
            extra = send(bridge, thread, EXTRA, "No connections please")
            assert extra.json()["state"] == "steered", extra.text
            clients.append(EXTRA)
            # A second line during the same tool call, without waiting out the 20 s throttle.
            with closing(bridge.db()) as db, db:
                db.execute("INSERT INTO thread_instant(agent,client_id,thread_id,text,by_model,created_at) VALUES(?,?,?,?,1,?)",
                           (AGENT, EXTRA, thread, "Direct trains only.", datetime.now(timezone.utc).isoformat()))

        lines = kept()
        before = page(bridge, thread)
        live = get(bridge, root + "/changes", agent=AGENT) if scoped else before
        release.set()

        def finished():
            current = page(bridge, thread)
            return current["pending"]["run"] is None and any(
                i.get("client_id") == ADDED and i["id"].startswith("m_") for i in current["items"])

        assert wait_until(finished, timeout=15), page(bridge, thread)
        # Reopen from the cached page, as well as reading a fresh page on a second device.
        phone = Phone(bridge, thread)
        phone.merge(before, "window")
        last = phone.items[-1]
        phone.merge(page(bridge, thread, after=last["cursor"], join_id=last["id"]), "end")
        fresh = page(bridge, thread)["items"]
        assert [i["id"] for i in phone.items] == [i["id"] for i in fresh]
        for items in (phone.items, fresh):
            assert not any(i["id"].startswith("s_") for i in items)
            for client in clients:
                anchor, = [i for i in items if client in [i.get("client_id"), *i.get("joined", [])]]
                assert anchor["role"] == "person" and anchor["id"].startswith("m_")
                line, = [i for i in items if i["id"] == "i_" + client]
                assert line["instant"] and line["answers"] == client and line["text"] == lines[client]
                assert bool(line.get("first")) == (client == FIRST)
                offset = 2 if client == EXTRA and not scoped else 1
                assert items.index(line) == items.index(anchor) + offset, items
        if scoped:
            delta = get(bridge, root + "/changes", agent=AGENT, since=live["sync_cursor"], compact=1)
            assert delta["order"] == [i["id"] for i in fresh]
            assert not any(key.startswith("i_") for key in delta["removed"])
        for window in (before, live):
            items = window["items"]
            assert [i["answers"] for i in items if i.get("instant")] == clients, items
            if mode == "steered":
                for client in (ADDED, EXTRA):
                    anchor, = [i for i in items if i["id"] == "s_" + client]
                    assert anchor["sending"] and items[items.index(anchor) + 1]["id"] == "i_" + client
                    if scoped:
                        assert anchor["added_during_run"]
    finally:
        release.set()
        fake.stop()
        search.shutdown()
        search.server_close()
