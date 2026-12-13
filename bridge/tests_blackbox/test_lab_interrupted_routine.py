"""A scheduled run interrupted while waiting for the model must not disappear or start twice."""
import json
import threading
import time

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_automations import phase, pilot
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge


@pytest.mark.parametrize("abrupt", [False, True], ids=["term", "kill"])
@pytest.mark.parametrize("maintenance", [False, True], ids=["normal", "paused"])
def test_restart_during_routine_model_request(bridges, abrupt, maintenance):
    started, release = threading.Event(), threading.Event()
    calls = []

    def answer(body):
        if body.get("stream"):
            calls.append(1)
            started.set()
            release.wait(90)
        return {"content": "Resultat modele 5172"}

    fake = MockOpenAI(answer).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        pilot(b)
        made = b.post("/v1/agents/wellness/routines", headers=AUTH,
                      json={"name": "Bilan", "schedule": "every 24h", "prompt": "Fais le bilan."})
        assert made.status_code == 200
        rid = made.json()["job"]["id"]
        path = b.state_dir / "routines.json"

        def routine():
            return next(r for r in json.loads(path.read_text())["routines"] if r["id"] == rid)

        def reports():
            with b.db() as db:
                return db.execute("SELECT ntfy_id FROM outbox ORDER BY ntfy_id").fetchall()

        b.stop()
        book = json.loads(path.read_text())
        next(r for r in book["routines"] if r["id"] == rid)["next_run"] = time.time() - 300
        path.write_text(json.dumps(book))
        b.start(write=False)
        assert started.wait(45)
        claimed = routine()
        assert claimed["next_run"] > time.time() and not reports() and not journal(b)
        if abrupt:
            b.process.kill()
            b.process.wait(timeout=10)
        b.stop()
        release.set()
        if maintenance:
            phase(b, "maintenance")
        b.start(write=False)
        if maintenance:
            time.sleep(22)
            assert calls == [1] and not reports() and not journal(b)
            phase(b, "active")
        assert wait_until(lambda: routine().get("last_status") and reports() and journal(b), timeout=50)
        report, = reports()
        note, = journal(b)
        assert report[0].startswith(f"routine:{rid}:")
        b.restart(write=False)
        time.sleep(22)  # exercise at least one full scheduler interval
        assert calls == [1]
        assert [x[0] for x in reports()] == [report[0]]
        assert [x["id"] for x in journal(b)] == [note["id"]]
        final = routine()
        assert final["last_run"] == claimed["last_run"] and final["next_run"] == claimed["next_run"]
        assert final.get("last_status") and not (final.get("frame") or {}).get("retry_at")
    finally:
        release.set()
        fake.stop()


@pytest.mark.parametrize("edit", ["mute", "prompt", "restart_prompt", "unmute"])
def test_changed_routine_keeps_next_occurrence(bridges, edit):
    started, release = threading.Event(), threading.Event()
    calls = []

    def answer(body):
        if body.get("stream"):
            calls.append(body)
            if len(calls) == 1:
                started.set()
                release.wait(90)
        return {"tool_calls": [{"index": 0, "id": "quiet", "type": "function",
                                "function": {"name": "finish_silently", "arguments": "{}"}}]}

    fake = MockOpenAI(answer).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        pilot(b)
        original, revised = "Bilan initial 5172.", "Nouvelle consigne 9184."
        made = b.post("/v1/agents/wellness/routines", headers=AUTH,
                      json={"name": "Bilan", "schedule": "every 24h", "prompt": original,
                            "muted": edit == "unmute"})
        assert made.status_code == 200, made.text
        rid = made.json()["job"]["id"]
        path = b.state_dir / "routines.json"

        def snapshot():
            book = json.loads(path.read_text())
            routine = next(r for r in book["routines"] if r["id"] == rid)
            return routine, book.get("attempts", {}).get(rid)

        def make_due(first=False):
            b.stop()
            book = json.loads(path.read_text())
            routine = next(r for r in book["routines"] if r["id"] == rid)
            if first:
                routine["repeat"] = 4
            routine["next_run"] = time.time() - 300
            path.write_text(json.dumps(book))
            b.start(write=False)

        def settled(status):
            routine, attempt = snapshot()
            return attempt is None and routine.get("last_status") == status

        def no_delivery():
            with b.db() as db:
                assert not db.execute("SELECT * FROM outbox").fetchall()
                assert not db.execute("SELECT * FROM lab_deliveries").fetchall()
            assert not journal(b)

        make_due(first=True)
        assert started.wait(45), b.log_tail()
        claimed, attempt = snapshot()
        assert attempt["session"] == claimed["last_session"] and claimed["repeat"] == 3
        assert original in json.dumps(calls[0]["messages"])
        if edit in ("mute", "unmute"):
            changed = b.put(f"/v1/cron-jobs/wellness/{rid}", headers=AUTH, json={"notify": edit == "unmute"})
        else:
            changed = b.patch(f"/v1/routines/{rid}", headers=AUTH, json={"prompt": revised})
        assert changed.status_code == 200, changed.text
        current, pending = snapshot()
        assert pending == attempt and current["muted"] == (edit == "mute")
        expected_prompt = revised if edit.endswith("prompt") else original
        assert current["prompt"] == expected_prompt
        if edit == "restart_prompt":
            b.process.kill()
            b.process.wait(timeout=10)
            b.stop()
            release.set()
            phase(b, "maintenance")
            b.start(write=False)
            time.sleep(22)
            assert snapshot()[1] == attempt
            no_delivery()
            phase(b, "active")
        else:
            release.set()
        status = "interrupted, changed" if edit == "restart_prompt" else "ended, changed"
        assert wait_until(lambda: settled(status), timeout=55), b.log_tail()
        closed, _ = snapshot()
        for field in ("last_session", "last_run", "next_run", "repeat"):
            assert closed[field] == claimed[field]
        assert not (closed.get("frame") or {}).get("retry_at")
        assert len(calls) == 1
        no_delivery()

        make_due()
        assert wait_until(lambda: settled("muted" if edit == "mute" else "silent"), timeout=55), b.log_tail()
        following, _ = snapshot()
        assert following["last_session"] != claimed["last_session"]
        assert following["last_run"] > claimed["last_run"] and following["next_run"] > time.time()
        assert following["repeat"] == 2 and not (following.get("frame") or {}).get("retry_at")
        assert len(calls) == 2 and expected_prompt in json.dumps(calls[1]["messages"])
        b.restart(write=False)
        time.sleep(22)
        assert len(calls) == 2 and snapshot() == (following, None)
        no_delivery()
    finally:
        release.set()
        fake.stop()
