"""The Bip's 👀 on a message sent while it works (threads/eyes.rs, Alex 21/12: « ok for 👀 when I add a message while it
works »), for an app that draws reactions: at once, instead of the sentence of instant_reply.rs, on the message as it is
being sent and then as it is stored, gone when the turn that takes it ends, however it ends. An older app keeps its
sentence."""
import http.server
import io
import json
import os
import signal
import threading
import time
import zipfile

import pytest

from bbkit.common import AUTH, run_has, sse
from bbkit.servers import wait_until
import test_agent_queue as queues
import test_instant_reply as old
import test_rooms as rooms
import test_shared_agents as shared
from test_lab_pilot import get
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send

AGENT = "wellness"
EYES = {"author": "agent:wellness", "name": "Wellness", "emoji": "👀"}
FIRST, ADDED, LATER = "eyes-first", "eyes-added", "eyes-later"


def read(bridge, thread, **extra):
    return page(bridge, thread, reply_react=1, **extra)


def rows(view, client):
    return [i for i in view["items"] if i.get("role") == "person" and client in [i.get("client_id"), *i.get("joined", [])]]


def signs(view, client):
    [row] = rows(view, client)
    return row.get("reactions", [])


class Desk:
    """A real turn of the Rust engine: a search held until `found`, then the model's last words held until `said`."""

    def __init__(self, bridges, lab=True, answers=None):
        self.searching, self.found = threading.Event(), threading.Event()
        self.thinking, self.said = threading.Event(), threading.Event()
        self.answers, self.streams, self.lines = answers or {}, [], []
        desk = self

        class Search(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                desk.searching.set()
                desk.found.wait(25)
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"results":[{"title":"Train","url":"https://example.test/t","content":"09:04"}]}')

        self.search = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Search)
        threading.Thread(target=self.search.serve_forever, daemon=True).start()
        self.model = MockOpenAI(self.reply).start()
        self.bridge = _setup_rust_bridge(bridges, self.model.url, f"http://127.0.0.1:{self.search.server_port}")
        if lab:
            self.bridge.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
            self.bridge.restart()
        self.thread = get(self.bridge, "/v1/threads/main", agent=AGENT)["id"]

    def reply(self, body):
        if not body.get("stream"):
            self.lines.append(json.dumps(body, ensure_ascii=False))
            return {"content": "I am checking the trains to Lyon."}
        self.streams.append(json.dumps(body, ensure_ascii=False))
        n = len(self.streams)
        if n == 1:
            calls = [{"name": "web_search", "arguments": {"query": "train to Lyon"}}]
            return {"tool_calls": [{"index": 0, "id": "tc_train", "type": "function",
                                    "function": {"name": "tool_call", "arguments": json.dumps({"calls": calls})}}]}
        if n == 2:
            self.thinking.set()
            self.said.wait(25)
        answer = self.answers.get(n, {"content": f"Answer {n}."})
        return answer() if callable(answer) else answer

    def begin(self, **extra):
        first = send(self.bridge, self.thread, FIRST, "Find the cheapest train to Lyon for Saturday.", reply_react=1, **extra)
        assert first.json()["state"] == "started" and self.searching.wait(15), (first.text, self.bridge.log_tail(12))

    def add(self, client=ADDED, words="Before noon please", **extra):
        answer = send(self.bridge, self.thread, client, words, reply_react=1, **extra)
        assert answer.status_code == 200, answer.text
        return answer.json()["state"]

    def view(self):
        return read(self.bridge, self.thread)

    def idle(self):
        view = self.view()
        return view["pending"]["run"] is None and not (view["pending"]["queue"] or {}).get("items")

    def close(self):
        self.found.set()
        self.said.set()
        self.model.stop()
        self.search.shutdown()
        self.search.server_close()


@pytest.fixture
def desk(bridges, request):
    made = []

    def make(**extra):
        made.append(Desk(bridges, **extra))
        return made[-1]
    yield make
    for one in made:
        one.close()


class Watch:
    """The page read without a pause: what a phone could see of one message, at any moment."""

    def __init__(self, desk, client):
        self.desk, self.client, self.seen, self.over = desk, client, [], threading.Event()
        self.reader = threading.Thread(target=self.run, daemon=True)
        self.reader.start()

    def run(self):
        while not self.over.is_set():
            view = self.desk.view()
            self.seen.append([(i["id"][:2], [r["emoji"] for r in i.get("reactions", [])]) for i in rows(view, self.client)])
            time.sleep(0.02)

    def stop(self):
        self.over.set()
        self.reader.join(20)
        steps = []
        for one in self.seen:
            if not steps or steps[-1] != one:
                steps.append(one)
        return steps


@pytest.mark.parametrize("lab", [False, True])
def test_a_message_added_to_the_turn_has_the_eyes_until_its_reply(desk, fakes, lab):
    d = desk(lab=lab)
    b = d.bridge
    assert b.post("/v1/devices", headers=AUTH, json={"token": rooms.TOKEN, "environment": "sandbox",
                                                     "agent_ids": [AGENT]}).is_success
    d.begin()
    assert d.add() == "steered"
    at = time.time()
    first = d.view()
    assert time.time() - at < 1.5
    [row] = rows(first, ADDED)
    assert row["id"] == f"s_{ADDED}" and row["sending"] and row["reactions"] == [EYES]
    assert signs(first, FIRST) == [], "the message that started the turn has none"
    if lab:
        window = get(b, f"/v1/threads/{d.thread}/changes", agent=AGENT)
        assert signs(window, ADDED) == [EYES]
    watch = Watch(d, ADDED)
    assert wait_until(lambda: watch.seen, timeout=5)
    d.found.set()
    assert d.thinking.wait(15)
    own = {"author": "person", "name": "Moi", "emoji": "👍"}
    if lab:
        # stored now, the turn still going on: the same sign on the stored row, the person's own beside it
        assert wait_until(lambda: rows(d.view(), ADDED)[0]["id"].startswith("m_"), timeout=10), d.view()["items"]
        row, = rows(d.view(), ADDED)
        assert row["reactions"] == [EYES] and row["added_during_run"]
        assert wait_until(lambda: watch.seen[-1] == [("m_", ["👀"])], timeout=5)
        assert b.post(f"/v1/threads/{d.thread}/reactions", headers=AUTH,
                      json={"agent": AGENT, "id": row["id"], "emoji": "👍"}).is_success
        assert signs(d.view(), ADDED) == [EYES, own]
        assert wait_until(lambda: watch.seen[-1] == [("m_", ["👀", "👍"])], timeout=5)
    else:
        # (without the durable receipts, the message keeps its `s_` item until the turn ends)
        assert signs(d.view(), ADDED) == [EYES]
    assert fakes.apns.payloads() == [], "a sign of work is no news"
    assert b.get("/v1/notifications/unread", headers=AUTH).json()["total"] == 0
    d.said.set()
    assert wait_until(d.idle, timeout=15)
    assert signs(d.view(), ADDED) == ([own] if lab else [])
    assert wait_until(lambda: watch.seen[-1][0][0] == "m_" and "👀" not in watch.seen[-1][0][1], timeout=5)
    steps = watch.stop()
    if lab:
        assert steps == [[("s_", ["👀"])], [("m_", ["👀"])], [("m_", ["👀", "👍"])], [("m_", ["👍"])]]
    else:
        assert steps[0] == [("s_", ["👀"])] and steps[-1] == [("m_", [])] and all(len(one) == 1 for one in steps), steps
    if lab:
        window = get(b, f"/v1/threads/{d.thread}/changes", agent=AGENT, since=window["sync_cursor"])
        assert signs(window, ADDED) == [own]
    # nothing asked, nothing said, nothing told
    assert not any("while you work" in body for body in d.lines)
    assert not any(i.get("instant") for i in d.view()["items"])
    assert "Before noon please" in d.streams[-1]
    assert not any(word in body for body in d.streams for word in ["👀", "bip:answered", "already answered"])
    with b.db() as db:
        assert not db.execute("SELECT * FROM thread_instant").fetchall()
        assert [r[0] for r in db.execute("SELECT emoji FROM bubble_signs")] == (["👍"] if lab else [])


@pytest.mark.parametrize("lab", [False, True])
def test_a_message_waiting_behind_the_turn_has_the_eyes_until_its_own_reply(desk, lab):
    """« Après »: there at once, through the turn it waits for and its own, then the Bip's own sign takes the place."""
    own, thinking = threading.Event(), threading.Event()

    def heart():
        thinking.set()
        own.wait(25)
        return {"tool_calls": [{"index": 0, "id": "react1", "type": "function",
                                "function": {"name": "respond", "arguments": json.dumps({"emoji": "❤️"})}}]}

    d = desk(lab=lab, answers={3: heart})
    try:
        d.begin()
        assert d.add(after=True) == "queued"
        row, = rows(d.view(), ADDED)
        assert row["id"] == f"s_{ADDED}" and row["queued"] and row["added_during_run"] and row["reactions"] == [EYES]
        assert not rows(page(d.bridge, d.thread), ADDED), "an app from before: only its queue, as today"
        watch = Watch(d, ADDED)
        assert wait_until(lambda: watch.seen, timeout=5)
        d.found.set()
        d.said.set()
        assert thinking.wait(20), d.bridge.log_tail(12)
        if lab:
            # (without the durable receipts, the message keeps its `s_` item until its turn ends)
            assert wait_until(lambda: rows(d.view(), ADDED)[0]["id"].startswith("m_"), timeout=10), d.view()["items"]
        assert signs(d.view(), ADDED) == [EYES] and signs(d.view(), FIRST) == []
        own.set()
        assert wait_until(d.idle, timeout=15)
        assert signs(d.view(), ADDED) == [{**EYES, "emoji": "❤️"}]
        assert wait_until(lambda: watch.seen[-1] == [("m_", ["❤️"])], timeout=5)
        steps = watch.stop()
        assert all(len(one) == 1 and len(one[0][1]) == 1 for one in steps), steps
        assert steps[0] == [("s_", ["👀"])] and steps[-1] == [("m_", ["❤️"])], steps
        assert not any("while you work" in body for body in d.lines)
        assert "bip:answered" not in d.streams[-1] and "👀" not in d.streams[-1]
    finally:
        own.set()


def test_a_bridge_killed_leaves_no_eyes(desk):
    d = desk()
    d.begin()
    assert d.add() == "steered"
    assert signs(d.view(), ADDED) == [EYES]
    os.killpg(d.bridge.process.pid, signal.SIGKILL)
    d.bridge.process.wait(timeout=5)
    d.bridge.start(write=False)
    view = d.view()
    assert view["pending"]["run"] is None
    assert not any(r["emoji"] == "👀" for i in view["items"] for r in i.get("reactions", []))


def test_the_first_message_keeps_its_line(desk):
    d = desk()
    d.begin(instant_first=True)
    assert wait_until(lambda: any(i["id"] == f"i_{FIRST}" for i in d.view()["items"]), timeout=6), d.view()["items"]
    assert signs(d.view(), FIRST) == [] and len(d.lines) == 1


@pytest.mark.parametrize("end", ["reply", "silence", "failed", "stop"])
def test_whatever_the_end_the_eyes_go(bridges, fakes, end):
    bridge, thread = old.setup(bridges, fakes)
    gate = threading.Event()
    last = {"reply": sse("run.completed", run_id="r1", output="Fini."), "silence": sse("run.completed", run_id="r1", output=""),
            "failed": sse("run.failed", run_id="r1", error="boom"), "stop": sse("run.cancelled", run_id="r1")}[end]
    fakes.hermes.runs["r1"] = [sse("run.started", run_id="r1"), sse("tool.started", run_id="r1", tool="create_page"), gate, last]
    look = lambda: read(bridge, thread, agent="coach")  # noqa: E731
    old.send(bridge, thread, "eyes-end-01", "Trouve-moi un dentiste à Lyon", reply_react=1)
    assert run_has(bridge, "r1", "tool.started", agent="coach")
    assert old.send(bridge, thread, "eyes-end-02", "le samedi", reply_react=1)["state"] == "steered"
    assert fakes.hermes.steers[-1]["body"]["input"] == "le samedi", "no note for the agent"
    assert signs(look(), "eyes-end-02") == [{"author": "agent:coach", "name": "Coach", "emoji": "👀"}]
    assert rows(look(), "eyes-end-01")[0].get("reactions") is None
    if end == "stop":
        assert bridge.post(f"/v1/threads/{thread}/stop", headers=AUTH, json={"agent": "coach"}).json()["stopped"]
    gate.set()
    assert wait_until(lambda: look()["pending"]["run"] is None, timeout=15)
    assert signs(look(), "eyes-end-02") == []


def test_a_message_cancelled_or_held_in_the_queue_loses_them(bridges, fakes):
    bridge, thread = old.setup(bridges, fakes)
    gate, second = threading.Event(), threading.Event()
    fakes.hermes.runs["r1"] = [sse("run.started", run_id="r1"), sse("tool.started", run_id="r1", tool="create_page"), gate,
                               sse("run.cancelled", run_id="r1")]
    fakes.hermes.runs["r2"] = [sse("run.started", run_id="r2"), second, sse("run.completed", run_id="r2", output="Voilà.")]
    look = lambda: read(bridge, thread, agent="coach")  # noqa: E731
    eyes = lambda client: [r["emoji"] for i in rows(look(), client) for r in i.get("reactions", [])]  # noqa: E731
    queue = lambda: bridge.get("/v1/agents/coach/queue", headers=AUTH).json()  # noqa: E731
    old.send(bridge, thread, "eyes-hold-1", "Compare trois écoles", reply_react=1)
    assert run_has(bridge, "r1", "tool.started", agent="coach")
    for client in ["eyes-hold-2", "eyes-hold-3"]:
        assert old.send(bridge, thread, client, f"Ensuite {client}", reply_react=1, after=True)["state"] == "queued"
        assert eyes(client) == ["👀"]
    first = queue()["items"][0]["id"]
    assert bridge.delete(f"/v1/agents/coach/queue/{first}", headers=AUTH).status_code == 200
    assert eyes("eyes-hold-2") == [] and eyes("eyes-hold-3") == ["👀"]
    # stopped: nothing goes on, the message waits for the person
    assert bridge.post(f"/v1/threads/{thread}/stop", headers=AUTH, json={"agent": "coach"}).json()["stopped"]
    gate.set()
    assert wait_until(lambda: look()["pending"]["run"] is None and queue()["paused"], timeout=15)
    assert len(rows(look(), "eyes-hold-3")) == 1 and eyes("eyes-hold-3") == []
    # taken again: the sign is back until its reply
    bridge.post("/v1/agents/coach/queue/resume", headers=AUTH)
    assert wait_until(lambda: "r2" in fakes.hermes.started and not queue()["items"], timeout=15)
    assert "bip:answered" not in queues.words_of(fakes.hermes.started["r2"]["input"])
    assert eyes("eyes-hold-3") == ["👀"]
    second.set()
    assert wait_until(lambda: look()["pending"]["run"] is None, timeout=15)
    assert eyes("eyes-hold-3") == []


def test_an_app_from_before_keeps_its_sentence(bridges, fakes):
    """Read by a newer app too: the sentence, never both."""
    bridge, thread = old.setup(bridges, fakes)
    gate = threading.Event()
    old.busy_turn(fakes, gate)
    old.send(bridge, thread, "eyes-old-01", "Trouve-moi un dentiste à Lyon")
    assert run_has(bridge, "r1", "tool.started", agent="coach")
    read(bridge, thread, agent="coach")
    assert old.send(bridge, thread, "eyes-old-02", "le samedi")["state"] == "steered"
    assert old.MARK in fakes.hermes.steers[-1]["body"]["input"]
    assert wait_until(lambda: old.instant(bridge, thread, "eyes-old-02"), timeout=5)
    # and a newer one's message beside it: 👀, no second sentence; the older app sees neither
    assert old.send(bridge, thread, "eyes-new-01", "le matin", reply_react=1)["state"] == "steered"
    view = read(bridge, thread, agent="coach")
    assert signs(view, "eyes-old-02") == [] and signs(view, "eyes-new-01")[0]["emoji"] == "👀"
    assert [i["answers"] for i in view["items"] if i.get("instant")] == ["eyes-old-02"]
    assert not any("reactions" in i for i in old.page(bridge, thread)["items"])
    gate.set()


def test_a_relative_reading_and_the_export_never_have_them(bridges, fakes):
    a, b = shared.alex_and_marie(bridges, fakes)
    shared.share(a, b)
    assert b.post("/v1/shared-agents/cuisine__alex/add", headers=AUTH).status_code == 200
    thread = a.get("/v1/threads/main", headers=AUTH, params={"agent": "cuisine"}).json()["id"]
    gate = threading.Event()
    fakes.hermes.runs["r1"] = [sse("run.started", run_id="r1"), sse("tool.started", run_id="r1", tool="create_page"), gate,
                               sse("run.completed", run_id="r1", output="Une soupe.")]
    mine = {"agent_name": "cuisine", "reply_react": 1}
    try:
        old.send(a, thread, "eyes-share-1", "Et dimanche ?", **mine)
        assert run_has(a, "r1", "tool.started", agent="cuisine")
        assert old.send(a, thread, "eyes-share-2", "sans viande", **mine)["state"] == "steered"
        assert signs(read(a, thread, agent="cuisine"), "eyes-share-2")[0]["emoji"] == "👀"
        hers = b.get(f"/v1/threads/{thread}/timeline", headers=AUTH, params={**shared.SHARED, "reply_react": 1})
        assert "sans viande" in hers.text or "dimanche" in hers.text, hers.text
        assert "👀" not in hers.text and "\\ud83d\\udc40" not in hers.text
        plan = a.post("/v1/export", headers=AUTH, json={"lang": "fr"})
        assert plan.status_code == 200, plan.text
        part = a.get(f"/v1/export/{plan.json()['id']}/parts/1", headers=AUTH)
        with zipfile.ZipFile(io.BytesIO(part.content)) as z:
            texts = [z.read(n).decode("utf-8", "ignore") for n in z.namelist()]
        assert any("Un menu pour samedi" in t for t in texts) and not any("👀" in t for t in texts)
        found = a.get("/v1/search/messages", headers=AUTH, params={"q": "👀"})
        assert "sans viande" not in found.text
    finally:
        gate.set()


def test_in_a_group_only_the_agent_that_takes_the_message(bridges, fakes):
    bridge = rooms.start(bridges, fakes)
    fakes.hermes.rounds = 10_000
    room = rooms.room_of(bridge, "coach", "cuisine")["id"]

    def eyes():
        view = rooms.messages(bridge, room, reply_react=1)
        return [[r["author"] for r in i.get("reactions", []) if r["emoji"] == "👀"]
                for i in view["items"] if i.get("role") == "person"]

    rooms.send(bridge, room, "@coach combien ?")
    assert wait_until(lambda: "r1" in fakes.hermes.started, timeout=10)
    assert eyes() == [[]], "it started the turn"
    rooms.send(bridge, room, "@cuisine et le dessert ?")
    assert eyes() == [[], ["agent:cuisine"]]
    rooms.send(bridge, room, "@cuisine sans noix")
    assert eyes() == [[], ["agent:cuisine"], ["agent:cuisine"]], "one turn answers both"
    assert not any("reactions" in i for i in rooms.messages(bridge, room)["items"])
    fakes.hermes.rounds = 1
    assert wait_until(lambda: "r2" in fakes.hermes.started, timeout=20)
    assert wait_until(lambda: rooms.quiet(bridge, room), timeout=30)
    assert eyes() == [[], [], []]
    # stopped
    fakes.hermes.rounds = 10_000
    rooms.send(bridge, room, "@coach encore")
    rooms.send(bridge, room, "@cuisine aussi")
    assert eyes()[-1] == ["agent:cuisine"]
    assert bridge.post(f"/v1/threads/room:{room}/stop", headers=AUTH, json={}).json() == {"stopped": True}
    assert eyes() == [[]] * 5
