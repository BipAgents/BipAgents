"""RV13/B1. Independent probes (review 4c1cd1ec4) with assertions on the observations.

Use the actual bridge with a local model. The two additional migration cases
use the same pinned upstream archive as scripts/refonte-lab/test_repair.py.
"""
import hashlib
import importlib.util
import json
import os
import tarfile
import threading
import time
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.lab_migration import copy_db
from bbkit.mcp import call, text_of
from conftest import managed_install, profile, wait_registered
from test_empty_sessions import idle
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send

REPO = Path(__file__).resolve().parents[2]
SQL = REPO / "bridge-rs/src/threads/lab.sql"
# scripts/ stays private (scripts/public-paths.txt): the public repository has no laboratory migration
LAB = REPO / "scripts/refonte-lab/migration.py"
needs_lab = pytest.mark.skipif(not LAB.is_file(), reason="scripts/refonte-lab/ is private, not in this export")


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


@needs_lab
@pytest.mark.parametrize("hermes", [None, 1, 6], ids=["bridge", "0.23.1", "0.23.6"])
def test_rv13_routine_on_a_migrated_account_in_maintenance(bridges, fakes, monkeypatch, tmp_path, hermes):
    spec = importlib.util.spec_from_file_location("migration", LAB)
    lab = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(lab)
    monkeypatch.setenv("BIPAGENTS_LAB_REFONTE", "1")
    calls = []

    def answer(body):
        if body.get("stream"):
            calls.append(time.time())
        return {"content": "Point du jour."}

    model = MockOpenAI(answer).start()
    try:
        b = bridges.new()
        b.config.update(agents={}, cloud=True, place={"agents_max": 4})
        home = managed_install(b, fakes, agents=("bip",), rust_agent=True, hub_url="http://127.0.0.1:1")
        b.config["agents"]["bip"]["hermes_url"] = "http://127.0.0.1:1/p/bip"
        for folder in (home, profile(home, "bip")):
            (folder / "config.yaml").write_text(
                f"model:\n  provider: custom\n  default: test-model\n  base_url: {model.url}\n"
                "  key_env: CUSTOM_MODEL_API_KEY\n")
            (folder / ".env").write_text("CUSTOM_MODEL_API_KEY=synthetic-key\nAPI_SERVER_KEY=old-key\n")
        b.start()
        wait_registered(b, ["bip"])
        assert b.get("/v1/threads/main", headers=AUTH, params={"agent": "bip"}).status_code == 200
        b.stop()
        primary = home / "profiles/bip/state.db"
        if hermes is None:
            root = tmp_path / "pilot"
            source = root / "source"
            source.mkdir(parents=True)
            copy_db(b.db_path, source / "bridge.db")
            copy_db(primary, source / "state.db")
            (root / "current").symlink_to("source")
            (root / ".synthetic").write_text(lab.fingerprint(source))
        else:
            if "REFONTE_SYNTHETIC" not in os.environ:
                pytest.skip("provide the pinned synthetic.tgz")
            archive = Path(os.environ["REFONTE_SYNTHETIC"])
            assert hashlib.sha256(archive.read_bytes()).hexdigest() == (
                "d7cd473c2dda18b8f30e226648ca8c54805f98f3c0c8791a7cc2704d9194e582")
            with tarfile.open(archive) as fixtures:
                files = [m for m in fixtures if not Path(m.name).name.startswith("._")]
                fixtures.extractall(tmp_path / "fixtures", members=files, filter="data")
            root = tmp_path / "fixtures" / f"source{hermes}"
            source = root / "source"
            neighbor = root.parent / f"source{7 - hermes}" / "source"
            other = lab.fingerprint(neighbor)
            with lab.database(source / "state.db", cold=True) as db:
                assert lab.schema(db) == {1: 33, 6: 34}[hermes]
                assert db.execute("SELECT COUNT(*) FROM messages WHERE session_id='s1'").fetchone() == (3,)
        before = lab.fingerprint(source)
        assert before == (root / ".synthetic").read_text().strip()
        lab.migrate(root, "prepare", SQL)
        selected = lab.migrate(root, "activate")
        b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"

        def start(folder):
            copy_db(folder / "bridge.db", b.db_path)
            copy_db(folder / "state.db", primary)
            b.start(write=False)

        def back(folder):
            copy_db(b.db_path, folder / "bridge.db")
            copy_db(primary, folder / "state.db")

        routines = b.db_path.parent / "routines.json"
        start(selected)
        made = b.post("/v1/agents/bip/routines", headers=AUTH,
                      json={"name": "Point", "schedule": "every day at 7:00", "prompt": "Fais le point"})
        assert made.status_code == 200, made.text
        rid = made.json()["job"]["id"]
        b.stop()
        back(selected)
        frozen = lab.migrate(root, "freeze")
        assert lab.status(frozen)[0] == "maintenance"
        data = json.loads(routines.read_text())
        for r in data["routines"]:
            if r["id"] == rid:
                r["next_run"] = time.time() + 8
        routines.write_text(json.dumps(data))
        due = next(x for x in data["routines"] if x["id"] == rid)
        start(frozen)
        assert b.post(f"/v1/routines/{rid}/run", headers=AUTH).status_code == 423
        sent = b.post(f"/v1/threads/main/messages", headers=AUTH,
                      json={"agent": "bip", "client_id": "maint-check-1", "text": "Bonjour"})
        time.sleep(50)
        r = next(x for x in json.loads(routines.read_text())["routines"] if x["id"] == rid)
        with b.db() as db:
            boite = db.execute("SELECT ntfy_id FROM outbox").fetchall()
        during = dict(send=sent.status_code, calls=len(calls), last_status=r.get("last_status"),
                      next_run_future=r.get("next_run", 0) > time.time(), boite=len(boite))
        assert sent.status_code == 423 and not calls and not boite
        assert r == due
        b.stop()
        back(frozen)
        lab.migrate(root, "repair", SQL)
        fixed = lab.migrate(root, "activate")
        start(fixed)
        time.sleep(50)
        r = next(x for x in json.loads(routines.read_text())["routines"] if x["id"] == rid)
        with b.db() as db:
            boite = db.execute("SELECT ntfy_id FROM outbox").fetchall()
        after = dict(calls=len(calls), last_status=r.get("last_status"), boite=len(boite))
        b.stop()
        print("\nRV13_ROUTINE_MIGREE", json.dumps(dict(during=during, after_repair=after), ensure_ascii=False))
        assert len(calls) == len(boite) == 1 and r["last_status"] == "sent"
        assert r["next_run"] > time.time()
        assert lab.fingerprint(source) == before
        if hermes is not None:
            assert lab.fingerprint(neighbor) == other
        b.start(write=False)
        time.sleep(25)
        with b.db() as db:
            assert db.execute("SELECT ntfy_id FROM outbox").fetchall() == boite
            assert db.execute("SELECT work_key,phase FROM lab_deliveries").fetchall() == [(boite[0][0], "published")]
        assert len(calls) == 1
    finally:
        model.stop()
