"""Cuts on both sides of native admission. All model responses are local."""
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import threading
import time

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_empty_sessions import idle
from test_lab_automations import pilot
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import send


def prepare(bridges, fake, case):
    b = _setup_rust_bridge(bridges, fake.url)
    pilot(b)
    if case == "invalid-input":
        root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        assert send(b, root, "warm-up1", "Bonjour").status_code == 200
        idle(b, root)
    response = b.post("/v1/agents/wellness/routines", headers=AUTH,
                      json={"name": "Bilan", "schedule": "every 2h", "prompt": "Bilan 749."})
    assert response.status_code == 200
    rid = response.json()["job"]["id"]
    b.stop()
    path = b.state_dir / "routines.json"
    data = json.loads(path.read_text())
    row = next(r for r in data["routines"] if r["id"] == rid)
    now = int(time.time())
    first = now - 3 * 7200 - 300
    row.update(next_run=first, repeat=2, approx=False, last_status="previous", last_run=first - 7200)
    if case == "once":
        row.update(schedule={"kind": "once", "at": first}, repeat=1)
    elif case == "retry":
        row["next_run"] = now + 3600
        row.setdefault("frame", {})["retry_at"] = first
    elif case == "legacy":
        row["asker"] = "fixture"
    elif case == "busy-agent":
        row["next_run"] = now + 12
    elif case == "manual":
        row["next_run"] = now + 3600
    path.write_text(json.dumps(data))

    def current():
        book = json.loads(path.read_text())
        return (next(r for r in book["routines"] if r["id"] == rid), book.get("attempts", {}).get(rid))

    return b, row, current


def quiet():
    return {"tool_calls": [{"index": 0, "id": "end", "type": "function",
                             "function": {"name": "finish_silently", "arguments": "{}"}}]}


@pytest.mark.parametrize("case", ["interval", "once", "retry", "legacy", "invalid-input"])
def test_cut_before_model(bridges, case):
    calls = []

    def answer(body):
        if body.get("stream") and "Bilan 749" in json.dumps(body["messages"]):
            calls.append(1)
            return {"content": "[SILENT]"} if case == "legacy" else quiet()
        return {"content": "Bonjour."}

    fake = MockOpenAI(answer).start()
    try:
        b, before, current = prepare(bridges, fake, case)
        profile = Path(b.config["hermes"]["home"]) / "profiles/wellness/state.db"
        if case == "invalid-input":
            assert profile.is_file()
            with closing(sqlite3.connect(profile)) as db, db:
                db.execute("""CREATE TRIGGER cut AFTER INSERT ON messages
                    WHEN NEW.display_kind='bip_routine_input_v1'
                    BEGIN UPDATE messages SET active=0 WHERE id=NEW.id; END""")
        else:
            # Close admission at adoption, before wait_idle/after_pause. No
            # timing guess about the duration of a model or a conversation.
            with closing(b.db()) as db, db:
                db.execute("""CREATE TRIGGER cut AFTER INSERT ON thread_segments
                    WHEN EXISTS(SELECT 1 FROM threads WHERE id=NEW.thread_id AND kind='routine' AND hidden=1)
                    BEGIN UPDATE lab_migration SET phase='maintenance' WHERE singleton=1; END""")
        b.start(write=False)

        def stopped_before_dispatch():
            if case == "invalid-input":
                return b.logged("routine start not saved")
            with closing(b.db()) as db:
                return db.execute("SELECT phase,dirty FROM lab_migration").fetchone() == ("maintenance", 1)

        assert wait_until(stopped_before_dispatch, timeout=45), b.log_tail()
        b.process.kill()
        b.process.wait(timeout=10)
        b.stop()
        row, pending = current()
        assert row["last_session"] and not pending and not calls
        for key in ("repeat", "last_run", "last_status", "next_run", "frame"):
            assert row.get(key) == before.get(key), key
        if case == "invalid-input":
            with closing(sqlite3.connect(profile)) as db, db:
                assert db.execute("""SELECT count(*) FROM messages WHERE display_kind='bip_routine_input_v1'
                                   AND active=0 AND session_id=?""", (row["last_session"],)).fetchone()[0] == 1
                db.execute("DROP TRIGGER cut")
        else:
            with closing(b.db()) as db, db:
                db.execute("DROP TRIGGER cut")
                db.execute("UPDATE lab_migration SET phase='active' WHERE singleton=1")
        b.start(write=False)
        assert wait_until(lambda: current()[0]["last_status"] == "silent" and not current()[1],
                          timeout=50), b.log_tail()
        done, _ = current()
        assert calls == [1] and done["last_session"] != row["last_session"]
        assert done["repeat"] == (2 if case == "retry" else before["repeat"] - 1)
        assert not done.get("frame", {}).get("retry_at")
        expected = before["next_run"] if case == "retry" else before["next_run"] + 4 * 7200
        assert done["next_run"] == (None if case == "once" else expected)
        b.restart(write=False)
        time.sleep(22)
        assert calls == [1] and current() == (done, None)
    finally:
        fake.stop()


@pytest.mark.parametrize("case", ["busy-agent", "manual"])
def test_cut_after_start(bridges, case):
    busy, entered, release = threading.Event(), threading.Event(), threading.Event()
    calls = []

    def answer(body):
        if body.get("stream"):
            if "Bilan 749" in json.dumps(body["messages"]):
                calls.append(1)
                entered.set()
            else:
                busy.set()
            release.wait(90)
        return {"content": "Terminé."}

    fake = MockOpenAI(answer).start()
    try:
        b, before, current = prepare(bridges, fake, case)
        b.start(write=False)
        if case == "busy-agent":
            root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
            assert send(b, root, "busy-main", "Reste ici.").status_code == 200
            assert busy.wait(10) and time.time() < before["next_run"]
        else:
            assert b.post(f"/v1/routines/{before['id']}/run", headers=AUTH).status_code == 200
        # The main conversation is still busy. A routine has its own session.
        assert entered.wait(50), b.log_tail()
        claimed, attempt = current()
        assert attempt["session"] == claimed["last_session"] and claimed["repeat"] == 1
        anchor = claimed["last_run"] if case == "manual" else before["next_run"]
        assert claimed["next_run"] == anchor + 7200
        b.process.kill()
        b.process.wait(timeout=10)
        b.stop()
        release.set()
        b.start(write=False)
        assert wait_until(lambda: current()[0]["last_status"] == "interrupted, told" and not current()[1],
                          timeout=50), b.log_tail()
        b.restart(write=False)
        time.sleep(22)
        final, pending = current()
        assert calls == [1] and not pending
        for key in ("repeat", "last_run", "next_run"):
            assert final[key] == claimed[key]
        with closing(b.db()) as db:
            key = f"routine:{before['id']}:{attempt['run']}:interrupted"
            assert db.execute("SELECT count(*) FROM outbox WHERE ntfy_id=?", (key,)).fetchone()[0] == 1
    finally:
        release.set()
        fake.stop()


def test_unavailable_model_retries_one_occurrence_after_restart(bridges):
    """Several missed intervals, then a 503. Restore the model before the silent retry."""
    available = threading.Event()
    calls = []

    def answer(body):
        if body.get("stream") and "Bilan 749" in json.dumps(body["messages"]):
            calls.append(available.is_set())
            return quiet() if calls[-1] else {"http_status": 503}
        return {"content": "Bonjour."}

    fake = MockOpenAI(answer).start()
    try:
        b, before, current = prepare(bridges, fake, "interval")
        b.start(write=False)
        assert wait_until(lambda: current()[0]["last_status"] == "model unavailable" and not current()[1],
                          timeout=55), b.log_tail()
        deferred, _ = current()
        assert deferred["enabled"] and not deferred["frame"].get("failures") and not deferred["frame"].get("fix")
        assert deferred["repeat"] == 1 and deferred["next_run"] == before["next_run"] + 4 * 7200
        assert abs(deferred["frame"]["retry_at"] - time.time() - 900) < 30
        assert calls == [False] * 3

        b.stop()
        available.set()
        path = b.state_dir / "routines.json"
        book = json.loads(path.read_text())
        row = next(r for r in book["routines"] if r["id"] == before["id"])
        row["frame"]["retry_at"] = time.time() - 1
        path.write_text(json.dumps(book))
        b.start(write=False)
        assert wait_until(lambda: current()[0]["last_status"] == "silent" and not current()[1],
                          timeout=50), b.log_tail()
        done, _ = current()
        assert done["repeat"] == 1 and done["next_run"] == deferred["next_run"]
        assert not done.get("frame", {}).get("retry_at")
        assert calls == [False, False, False, True]
        with closing(b.db()) as db:
            assert db.execute("SELECT count(*) FROM outbox").fetchone() == (1,)
    finally:
        fake.stop()
