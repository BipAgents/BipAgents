"""A published task has a durable receipt, but its alert still needs current permission."""
from contextlib import closing
import json
import time

import pytest

from bbkit.common import tasks
from bbkit.mcp import call, text_of
from bbkit.servers import wait_until
from test_lab_delivery import check_item, check_receipts, start, upload
from test_lab_dispatch import crash
from test_rust_agent_122_parity import MockOpenAI
from test_threads_send import page


@pytest.mark.parametrize("cut", ["repair", "stopped", "lost-ack"])
def test_task_alert_after_unreadable_file(bridges, fakes, cut):
    streams, paths = [], []

    def model(body):
        if not body.get("stream"):
            return {"content": "Train"}
        streams.append(1)
        if len(streams) == 1:
            return {"content": "Bonjour."}
        if len(streams) == 2:
            return {"content": "Billet de train.\nMEDIA:" + paths[0]}
        return {"content": "Départ confidentiel à Lyon."}

    fake = MockOpenAI(model).start()
    try:
        b, root, tip = start(bridges, fake)
        paths.append(upload(b, "train.txt"))
        with closing(b.db()) as db, db:
            db.execute("CREATE TRIGGER interrupt BEFORE UPDATE OF push ON notifications "
                       "WHEN OLD.push='lab:ready' BEGIN SELECT RAISE(ABORT,'interrupted'); END")
        result = call(b, "start_task", {"title": "Trajet", "instructions": "Trouve le train."}, session=tip)
        assert not result["isError"], text_of(result)
        assert wait_until(lambda: tasks(b) and tasks(b)[0].get("handed_back"), timeout=40), b.log_tail(20)
        job, = tasks(b)
        item, = [i for i in page(b, root)["items"] if i.get("attachments")]
        assert item["id"].startswith("m_msg_")
        note = check_item(b, root, item, paths[0], "train.txt")

        def status():
            with closing(b.db()) as db:
                row, = db.execute("SELECT n.id,n.thread_id,n.message_id,d.work_key,n.push FROM notifications n "
                                  "JOIN lab_deliveries d ON d.notification_id=n.id WHERE d.phase='published'")
            assert row[:4] == (note, root, item["id"], "handback:" + job["id"])
            return row[4]

        def pushes():
            return [p for p in fakes.apns.payloads() if p.get("n") == note]

        assert status() == "lab:ready" and not pushes()
        crash(b)
        with closing(b.db()) as db, db:
            db.execute("DROP TRIGGER interrupt")
            if cut == "lost-ack":
                db.execute("CREATE TRIGGER lose_ack BEFORE UPDATE OF push ON notifications "
                           "WHEN OLD.push='lab:attempted' BEGIN SELECT RAISE(ABORT,'lost'); END")
        path = b.data / "jobs" / (job["id"] + ".json")
        original = path.read_bytes()
        path.write_bytes(b"{")
        b.start()
        process = b.process
        assert wait_until(lambda: status() != "lab:ready" or b.logged("delivery alert interrupted"),
                          timeout=20), b.log_tail(20)
        assert status() == "lab:ready"
        assert path.read_bytes() == b"{" and not pushes() and len(streams) == 3
        check_receipts(b, root, 1)
        restored = path.with_suffix(".repaired")
        with restored.open("xb") as out:
            restored.chmod(0o600)
            out.write(json.dumps(dict(job, reason="stopped")).encode() if cut == "stopped" else original)
        restored.replace(path)
        expected = {"repair": "sent:1", "stopped": "skipped:invalid", "lost-ack": "lab:attempted"}[cut]
        assert wait_until(lambda: status() == expected and len(pushes()) == int(cut != "stopped"),
                          timeout=20), b.log_tail(20)
        assert b.running and b.process is process
        b.stop()
        if cut == "lost-ack":
            with closing(b.db()) as db, db:
                db.execute("DROP TRIGGER lose_ack")
        path.write_bytes(original)
        b.start()
        time.sleep(12)
        assert status() == expected
        again, = [i for i in page(b, root)["items"] if i.get("attachments")]
        assert again["id"] == item["id"]
        assert check_item(b, root, again, paths[0], "train.txt") == note
        check_receipts(b, root, 1)
        after, = tasks(b)
        assert len(streams) == 3
        for field in ("id", "state", "runs", "last_run_id", "handed_back"):
            assert after[field] == job[field]
        if cut == "stopped":
            assert not pushes()
        else:
            push, = pushes()
            assert (push["c"], push["m"]) == (root, item["id"])
            assert "confidentiel" not in json.dumps(push) and "enc" not in push
    finally:
        fake.stop()
