"""Measure the actual writers with SQLite triggers, including the writer used after SIGKILL."""
from contextlib import closing
from pathlib import Path
import sqlite3

import pytest

from bbkit.common import tasks
from bbkit.mcp import call, text_of
from bbkit.servers import wait_until
from test_lab_delivery import check_item, check_receipts, start, upload
from test_lab_dispatch import crash
from test_rust_agent_122_parity import MockOpenAI
from test_threads_send import page


def observe(db, table, event, condition, name):
    db.execute("CREATE TABLE IF NOT EXISTS observed(step TEXT, level INTEGER)")
    db.execute(f"""CREATE TRIGGER observe_{name} AFTER {event} ON {table} WHEN {condition}
               BEGIN INSERT INTO observed SELECT '{name}',synchronous FROM pragma_synchronous; END""")


@pytest.mark.parametrize("cut", ["profile", "ready", "boite"])
def test_delivery_writers_after_interruption(bridges, fakes, cut):
    streams, paths = [], []
    answer = "Départ réservé à 14 h."

    def model(body):
        if not body.get("stream"):
            return {"content": "Train"}
        streams.append(1)
        if len(streams) == 1:
            return {"content": "Bonjour."}
        if len(streams) == 2:
            return {"content": "Billet de train.\nMEDIA:" + paths[0]}
        return {"content": answer}

    fake = MockOpenAI(model).start()
    try:
        b, root, tip = start(bridges, fake)
        paths.append(upload(b, "train.txt"))
        profile = Path(b.config["hermes"]["home"]) / "profiles/wellness/state.db"
        assert profile.is_file()
        # Keep WAL open. The last connection closing would otherwise checkpoint it.
        with closing(sqlite3.connect(profile)) as state:
            observe(state, "messages", "INSERT", "NEW.role='assistant'", "answer")
            if cut == "profile":
                state.execute("""CREATE TRIGGER refuse BEFORE INSERT ON messages
                    WHEN NEW.role='assistant' AND NEW.content='Départ réservé à 14 h.'
                    BEGIN SELECT RAISE(ABORT,'profile offline'); END""")
            state.commit()
            with closing(b.db()) as db, db:
                observe(db, "lab_deliveries", "INSERT", "1", "reserve")
                observe(db, "lab_deliveries", "UPDATE OF phase", "NEW.phase='published'", "receipt")
                observe(db, "notifications", "INSERT", "NEW.thread_id IS NOT NULL", "journal")
                observe(db, "notifications", "UPDATE OF push", "NEW.push='lab:attempted'", "claim")
                observe(db, "thread_files", "INSERT", "1", "attachment")
                observe(db, "outbox", "INSERT", "1", "box")
                if cut == "boite":
                    db.execute("""CREATE TRIGGER refuse BEFORE INSERT ON thread_files
                               BEGIN SELECT RAISE(FAIL,'attachments offline'); END""")
                db.execute("""CREATE TRIGGER stop AFTER UPDATE OF phase ON lab_deliveries
                           WHEN NEW.phase='published' BEGIN SELECT RAISE(ABORT,'before commit'); END""")
            result = call(b, "start_task", {"title": "Trajet", "instructions": "Trouve le train."}, session=tip)
            assert not result["isError"], text_of(result)
            assert wait_until(lambda: b.logged("handback delivery failed"), timeout=45), b.log_tail(20)
            assert not tasks(b)[0].get("handed_back")
            crash(b)
            with closing(b.db()) as db, db:
                key, phase, payload = db.execute("SELECT reply_id,phase,pending FROM lab_deliveries").fetchone()
                assert phase == "ready" and paths[0] in payload
                assert not db.execute("SELECT 1 FROM notifications WHERE message_id=?", (key,)).fetchall()
                assert not db.execute("SELECT 1 FROM thread_files WHERE message_id=?", (key,)).fetchall()
                assert not db.execute("SELECT 1 FROM outbox WHERE ntfy_id LIKE 'handback:%'").fetchall()
                db.execute("DROP TRIGGER stop")
            rows = state.execute("SELECT content FROM messages WHERE 'm_'||message_uid=?", (key,)).fetchall()
            assert rows == ([] if cut == "profile" else [(answer,)])
            if cut == "profile":
                state.execute("DROP TRIGGER refuse")
            b.start()
            assert wait_until(lambda: tasks(b)[0].get("handed_back"), timeout=35), b.log_tail(20)
            item, = [i for i in page(b, root)["items"] if i.get("attachments")]
            assert (item["id"] == key if cut == "ready" else item["id"].startswith("o_"))
            note = check_item(b, root, item, paths[0], "train.txt")
            assert wait_until(lambda: any(p.get("n") == note for p in fakes.apns.payloads()))
            crash(b)
            b.start()
            again, = [i for i in page(b, root)["items"] if i.get("attachments")]
            assert again["id"] == item["id"]
            assert check_item(b, root, again, paths[0], "train.txt") == note
            check_receipts(b, root, 1)
            assert len([p for p in fakes.apns.payloads() if p.get("n") == note]) == 1
            assert len(streams) == 3
            with closing(b.db()) as db:
                seen = db.execute("SELECT step,level FROM observed").fetchall()
            for step in ("reserve", "receipt", "claim", "attachment" if cut == "ready" else "box"):
                assert [v for k, v in seen if k == step] == [2], seen
            assert ("journal", 2) in seen
            levels = state.execute("SELECT level FROM observed WHERE step='answer'").fetchall()
            assert levels and all(level == 2 for level, in levels), ("profile synchronous", levels)
    finally:
        fake.stop()
