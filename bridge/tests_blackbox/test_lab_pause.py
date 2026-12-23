"""RV13/B1. Independent probes (review 4c1cd1ec4) with assertions on the observations.

Use the actual bridge with a local model.
"""
import json
import threading
import time
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, text_of
from test_empty_sessions import idle
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send


@pytest.mark.parametrize("phase", ["active", "maintenance", "checking"])
def test_rv13_routine_during_maintenance(bridges, phase):
    calls = []

    def model(body):
        if body.get("stream"):
            calls.append(time.time())
        return {"content": "Point du jour : rien à signaler."}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
        b.restart()
        made = b.post("/v1/agents/wellness/routines", headers=AUTH,
                      json={"name": "Point", "schedule": "every day at 7:00", "prompt": "Fais le point"})
        assert made.status_code == 200, made.text
        rid = made.json()["job"]["id"]
        with b.db() as db:
            db.execute("UPDATE lab_migration SET phase=?", (phase,))
        out = {"phase": phase}
        asked = b.post(f"/v1/routines/{rid}/run", headers=AUTH)
        time.sleep(8)
        out["run_now"] = (asked.status_code, len(calls))
        path = Path(b.config["data_dir"] if "data_dir" in b.config else b.db_path.parent) / "routines.json"
        data = json.loads(path.read_text())
        for r in data["routines"]:
            if r["id"] == rid:
                r["next_run"] = time.time() - 5
        path.write_text(json.dumps(data))
        due = next(x for x in data["routines"] if x["id"] == rid)
        time.sleep(45)
        with b.db() as db:
            boite = db.execute("SELECT ntfy_id, text FROM outbox").fetchall()
            out["notes_during"] = len(journal(b))
            pending = db.execute("SELECT work_key, phase FROM lab_deliveries").fetchall()
        routine = next(r for r in json.loads(path.read_text())["routines"] if r["id"] == rid)
        out["scheduled"] = dict(calls=len(calls), boite=boite, pending=pending, last_status=routine.get("last_status"),
                                next_run_future=routine.get("next_run", 0) > time.time())
        with b.db() as db:
            db.execute("UPDATE lab_migration SET phase='active'")
        time.sleep(45)
        with b.db() as db:
            boite2 = db.execute("SELECT ntfy_id, text FROM outbox").fetchall()
        out["after_active"] = dict(calls=len(calls), boite=boite2, notes=len(journal(b)))
        print("\nRV13_SUSPENDUS", json.dumps(out, ensure_ascii=False))
        if phase == "active":
            assert out["run_now"] == (200, 1)
            assert len(boite) == len(pending) == out["notes_during"] == out["scheduled"]["calls"] == 2
            assert routine["last_status"] == "sent" and out["scheduled"]["next_run_future"]
        else:
            assert out["run_now"] == (423, 0)
            assert not boite and not pending and not out["notes_during"] and not out["scheduled"]["calls"]
            assert routine == due
        count = 2 if phase == "active" else 1
        assert len(calls) == len(boite2) == len(journal(b)) == count
        assert len({key for key, text in boite2 if text == "Point du jour : rien à signaler."}) == count
        with b.db() as db:
            rows = db.execute("SELECT work_key, phase FROM lab_deliveries").fetchall()
        assert sorted(rows) == sorted((key, "published") for key, _ in boite2)
    finally:
        fake.stop()


@pytest.mark.parametrize("phase", ["maintenance", "checking"])
def test_rv13_task_ends_during_maintenance(bridges, phase):
    calls = []
    started, release = threading.Event(), threading.Event()

    def model(body):
        if not body.get("stream"):
            return {"content": "Le train"}
        calls.append(1)
        if len(calls) == 1:
            return {"content": "Ta ville de départ est Paris."}
        if len(calls) == 2:
            started.set()
            assert release.wait(20)
            return {"content": "Train pour Lyon à 08h32."}
        return {"content": "Ton train part à 08h32."}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
        b.restart()
        root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        first = send(b, root, "task-setup-key", "Quelle est ma ville de départ ?")
        assert first.status_code == 200
        idle(b, root)
        result = call(b, "start_task", {"title": "Mon trajet", "instructions": "Trouve le train pour Lyon."},
                      session=first.json()["tip"])
        assert not result["isError"], text_of(result)
        assert started.wait(15)
        with b.db() as db:
            db.execute("UPDATE lab_migration SET phase=?", (phase,))
        release.set()

        def state(label):
            items = page(b, root)["items"] if label != "maintenance" else []
            with b.db() as db:
                boite = db.execute("SELECT ntfy_id FROM outbox").fetchall()
                pending = db.execute("SELECT work_key, phase FROM lab_deliveries").fetchall()
            return dict(label=label, calls=len(calls), boite=len(boite), pending=pending, notes=len(journal(b)),
                        reply=[i["id"] for i in items if i.get("text") == "Ton train part à 08h32."])

        time.sleep(15)
        out = [state("maintenance")]
        job_path, = (b.state_dir / "jobs").glob("t????????????.json")
        job = json.loads(job_path.read_text())
        assert job["state"] == "done" and job["hand_back_due"] and not job.get("handed_back")
        if phase == "checking":
            # A long control must not age a pending report out of recovery.
            job["finished"] -= 2 * 86400
            job_path.write_text(json.dumps(job))
        with b.db() as db:
            db.execute("UPDATE lab_migration SET phase='active'")
        time.sleep(40)
        out.append(state("active-sans-redemarrage"))
        b.restart()
        time.sleep(20)
        out.append(state("apres-redemarrage"))
        print("\nRV13_TACHE_MAINTENANCE", json.dumps(out, ensure_ascii=False))
        during, resumed, restarted = out
        assert during["calls"] == 2 and not during["boite"] and not during["pending"]
        assert resumed["calls"] == 3 and not resumed["boite"] and len(resumed["reply"]) == 1
        assert resumed["notes"] == during["notes"] + 1
        assert resumed["pending"] == [("handback:" + job["id"], "published")]
        assert dict(resumed, label=restarted["label"]) == restarted
        assert json.loads(job_path.read_text())["handed_back"]
    finally:
        release.set()
        fake.stop()
