"""What the tools answered, erased after 30 days (Alex's decision of 21/12), in a bridge that runs: the messages, the
steps and the files' links stay on the page, the last 30 days are whole, the store's file gets smaller, and the
conversation goes on after it. Synthetic words only."""
import json
import random
import sqlite3
import time
from pathlib import Path

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge

DAY = 86400
GONE = "[This tool result was erased after 30 days."


def fill(path, session):
    """90 days of a conversation: a podcast, a turn still in the model's context, then 30 turns of three steps out of it."""
    rng = random.Random(30)
    vocabulary = [f"mot{n:04d}" for n in range(4000)]
    words = lambda count: " ".join(rng.choices(vocabulary, k=count))  # noqa: E731
    order, now = 0, time.time()
    with sqlite3.connect(path, timeout=30) as db:
        def add(age, role, content=None, answers=None, calls=None, tool=None, live=0):
            nonlocal order
            order += 1
            db.execute("INSERT INTO messages(session_id,role,content,tool_call_id,tool_calls,tool_name,timestamp,active,compacted,"
                       "display_order,message_uid) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
                       (session, role, content, answers, calls, tool, now - age * DAY + order / 100, live, 1 - live, -100_000 + order, f"msg_old{order}"))

        def step(age, tool, result, live=0):
            call = f"c{order}"
            add(age, "assistant", calls=json.dumps([{"id": call, "type": "function", "function": {
                "name": tool, "arguments": json.dumps({"url": "https://exemple.fr/" + words(1)})}}]), live=live)
            add(age, "tool", result, answers=call, tool=tool, live=live)

        step(95, "mcp__bipagents__create_podcast", "MEDIA:/audio/ancien.m4a " + words(50))
        add(95, "assistant", "Voici ton podcast.")
        add(94, "user", "Et ce site ?", live=1)
        step(94, "web_extract", words(500), live=1)
        add(94, "assistant", "Il est bien.", live=1)
        for n in range(30):
            age = 91 - 3 * n
            add(age, "user", f"Question {n}")
            for tool in ("web_extract", "web_search"):
                step(age, tool, words(80_000))
            step(age, "web_extract", json.dumps({"error": words(50)}))
            add(age, "assistant", f"Réponse {n} : " + words(20))


def test_old_results_go_and_the_conversation_stays(bridges):
    seen = []

    def model(body):
        seen.append(body["messages"])
        return {"content": "C'est fait."}

    fake = MockOpenAI(model).start()
    try:
        bridge = _setup_rust_bridge(bridges, fake.url)
        params = {"agent": "wellness"}
        main = bridge.get("/v1/threads/main", headers=AUTH, params=params).json()["id"]
        store = Path(bridge.config["hermes"]["home"]) / "profiles" / "wellness" / "state.db"

        def rows(sql):
            with sqlite3.connect(f"file:{store}?mode=ro", uri=True, timeout=30) as db:
                return db.execute(sql).fetchall()

        def say(text, client, count):
            answer = bridge.post(f"/v1/threads/{main}/messages", headers=AUTH,
                                 json={"agent": "wellness", "client_id": client, "text": text})
            assert answer.status_code == 200, answer.text
            done = "SELECT count(*) FROM messages WHERE content = 'C''est fait.'"
            assert wait_until(lambda: store.is_file() and rows(done)[0][0] == count, timeout=60), bridge.log_tail(20)

        def page():
            got = bridge.get(f"/v1/threads/{main}/timeline", headers=AUTH, params={**params, "limit": 500}, timeout=60)
            assert got.status_code == 200, got.text
            return got.json()["items"]

        say("bonjour", "old-results-1", 1)
        bridge.stop()
        fill(store, rows("SELECT session_id FROM messages ORDER BY id DESC LIMIT 1")[0][0])
        bridge.start()
        before = page()
        with sqlite3.connect(store) as db:
            db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        size = store.stat().st_size
        bridge.stop()

        bridge.env_extra["BIP_TEST_OLD_RESULTS_SECONDS"] = "1"
        bridge.start()
        assert wait_until(lambda: "conversation store made smaller" in bridge.log_tail(10_000), timeout=150), bridge.log_tail(30)
        assert store.stat().st_size < size * 0.6, (size, store.stat().st_size)
        after = page()

        assert len(before) == len(after) > 120
        gone = kept = 0
        for was, now in zip(before, after):
            tool = was.get("tool") or {}
            if tool.get("result") and not now["tool"].get("result"):
                gone += 1
                was["tool"]["result"] = now["tool"]["result"]
            elif tool.get("result"):
                kept += 1
            assert was == now
        assert gone == 64 and kept == 28, (gone, kept)
        assert GONE not in json.dumps(after)
        assert rows("PRAGMA integrity_check") == [("ok",)]
        say("et maintenant ?", "old-results-2", 2)
        # each call in the model's context has its answer, the old ones as erased
        answers = [m for m in seen[-1] if m["role"] == "tool"]
        calls = [c["id"] for m in seen[-1] for c in m.get("tool_calls") or []]
        assert sorted(calls) == sorted(m["tool_call_id"] for m in answers)
        assert any(GONE in str(m["content"]) for m in answers)
    finally:
        fake.stop()
