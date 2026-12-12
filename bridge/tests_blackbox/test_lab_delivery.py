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
    b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
    b.restart()
    root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
    first = send(b, root, "setup", "Bonjour")
    assert first.status_code == 200
    idle(b, root)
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
def test_late_task_duplicate_after_lost_ack(bridges, reject):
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
    finally:
        fake.stop()


def test_routine_journal_rollback_restart_and_identical_reports(bridges):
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
        b.restart()
        time.sleep(4)
        one, two = reports()
        assert one["text"] == two["text"] and one["id"] != two["id"]
        assert check_item(b, root, one, paths[0], "a.txt") != check_item(b, root, two, paths[1], "b.txt")
        assert len(calls) == 3
    finally:
        fake.stop()
