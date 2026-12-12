"""Private pilot. A cached page survives a tail append, then needs a late file."""

import sqlite3
from contextlib import closing
from pathlib import Path

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, get, journal, pilot, send, uploaded


def test_replay_old_page_after_one_append_then_late_file(bridges):
    fake = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        b = pilot(bridges, fake)
        thread = get(b, "/v1/threads/main")["id"]
        root = f"/v1/threads/{thread}"
        timeline, changes = root + "/timeline", root + "/changes"
        question = "Quelle heure jeudi ?"
        sent = send(b, thread, "paged-history", question, agent=AGENT)
        assert sent.status_code == 200, sent.text
        assert wait_until(lambda: get(b, timeline)["pending"]["run"] is None, timeout=15)
        assert wait_until(lambda: len(journal(b)) == 1)
        note = get(b, "/v1/notifications/" + journal(b)[0]["id"])
        target, sid = note["m"], sent.json()["tip"]
        content = b"Jeudi 14 h - salle 3"
        upload = uploaded(b, "salle.txt", content)  # No upload between checkpoints.

        # As in test_lab_pilot, only the synthetic profile supplies extra traffic.
        # Add exactly one row in the second transaction, without a model reply.
        db_path = Path(b.config["hermes"]["home"]) / "profiles" / AGENT / "state.db"
        with closing(sqlite3.connect(db_path)) as db:
            t0, = db.execute("SELECT MAX(timestamp) FROM messages WHERE session_id=?", (sid,)).fetchone()

        def append_fixture(start, end):
            with closing(sqlite3.connect(db_path)) as db, db:
                db.executemany(
                    "INSERT INTO messages(id,display_order,session_id,role,content,timestamp,message_uid)"
                    " VALUES(?,?,?,?,?,?,?)",
                    ((n, n, sid, "user" if n % 2 else "assistant", f"Message {n}",
                      t0 + n / 1000, f"msg_{n:032x}") for n in range(start, end + 1)),
                )
                db.execute("UPDATE sessions SET message_count=? WHERE id=?", (end, sid))

        append_fixture(3, 82)
        initial = get(b, changes)
        assert initial["reset"] and initial["more_before"] and not initial["read_only"]
        assert initial["sync_cursor"] and initial["history_cursor"]
        assert [i["text"] for i in initial["items"]] == [f"Message {n}" for n in range(3, 83)]
        assert initial["order"] == [i["id"] for i in initial["items"]]
        assert len(set(initial["order"])) == 80
        boundary = initial["first"]  # Keep the original cursor even when the window moves.

        def old_page():
            page = get(b, timeline, before=boundary, limit=2)
            assert not page["reset"] and page["joins"] == boundary
            assert [(i["role"], i["text"]) for i in page["items"]] == [
                ("person", question), ("agent", ANSWER)]
            assert page["items"][1]["id"] == target
            return page["items"]

        def resume(previous):
            delta = get(b, changes, since=previous["sync_cursor"], compact=1)
            assert not delta["reset"] and not delta.get("unchanged") and not delta["read_only"]
            assert delta["version"] > previous["version"]
            assert delta["sync_cursor"] and delta["sync_cursor"] != previous["sync_cursor"]
            assert isinstance(delta["history_cursor"], str) and delta["history_cursor"]
            assert delta["deleted"] == []
            return delta

        cached = old_page()
        assert not cached[1].get("attachments")
        assert len({i["id"] for i in cached + initial["items"]}) == 82
        append_fixture(83, 83)
        tail = resume(initial)
        added, = tail["items"]
        assert (added["role"], added["text"]) == ("person", "Message 83")
        assert added["id"] not in {i["id"] for i in cached + initial["items"]}
        assert tail["removed"] == initial["order"][:1]
        assert tail["order"] == initial["order"][1:] + [added["id"]]
        assert old_page() == cached
        visible = initial["items"][1:] + [added]
        assert get(b, timeline, limit=80)["items"] == visible

        params = dict(agent=AGENT, run=note["ref"], session=sid, path=upload["path"])
        sent_file = b.post(root + "/lab-delivery", headers=AUTH, params=params)
        assert sent_file.status_code == 200 and sent_file.json()["message_id"] == target, sent_file.text
        late = resume(tail)
        assert late["order"] == tail["order"] and late["window"] == tail["window"]
        assert late["items"] == late["removed"] == []
        assert get(b, timeline, limit=80)["items"] == visible
        person, reply = old_page()
        assert person == cached[0]
        doc, = reply["attachments"]
        assert doc["path"] == upload["path"]
        data = b.get(root + "/attachments/" + doc["id"], headers=AUTH,
                     params={"agent": AGENT}, follow_redirects=True)
        assert data.status_code == 200 and data.content == content

        # Perform both observations even on the original bridge, which hashes sync_cursor.
        assert late["history_cursor"] != tail["history_cursor"], "late attachment missed"
        assert tail["history_cursor"] == initial["history_cursor"], "append invalidated an intact page"
    finally:
        fake.stop()
