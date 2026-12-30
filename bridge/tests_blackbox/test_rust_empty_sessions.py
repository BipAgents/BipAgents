"""Real Rust engine, local custom model. Unreadable tool markup must never reach the chat."""
import json
import threading
from pathlib import Path

import pytest

from bbkit.common import AUTH, read_sse
from bbkit.servers import wait_until
from test_empty_sessions import idle
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send

MUTE = "Wellness couldn't answer this time. Try again, or write “continue”."


@pytest.mark.parametrize("queued,always_empty", [(False, False), (True, False), (False, True), (True, True)])
def test_exhausted_custom_model_keeps_the_thread_and_memory(bridges, queued, always_empty):
    marks = ["AzaVieTest1", "BzaVieTest2", "CzaVieTest3"]
    memory = "LilasTestPersist137"
    release = threading.Event()
    started = threading.Event()
    seen = []

    def respond(body):
        # The queue separately asks this same endpoint for one acknowledgement (instant_reply::system).
        # It reads the old timeline before the turn starts, and is never a model attempt in that turn.
        if "Write the ONE short sentence you say back at once" in body["messages"][0]["content"]:
            return {"content": "Je regarde juste après."}
        text = json.dumps(body["messages"])
        active = next((m for m in reversed(marks) if m in text), None)
        if not active:
            return {"content": "Test"}
        seen.append((active, text, bool(body.get("stream"))))
        if active == marks[2] and not always_empty:
            return {"content": "Réponse claire."}
        if active == marks[1]:
            started.set()
            release.wait(timeout=20)
        parts = ["<", "tool_", "call>", "health_read", "<arg_key>ID</arg_key><arg_value>1</arg_value>", "</tool_call>"]
        if active == marks[1]:
            parts = ["<think>secret</think>"] + parts
        return {"parts": parts, "content": "".join(parts)}

    fake = MockOpenAI(respond).start()
    try:
        bridge = _setup_rust_bridge(bridges, fake.url)
        profile = Path(bridge.config["hermes"]["home"]) / "profiles" / "wellness"
        (profile / "memories" / "MEMORY.md").write_text(memory)
        thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]

        def one(n, after=False):
            resp = send(bridge, thread, f"custom-test-{n}", marks[n], after=after)
            assert resp.status_code == 200, resp.text
            return resp.json()

        def end(turn):
            with bridge.stream("GET", f"/v1/runs/{turn['run_id']}/events?agent=wellness", headers=AUTH) as resp:
                events = list(read_sse(resp))
            assert not [k for k, _ in events if k in ("approval.request", "clarify.request", "bridge.notice")]
            assert not [v for k, v in events if k == "message.delta" and v.get("delta")]
            assert [v.get("output") for k, v in events if k == "run.completed"] == [MUTE]
            idle(bridge, thread)

        first = one(0)
        end(first)
        second = one(1)
        assert started.wait(15)
        if queued:
            assert one(2, True)["state"] == "queued"
        release.set()
        end(second)
        if not queued:
            third_turn = one(2)
            if always_empty:
                end(third_turn)
        assert wait_until(lambda: any(m == marks[2] for m, _, _ in seen), timeout=15)
        idle(bridge, thread)
        detail = bridge.get(f"/v1/threads/{thread}", headers=AUTH, params={"agent": "wellness"}).json()
        assert first["tip"] == second["tip"] and len(detail["segments"]) == 2, detail
        assert detail["segments"][-1]["linked"] == "moved"
        assert detail["segments"][-1]["session_id"] != first["tip"]
        for mark in (marks if always_empty else marks[:2]):
            assert [stream for m, _, stream in seen if m == mark] == [True, False, False]
        assert marks[0] in next(t for m, t, _ in seen if m == marks[1])
        third = next(t for m, t, _ in seen if m == marks[2])
        assert all(m not in third for m in marks[:2]) and memory in third
        items = page(bridge, thread)["items"]
        assert [i["id"] for i in items if i.get("instant")] == (["i_custom-test-2"] if queued else [])
        said = [i["notice"]["text"] if i["kind"] == "notice" else i.get("text") for i in items if not i.get("instant")]
        assert said == [marks[0], MUTE, marks[1], MUTE, marks[2], MUTE if always_empty else "Réponse claire."], items
        assert {i["kind"] for i in items} == {"message", "notice"}
        assert MUTE not in third, "the model never reads the bridge's line"
    finally:
        release.set()
        fake.stop()


@pytest.mark.parametrize("parts,expected", [
    (["<", "tool_call>", "health_read", "</tool_call>", " est une balise."], " est une balise."),
    (["Exemple ", "<tool_call>health_read</tool_call>"], "Exemple "),
    (["Paris", "<", "｜DSML｜calls>", "broken", "</｜DSML｜calls>", " → Da Nang."], "Paris → Da Nang."),
    (["<think>", "secret", "</think>", "Bonjour", " :", " oui."], "Bonjour : oui."),
])
def test_only_prose_stays_visible_once(bridges, parts, expected):
    fake = MockOpenAI(lambda _: {"parts": parts, "content": "".join(parts)}).start()
    try:
        bridge = _setup_rust_bridge(bridges, fake.url)
        thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        turn = send(bridge, thread, "example-test-1", "Peux-tu me donner un exemple ?").json()
        with bridge.stream("GET", f"/v1/runs/{turn['run_id']}/events?agent=wellness", headers=AUTH) as resp:
            events = list(read_sse(resp))
        assert "".join(v["delta"] for k, v in events if k == "message.delta") == expected, events
        assert [v.get("output") for k, v in events if k == "run.completed"] == [expected]
        idle(bridge, thread)
        assert [i["text"] for i in page(bridge, thread)["items"]][1:] == [expected.strip()]
    finally:
        fake.stop()


def test_a_model_that_answers_nothing_is_said_and_stays_said(bridges):
    """« Bonjour », three empty replies: the screen stayed as it was, with no word (30/12)."""
    fake = MockOpenAI(lambda body: {"content": ""}).start()
    try:
        bridge = _setup_rust_bridge(bridges, fake.url)
        thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        turn = send(bridge, thread, "mute-test-1", "Bonjour, tu vas bien ?").json()
        with bridge.stream("GET", f"/v1/runs/{turn['run_id']}/events?agent=wellness", headers=AUTH) as resp:
            [end] = [v for k, v in read_sse(resp) if k == "run.completed"]
        line = "Wellness n'a pas réussi à répondre cette fois. Réessaie, ou écris « continue »."
        assert (end["output"], end.get("bip_no_reply")) == (line, True), end
        idle(bridge, thread)
        for _ in range(2):
            assert [i["notice"]["text"] for i in page(bridge, thread)["items"] if i["kind"] == "notice"] == [line]
            bridge.stop()
            bridge.start()
    finally:
        fake.stop()
