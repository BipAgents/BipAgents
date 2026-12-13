"""Private native deliveries. Use a real bridge, a local model and the real jobs restart scan."""
import json
import time

import pytest

from bbkit.common import AUTH, tasks
from bbkit.mcp import call, text_of
from bbkit.servers import wait_until
from test_empty_sessions import idle
from test_notifications_journal import journal
from test_routine_context import app_routine
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send


def start(bridges, fake):
    b = _setup_rust_bridge(bridges, fake.url)
    b.config["cron"].update(watch=True, interval_seconds=0.25)
    b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
    b.restart()
    root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
    first = send(b, root, "setup-delivery", "Bonjour")
    assert first.status_code == 200
    idle(b, root)
    with b.db() as db:
        db.execute("INSERT INTO devices(token,environment,agent_ids,created_at,updated_at) VALUES(?,?,?,?,?)",
                   ("a" * 64, "sandbox", '["wellness"]', "2026-12-12T10:00:00Z", "2026-12-12T10:00:00Z"))
    return b, root, first.json()["tip"]


def upload(b, name):
    r = b.post("/v1/files", headers=AUTH, data={"agent": "wellness"},
               files={"file": (name, name.encode(), "text/plain")})
    assert r.status_code == 200
    return r.json()["path"]


def check_item(b, root, item, path, name):
    file, = item["attachments"]
    assert file["path"] == path
    media = b.get("/v1/media", headers=AUTH, params={"agent": "wellness", "path": file["path"]})
    assert media.content == name.encode()
    around = page(b, root, around=item["id"])
    found, = [i for i in around["items"] if i["id"] == item["id"]]
    assert found["attachments"] == [file]
    note, = [n for n in journal(b) if n.get("m") == item["id"]]
    assert note["c"] == root
    return note["id"]


@pytest.mark.parametrize("reject", [False, True], ids=["normal", "attachment-refused"])
def test_late_task_duplicate_after_lost_ack(bridges, fakes, reject):
    answers = ["Bonjour.", None, "Voici ton billet."]
    calls = []

    def model(body):
        if not body.get("stream"):
            return {"content": "Train"}
        calls.append(1)
        return {"content": answers[min(len(calls), 3) - 1]}

    fake = MockOpenAI(model).start()
    try:
        b, root, tip = start(bridges, fake)
        path = upload(b, "train.txt")
        answers[1] = "Billet pour Lyon.\nMEDIA:" + path
        if reject:
            with b.db() as db:
                db.execute("CREATE TRIGGER refuse BEFORE INSERT ON thread_files BEGIN SELECT RAISE(FAIL,'offline'); END")
        result = call(b, "start_task", {"title": "Trajet", "instructions": "Trouve le train pour Lyon."}, session=tip)
        assert not result["isError"], text_of(result)
        assert wait_until(lambda: tasks(b) and tasks(b)[0].get("handed_back"), timeout=40)
        job, = tasks(b)
        assert job["hand_back_due"]
        item, = [i for i in page(b, root)["items"] if i.get("attachments")]
        assert item["id"].startswith("o_" if reject else "m_msg_")
        assert wait_until(lambda: any(n.get("m") == item["id"] for n in journal(b)))
        note = check_item(b, root, item, path, "train.txt")
        before = {n["id"] for n in journal(b)}
        if reject:
            with b.db() as db:
                db.execute("DROP TRIGGER refuse")
        # Lose only the JSON acknowledgement, twice. Let the independent watcher run too.
        for _ in range(2):
            b.stop()
            job_file = b.data / "jobs" / (job["id"] + ".json")
            data = json.loads(job_file.read_text())
            del data["handed_back"]
            job_file.write_text(json.dumps(data))
            b.start()
            assert wait_until(lambda: tasks(b)[0].get("handed_back"), timeout=30)
        time.sleep(12)
        items = page(b, root)["items"]
        assert [i.get("text") for i in items].count(answers[2]) == 1
        after, = [i for i in items if i.get("attachments")]
        assert after["id"] == item["id"]
        assert check_item(b, root, after, path, "train.txt") == note
        assert {n["id"] for n in journal(b)} == before
        assert len(calls) == 3
        push, = [p for p in fakes.apns.payloads() if p.get("n") == note]
        assert push["c"] == root and push["m"] == item["id"]
        check_receipts(b, root, 1)
    finally:
        fake.stop()


def check_receipts(b, root, count):
    with b.db() as db:
        rows = db.execute(
            "SELECT d.thread_id,d.message_id,d.pending,t.hidden,d.phase,n.id FROM lab_deliveries d "
            "JOIN threads t ON t.id=d.source_thread AND t.agent=d.agent "
            "JOIN notifications n ON n.id=d.notification_id AND n.agent=d.agent AND n.thread_id=d.thread_id "
            "AND n.message_id=d.message_id AND n.session_id IS d.session_id WHERE d.agent='wellness'").fetchall()
        assert len(rows) == count, rows
        for thread, message, pending, hidden, phase, _ in rows:
            assert thread == root and message and pending is None and hidden and phase == "published"


def test_routine_journal_rollback_restart_and_identical_reports(bridges, fakes):
    paths, calls = [], []

    def model(body):
        if not body.get("stream"):
            return {"content": "Rapport"}
        calls.append(1)
        return {"content": "Bonjour." if len(calls) == 1 else "Voici le rapport.\nMEDIA:" + paths[-1]}

    fake = MockOpenAI(model).start()
    try:
        b, root, _ = start(bridges, fake)
        job = app_routine(b, "Matin", "Donne le rapport du matin.")
        route = f"/v1/routines/{job['id']}/run"
        paths.append(upload(b, "a.txt"))
        with b.db() as db:
            db.execute("CREATE TRIGGER refuse BEFORE INSERT ON notifications WHEN NEW.type='boite' "
                       "BEGIN SELECT RAISE(ABORT,'journal offline'); END")
        assert b.post(route, headers=AUTH).status_code == 200
        assert wait_until(lambda: len(calls) == 2, timeout=30)
        assert wait_until(lambda: b.logged("routine ran")
                          or b.logged("delivery pending"), timeout=30), b.log_tail(20)
        with b.db() as db:
            assert db.execute("SELECT COUNT(*) FROM outbox WHERE ntfy_id LIKE 'routine:%'").fetchone()[0] == 0
            db.execute("DROP TRIGGER refuse")
        b.restart()

        def reports():
            return [i for i in page(b, root)["items"] if i.get("attachments")]

        assert wait_until(lambda: len(reports()) == 1, timeout=30), b.log_tail(20)
        paths.append(upload(b, "b.txt"))
        assert b.post(route, headers=AUTH).status_code == 200
        assert wait_until(lambda: len(reports()) == 2, timeout=30)
        assert wait_until(lambda: len([p for p in fakes.apns.payloads() if p.get("t") == "boite"]) >= 2)
        b.restart()
        time.sleep(4)
        one, two = reports()
        assert one["text"] == two["text"] and one["id"] != two["id"]
        notes = [check_item(b, root, item, path, name)
                 for item, path, name in zip([one, two], paths, ["a.txt", "b.txt"])]
        assert len(set(notes)) == 2
        for note, item in zip(notes, [one, two]):
            push, = [p for p in fakes.apns.payloads() if p.get("n") == note]
            assert push["c"] == root and push["m"] == item["id"]
        check_receipts(b, root, 2)
        assert len(calls) == 3
    finally:
        fake.stop()


def test_reconcile_native_answer_before_ready(bridges):
    calls, paths = [], []

    def model(body):
        if not body.get("stream"):
            return {"content": "Train"}
        calls.append(1)
        if len(calls) == 1:
            return {"content": "Bonjour."}
        if len(calls) == 2:
            return {"content": "Billet pour Lyon.\nMEDIA:" + paths[0]}
        return {"content": "Ton train part demain."}

    fake = MockOpenAI(model).start()
    try:
        b, root, tip = start(bridges, fake)
        paths.append(upload(b, "train.txt"))
        with b.db() as db:
            db.execute("CREATE TRIGGER refuse BEFORE UPDATE OF phase ON lab_deliveries "
                       "BEGIN SELECT RAISE(ABORT,'bridge interrupted'); END")
        result = call(b, "start_task", {"title": "Trajet", "instructions": "Trouve le train pour Lyon."}, session=tip)
        assert not result["isError"], text_of(result)
        assert wait_until(lambda: b.logged("handback delivery failed"), timeout=40), b.log_tail(20)
        assert not tasks(b)[0].get("handed_back")
        b.stop()
        with b.db() as db:
            key, = db.execute("SELECT reply_id FROM lab_deliveries WHERE phase='writing'").fetchone()
            assert key.startswith("m_msg_")
            db.execute("DROP TRIGGER refuse")
        b.start()
        assert wait_until(lambda: tasks(b)[0].get("handed_back"), timeout=30)
        found, = [i for i in page(b, root)["items"] if i.get("attachments")]
        assert found["id"] == key and found["text"] == "Ton train part demain."
        check_item(b, root, found, paths[0], "train.txt")
        check_receipts(b, root, 1)
        assert len(calls) == 3
    finally:
        fake.stop()


@pytest.mark.parametrize("cut", [
    "before", "after", "legacy", "read", "hidden", "muted", "registry",
    "registry-live", "registry-muted", "registry-deleted",
])
def test_alert_restart_at_transport_boundary(bridges, fakes, cut):
    """Stop the first reservation, or lose the write after fake APNs received the push."""
    import base64
    from test_lab_dispatch import crash
    from test_sealed_push import new_key

    calls = []

    def model(body):
        if not body.get("stream"):
            return {"content": "Rapport"}
        calls.append(1)
        return {"content": "Bonjour." if len(calls) == 1 else "Rapport confidentiel."}

    fake = MockOpenAI(model).start()
    try:
        b, root, _ = start(bridges, fake)
        job = app_routine(b, "Matin", "Donne le rapport du matin.")
        route = f"/v1/routines/{job['id']}"
        with b.db() as db:
            db.execute("UPDATE devices SET push_key=?", (base64.b64encode(new_key()[1]).decode(),))
            condition = "NEW.push LIKE 'sent:%'" if cut == "after" else "1"
            db.execute("CREATE TRIGGER interrupt BEFORE UPDATE OF push ON notifications "
                       f"WHEN OLD.type='boite' AND {condition} BEGIN SELECT RAISE(ABORT,'interrupted'); END")
        assert b.post(route + "/run", headers=AUTH).status_code == 200
        assert wait_until(lambda: b.logged("routine ran"), timeout=35), b.log_tail(20)
        note, = [n for n in journal(b) if n["type"] == "boite"]
        n = note["id"]

        def pushes():
            return [p for p in fakes.apns.payloads() if p.get("n") == n and p.get("t") == "boite"]

        assert len(pushes()) == int(cut == "after")
        assert note["push"] == ("lab:attempted" if cut == "after" else "lab:ready")
        if cut == "read":
            assert b.post("/v1/notifications/read", headers=AUTH, json={"ids": [n]}).status_code == 200
        elif cut == "hidden":
            assert b.delete(f"/v1/notifications/{n}", headers=AUTH).status_code == 204
        elif cut == "muted":
            assert b.patch(route, headers=AUTH, json={"muted": True}).status_code == 200
        crash(b)
        posted = b.state_dir / "posted" / "wellness" / f"{root}.json"
        before = posted.read_bytes()
        if cut == "before":
            posted.unlink()  # a note already consumed must not come back with its alert
        with b.db() as db:
            db.execute("DROP TRIGGER interrupt")
            if cut == "legacy":
                db.execute("UPDATE notifications SET push='pending' WHERE id=?", (n,))
                db.execute("DROP INDEX IF EXISTS lab_ready_alerts")
        live_repair = cut in ("registry-live", "registry-muted", "registry-deleted")
        if cut == "registry" or live_repair:
            registry = b.state_dir / "routines.json"
            original = registry.read_bytes()
            damaged = original.rstrip()[:-1]
            registry.write_bytes(damaged)
            b.start()
            assert b.get("/v1/agents/wellness/routines", headers=AUTH).status_code == 503

            def status():
                row, = [r for r in journal(b) if r["type"] == "boite"]
                assert (row["id"], row["c"], row["m"], row["ref"]) == (n, root, note["m"], note["ref"])
                return row["push"]

            # Observe a recovery pass from this start, even on the old bridge that consumed the alert.
            assert wait_until(lambda: status() != "lab:ready" or b.logged("delivery alert interrupted"),
                              timeout=20), b.log_tail(20)
            assert status() == "lab:ready"
            check_receipts(b, root, 1)
            if not live_repair:
                b.stop()
            assert not pushes()
            assert registry.read_bytes() == damaged
            if live_repair:
                # The five-second recovery loop must reread the repaired registry, not
                # rely on access from publication, or require another bridge restart.
                process = b.process
                book = json.loads(original)
                saved, = [r for r in book["routines"] if r["id"] == job["id"]]
                assert saved["enabled"] and not saved["muted"]
                if cut == "registry-muted":
                    saved["muted"] = True
                elif cut == "registry-deleted":
                    book["routines"].remove(saved)
                repaired = registry.with_name("repaired.json")
                with repaired.open("xb") as out:
                    repaired.chmod(0o600)
                    out.write(original if cut == "registry-live" else json.dumps(book).encode())
                repaired.replace(registry)
                expected = "sent:1" if cut == "registry-live" else "skipped:invalid"
                assert wait_until(lambda: status() == expected, timeout=20), b.log_tail(20)
                assert b.running and b.process is process
                assert len(pushes()) == int(cut == "registry-live")
                check_receipts(b, root, 1)
            else:
                registry.write_bytes(original)
        if not live_repair:
            b.start()
        if cut in ("before", "registry"):
            assert wait_until(lambda: any(r["id"] == n and r["push"] == "sent:1" for r in journal(b)),
                              timeout=20), b.log_tail(20)
        b.restart()
        time.sleep(12)  # let the independent cron scan run too
        with b.db() as db:
            row, = db.execute("SELECT id,thread_id,message_id,ref_id,push FROM notifications WHERE type='boite'")
        if cut == "before":
            assert not posted.exists()
        else:
            assert posted.read_bytes() == before
        assert row[:4] == (n, root, note["m"], note["ref"])
        if cut in ("before", "after", "registry", "registry-live"):
            push, = pushes()
            assert (push["c"], push["m"], push["r"]) == row[1:4]
            assert "confidentiel" not in json.dumps(push)
            assert ("enc" in push) == (cut == "after")
            assert row[4] == ("lab:attempted" if cut == "after" else "sent:1")
        else:
            assert not pushes()
            assert row[4] == ("pending" if cut == "legacy" else "skipped:invalid")
        check_receipts(b, root, 1)
        assert len(calls) == 2
    finally:
        fake.stop()
