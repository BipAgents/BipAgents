"""A conversation of 150 MB (months of heavy use, nearly all of it tools' results) opens, refreshes and goes on in the
time and memory of a short one. 21/12: every refresh read it whole; the published 1.3 took 3 to 18 s for each and kept
1.8 GB, on Alex's own machine first. Synthetic words only."""
import json
import random
import sqlite3
import sys
import threading
import time
from pathlib import Path

import httpx
import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge

pytestmark = [pytest.mark.serial, pytest.mark.skipif(not sys.platform.startswith("linux"), reason="reads /proc")]
MEGABYTES = 150
# generous: the build server is shared (measured with the bounded reads: see the report of 21/12)
READ_SECONDS = 1.0
MEMORY_MB = 400


def fill(path, session, megabytes):
    """`megabytes` of an old conversation in `session`, its last turns still in the model's context."""
    rng = random.Random(21)
    vocabulary = [f"mot{n:04d}" for n in range(4000)]
    words = lambda size: " ".join(rng.choices(vocabulary, k=max(1, size // 8)))  # noqa: E731
    db = sqlite3.connect(path, timeout=30)
    size, order, at, limit = 0, 0, time.time() - 200 * 86400, megabytes * 1_000_000
    while size < limit:
        live = int(size > limit - 100_000)
        turn = [("user", words(120), None, None, None)]
        for n in range(3):
            call = json.dumps([{"id": f"c{order}_{n}", "type": "function",
                                "function": {"name": "web_extract", "arguments": json.dumps({"url": words(60)})}}])
            turn.append(("assistant", None, None, call, None))
            turn.append(("tool", words(rng.choice([800, 4000, 12000, 30000])), f"c{order}_{n}", None, "web_extract"))
        turn.append(("assistant", words(rng.choice([200, 800, 3000])), None, None, None))
        for role, content, answers, calls, tool in turn:
            order, at, size = order + 1, at + 60, size + len(content or "") + len(calls or "")
            db.execute("INSERT INTO messages(session_id,role,content,tool_call_id,tool_calls,tool_name,timestamp,active,compacted,"
                       "display_order,message_uid) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
                       (session, role, content, answers, calls, tool, at, live, 1 - live, order, f"msg_old{order}"))
    db.commit()
    db.close()


def resident_mb(pid):
    line = next(x for x in Path(f"/proc/{pid}/status").read_text().splitlines() if x.startswith("VmRSS"))
    return int(line.split()[1]) / 1024


def test_a_long_conversation_costs_what_a_short_one_does(bridges):
    release = threading.Event()

    def model(body):
        said = str(body["messages"][-1].get("content"))
        if "attends" in said:
            assert release.wait(60)
        return {"content": "C'est fait."}

    fake = MockOpenAI(model).start()
    try:
        real = bridges.new
        bridges.new = lambda **k: _lab(real(**k))
        bridge = _setup_rust_bridge(bridges, fake.url)
        params = {"agent": "wellness"}
        main = bridge.get("/v1/threads/main", headers=AUTH, params=params).json()["id"]
        store = Path(bridge.config["hermes"]["home"]) / "profiles" / "wellness" / "state.db"

        def say(text, client):
            answer = bridge.post(f"/v1/threads/{main}/messages", headers=AUTH,
                                 json={"agent": "wellness", "client_id": client, "text": text})
            assert answer.status_code == 200, answer.text

        def replies():
            with sqlite3.connect(f"file:{store}?mode=ro", uri=True) as db:
                return db.execute("SELECT count(*) FROM messages WHERE content = 'C''est fait.'").fetchone()[0]

        say("bonjour", "budget-0001")
        assert wait_until(lambda: store.is_file() and replies() == 1, timeout=30), bridge.log_tail(20)
        with sqlite3.connect(store) as db:
            session = db.execute("SELECT session_id FROM messages ORDER BY id DESC LIMIT 1").fetchone()[0]
        fill(store, session, MEGABYTES)
        assert bridge.get(f"/v1/threads/{main}/changes", headers=AUTH, params=params).status_code == 200

        times, wrong, over = [], [], time.monotonic() + 20

        def screen(kind):
            with httpx.Client(base_url=bridge.url, headers=AUTH, timeout=120) as client:
                while time.monotonic() < over:
                    started = time.monotonic()
                    answer = client.get(f"/v1/threads/{main}/{kind}", params=params)
                    times.append(time.monotonic() - started)
                    if answer.status_code == 200 and len(answer.json()["items"]) < 50:
                        wrong.append(answer.text[:300])
                    time.sleep(0.2)

        say("attends un peu", "budget-0002")   # a turn going on all the while
        screens = [threading.Thread(target=screen, args=(kind,)) for kind in ["timeline", "changes"] * 2]
        [s.start() for s in screens]
        [s.join() for s in screens]
        release.set()
        assert wait_until(lambda: replies() == 2, timeout=30), bridge.log_tail(20)
        assert not wrong, wrong[0]
        times.sort()
        middle, slow, memory = times[len(times) // 2], times[int(len(times) * 0.95)], resident_mb(bridge.process.pid)
        print(f"{len(times)} reads, median {middle * 1000:.0f} ms, 95 % under {slow * 1000:.0f} ms, {memory:.0f} MB")
        assert slow < READ_SECONDS, times[-5:]
        assert memory < MEMORY_MB
    finally:
        release.set()
        fake.stop()


def _lab(bridge):
    bridge.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
    return bridge
