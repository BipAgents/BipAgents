"""The same one-line slide, with and without a concurrent old mutation."""
import sqlite3
from contextlib import closing
from pathlib import Path

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_agent_cache import pair  # noqa: F401  (pytest fixture)
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, get, journal, pilot, send, uploaded


def test_history_requires_all_writes_to_be_tail_writes(bridges):
    fake = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        b = pilot(bridges, fake)
        thread = get(b, "/v1/threads/main")["id"]
        root = f"/v1/threads/{thread}"
        path = root + "/changes"
        sent = send(b, thread, "history-mixed", "Jeudi ?", agent=AGENT)
        assert sent.status_code == 200, sent.text
        assert wait_until(lambda: get(b, root + "/timeline")["pending"]["run"] is None, timeout=15)
        assert wait_until(lambda: len(journal(b)) == 1)
        sid = sent.json()["tip"]
        note = get(b, "/v1/notifications/" + journal(b)[0]["id"])
        upload = uploaded(b, "train.txt", b"Train de 16h")
        profile = Path(b.config["hermes"]["home"]) / "profiles" / AGENT / "state.db"

        def slide(last, n, sql=()):
            with closing(sqlite3.connect(profile)) as db, db:
                db.executemany(
                    "INSERT INTO messages(id,display_order,session_id,role,content,timestamp,message_uid)"
                    " VALUES(?,?,?,?,?,?,?)",
                    ((i, i, sid, "user" if i % 2 else "assistant", f"Message {i}",
                      t0 + i / 1000, f"msg_{i:032x}") for i in range(last + 1, n + 1)),
                )
                db.execute("UPDATE sessions SET message_count=? WHERE id=?", (n, sid))
                for statement in sql:
                    assert db.execute(statement).rowcount == 1

        def resume(old, n, *, intact):
            delta = get(b, path, since=old["sync_cursor"], compact=1)
            assert not delta["reset"] and not delta.get("unchanged")
            assert delta["version"] > old["version"] and delta["sync_cursor"] != old["sync_cursor"]
            added, = delta["items"]
            assert added["text"] == f"Message {n}"
            assert delta["order"] == old["order"][1:] + [added["id"]]
            assert delta["removed"] == old["order"][:1] and delta["deleted"] == []
            assert (delta["history_cursor"] == old["history_cursor"]) == intact
            assert get(b, path)["history_cursor"] == delta["history_cursor"]
            return delta

        with closing(sqlite3.connect(profile)) as db:
            t0, = db.execute("SELECT MAX(timestamp) FROM messages WHERE session_id=?", (sid,)).fetchone()
        slide(2, 80)
        initial = get(b, path)
        assert len(initial["order"]) == 80
        slide(80, 81)
        one = resume(initial, 81, intact=True)
        slide(81, 82)
        two = resume(one, 82, intact=True)
        slide(82, 83)
        baseline = resume(two, 83, intact=True)
        anchor = initial["order"][2]
        assert anchor not in baseline["order"]

        def text():
            return get(b, root + "/timeline", around=anchor, before_count=0, after_count=0)["items"][0]["text"]

        assert text() == "Message 3"
        slide(83, 84, ["UPDATE messages SET content='edited' WHERE id=3"])
        edited = resume(baseline, 84, intact=False)
        assert text() == "edited"
        slide(84, 85, ["UPDATE messages SET content='temporary' WHERE id=3",
                       "UPDATE messages SET content='edited' WHERE id=3"])
        undone = resume(edited, 85, intact=False)
        assert text() == "edited"
        slide(85, 86, ["DELETE FROM messages WHERE id=4"])
        gone = resume(undone, 86, intact=False)
        slide(86, 87)
        clean = resume(gone, 87, intact=True)
        # Another reader must get the same current marker, even across a restart.
        b.restart()
        cold = get(b, path, since=baseline["sync_cursor"], compact=1)
        assert cold["history_cursor"] == clean["history_cursor"] != baseline["history_cursor"]
        assert cold["sync_cursor"] == clean["sync_cursor"]

        # Two independent stores commit before the same next GET.
        slide(87, 88)
        params = dict(agent=AGENT, run=note["ref"], session=sid, path=upload["path"])
        delivery = b.post(root + "/lab-delivery", headers=AUTH, params=params)
        assert delivery.status_code == 200 and delivery.json()["message_id"] == note["m"]
        cold = resume(cold, 88, intact=False)
        reply = get(b, root + "/timeline", around=note["m"], before_count=0, after_count=0)["items"][0]
        assert reply["id"] == note["m"] and reply["attachments"][0]["path"] == upload["path"]

        # An absent observer cannot certify even a seemingly identical window.
        with closing(sqlite3.connect(profile)) as db, db:
            db.execute("DROP TRIGGER lab_tick_messages_UPDATE")
        for value in ("external", "more external"):
            with closing(sqlite3.connect(profile)) as db, db:
                db.execute("UPDATE messages SET content=? WHERE id=3", (value,))
            newer = get(b, path, since=cold["sync_cursor"], compact=1)
            assert not newer.get("unchanged") and newer["order"] == cold["order"]
            assert newer["history_cursor"] != cold["history_cursor"] and text() == value
            cold = newer
    finally:
        fake.stop()


def test_history_bound_to_profile_and_access(pair):
    b, ids = pair
    path = f"/v1/threads/{ids[AGENT]}/changes"
    initial = get(b, path)
    other = get(b, f"/v1/threads/{ids['wellness']}/changes", agent="wellness")
    assert initial["history_cursor"] != other["history_cursor"]
    assert get(b, path, since=other["sync_cursor"], compact=1) == initial
    with b.db() as db:
        db.execute("UPDATE threads SET hidden=1 WHERE id=?", (ids[AGENT],))
    params = dict(agent=AGENT, since=initial["sync_cursor"], compact=1)
    assert b.get(path, headers=AUTH, params=params).status_code == 404
    with b.db() as db:
        db.execute("UPDATE threads SET hidden=0 WHERE id=?", (ids[AGENT],))
    shown = get(b, path, **params)
    assert shown["history_cursor"] != initial["history_cursor"]
    assert get(b, f"/v1/threads/{ids['wellness']}/changes", agent="wellness") == other

    device = b.post("/v1/device-keys", headers=AUTH, json={"name": "History tablet"}).json()
    auth = {"Authorization": "Bearer " + device["key"]}
    granted = get(b, path, since=shown["sync_cursor"], compact=1)
    assert granted["history_cursor"] != shown["history_cursor"]
    params["since"] = granted["sync_cursor"]
    tablet = b.get(path, headers=auth, params=params)
    assert tablet.status_code == 200 and tablet.json()["history_cursor"] == granted["history_cursor"]
    assert b.delete("/v1/device-keys/" + device["id"], headers=AUTH).status_code == 200
    assert b.get(path, headers=auth, params=params).status_code in (401, 403)
    revoked = get(b, path, **params)
    assert revoked["history_cursor"] != granted["history_cursor"]

    # Same path, same clocks and contents, different physical database.
    b.stop()
    profile = Path(b.config["hermes"]["home"]) / "profiles" / AGENT / "state.db"
    copy = profile.with_suffix(".copy")
    with closing(sqlite3.connect(profile)) as src, closing(sqlite3.connect(copy)) as dst:
        src.backup(dst)
    copy.replace(profile)
    b.start()
    replaced = get(b, path, since=revoked["sync_cursor"], compact=1)
    assert replaced["reset"] and not replaced.get("unchanged")
    assert replaced["history_cursor"] != revoked["history_cursor"]
    with b.db() as db:
        db.execute("UPDATE lab_migration SET generation=generation+1")
    mismatch = get(b, path, since=replaced["sync_cursor"], compact=1)
    assert mismatch["read_only"] and mismatch["reset"]
    assert mismatch["history_cursor"] != replaced["history_cursor"]
