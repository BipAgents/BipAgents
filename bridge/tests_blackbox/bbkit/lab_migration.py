"""Fault injection on a private staging copy, before the importer's write guards."""

import sqlite3
from contextlib import closing


def copy_db(src, dst):
    assert src.is_file(), src
    with closing(sqlite3.connect(src)) as a, closing(sqlite3.connect(dst)) as b:
        a.backup(b)


def omit_reply(lab, folder, note, *, keep_notification):
    """Leave the input, client receipt, session and shared file bytes intact."""
    agent, thread, message = note["agent"], note["c"], note["m"]
    assert note["type"] == "reply" and message.startswith("m_")
    with lab.database(folder / "state.db") as db:
        removed = db.execute(
            "DELETE FROM messages WHERE message_uid=? AND session_id=? AND role='assistant'",
            (message.removeprefix("m_"), note["session_id"]),
        )
        assert removed.rowcount == 1

    with lab.database(folder / "bridge.db") as db:
        target = (agent, thread, message)
        db.execute("DELETE FROM thread_files WHERE agent=? AND thread_id=? AND message_id=?", target)
        if not keep_notification:
            removed = db.execute(
                "DELETE FROM notifications WHERE agent=? AND thread_id=? AND message_id=? "
                "AND id=? AND type='reply' AND ref_id=?",
                (*target, note["id"], note["ref"]),
            )
            assert removed.rowcount == 1
