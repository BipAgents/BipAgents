"""A failed write consumes one occurrence. Unproven writing still blocks the clock."""
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import threading
import time

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_automations import pilot
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge


@pytest.mark.parametrize("lose_proof", [False, True], ids=["sealed", "cut-before-seal"])
def test_failed_routine_write_and_next_deadline(bridges, lose_proof):
    started, release = threading.Event(), threading.Event()
    calls = []

    def answer(body):
        if body.get("stream"):
            calls.append(1)
            if len(calls) == 1:
                started.set()
                release.wait(75)
                return {"content": "Premier bilan non enregistré."}
        return {"content": "Bilan suivant."}

    fake = MockOpenAI(answer).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        pilot(b)
        made = b.post("/v1/agents/wellness/routines", headers=AUTH,
                      json={"name": "Bilan", "schedule": "every 24h", "prompt": "Fais le bilan."})
        assert made.status_code == 200
        rid = made.json()["job"]["id"]
        path = b.state_dir / "routines.json"

        def book():
            return json.loads(path.read_text())

        def routine(data):
            return next(r for r in data["routines"] if r["id"] == rid)

        def pending():
            return book().get("attempts", {}).get(rid)

        def receipts():
            with closing(b.db()) as db:
                return db.execute("SELECT work_key,phase,pending FROM lab_deliveries ORDER BY work_key").fetchall()

        def reports():
            with closing(b.db()) as db:
                return db.execute("SELECT ntfy_id,text FROM outbox").fetchall()

        b.stop()
        data = book()
        first = int(time.time()) - 3 * 86400 - 300
        routine(data).update(next_run=first, repeat=6, approx=False, schedule={"kind": "interval", "minutes": 1440})
        path.write_text(json.dumps(data))
        b.start(write=False)
        assert started.wait(45), b.log_tail()
        attempt = pending()
        claimed = routine(book())
        assert claimed["repeat"] == 5 and claimed["next_run"] == first + 4 * 86400
        assert attempt and not receipts()
        key = f"routine:{rid}:{attempt['run']}"
        profile = Path(b.config["hermes"]["home"]) / "profiles/wellness/state.db"
        assert profile.is_file()
        with closing(sqlite3.connect(profile)) as db, db:
            db.execute("""CREATE TRIGGER refuse BEFORE INSERT ON messages
                       WHEN NEW.display_kind='bip_routine_reply_v1'
                       BEGIN SELECT RAISE(ABORT,'profile offline'); END""")
        if lose_proof:
            with closing(b.db()) as db, db:
                db.execute("""CREATE TRIGGER refuse_seal BEFORE UPDATE OF pending ON lab_deliveries
                           WHEN OLD.phase='writing' BEGIN SELECT RAISE(ABORT,'journal offline'); END""")
        release.set()
        if lose_proof:
            assert wait_until(lambda: b.logged("routine write failure pending"), timeout=45), b.log_tail()
            assert pending() == attempt
        else:
            assert wait_until(lambda: not pending(), timeout=45), b.log_tail()
            failed = routine(book())
            assert failed["last_status"] == "ended failed, reply_storage_failed"
            assert failed["frame"]["failures"] == 1 and not failed["frame"].get("retry_at")
            assert all(failed[k] == claimed[k] for k in ("repeat", "last_run", "next_run"))
        old, = receipts()
        assert old[:2] == (key, "writing")
        assert json.loads(old[2]).get("reply_storage_failed") == (None if lose_proof else attempt)
        assert calls == [1] and not reports() and not journal(b)
        b.stop()
        with closing(sqlite3.connect(profile)) as db, db:
            db.execute("DROP TRIGGER refuse")
        if lose_proof:
            with closing(b.db()) as db, db:
                db.execute("DROP TRIGGER refuse_seal")
        data = book()
        due = int(time.time()) - 300
        routine(data)["next_run"] = due
        path.write_text(json.dumps(data))
        b.start(write=False)
        if lose_proof:
            deferred = "routine recovery deferred"
            assert wait_until(lambda: b.logged(deferred), timeout=45), b.log_tail()
            assert "routine writing suspended" in str(b.logged(deferred))
            count = len(b.logged(deferred))
            assert b.post(f"/v1/routines/{rid}/run", headers=AUTH).status_code == 200
            assert wait_until(lambda: len(b.logged(deferred)) > count), b.log_tail()
        else:
            assert wait_until(lambda: reports() and journal(b) and not pending(), timeout=45), b.log_tail()
        b.restart(write=False)
        time.sleep(22)
        final = routine(book())
        assert old in receipts() and not (final.get("frame") or {}).get("retry_at")
        if lose_proof:
            assert pending() == attempt and final["repeat"] == 5 and final["next_run"] == due
            assert calls == [1] and receipts() == [old] and not reports() and not journal(b)
        else:
            assert not pending() and final["repeat"] == 4 and final["next_run"] == due + 86400
            assert not (final.get("frame") or {}).get("failures")
            report, = reports()
            assert report[0] != key and report[1] == "Bilan suivant."
            assert sorted((k, phase) for k, phase, _ in receipts()) == sorted([(key, "writing"), (report[0], "published")])
            assert calls == [1, 1] and len(journal(b)) == 1
    finally:
        release.set()
        fake.stop()
