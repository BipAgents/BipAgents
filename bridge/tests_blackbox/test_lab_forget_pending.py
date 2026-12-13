"""Private Rust pilot, two device identities and an inherited send without a receipt."""
from contextlib import closing
from datetime import datetime, timedelta, timezone

import pytest

from test_lab_dispatch import devices
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, get, pilot

CLIENT = "c-inherited-unsent"
WORDS = "Document du laboratoire"


@pytest.fixture
def pending(bridges):
    turns = []

    def answer(body):
        if body.get("stream"):
            turns.append(1)
        return {"content": ANSWER}

    model = MockOpenAI(answer).start()
    try:
        b = pilot(bridges, model)
        thread = get(b, "/v1/threads/main")["id"]
        keys = devices(b)
        stamp = datetime.now(timezone.utc).isoformat(timespec="milliseconds")
        with closing(b.db()) as db, db:
            agent, = db.execute("SELECT agent FROM threads WHERE id=?", (thread,)).fetchone()
            db.execute("INSERT INTO thread_sends(agent,client_id,thread_id,text,created_at) VALUES(?,?,?,?,?)",
                       (agent, CLIENT, thread, WORDS, stamp))
            db.execute("INSERT INTO thread_instant(agent,client_id,thread_id,text,created_at) VALUES(?,?,?,?,?)",
                       (agent, CLIENT, thread, "Bien reçu", stamp))
        yield b, thread, keys, turns
    finally:
        model.stop()


def age_pending(b, thread):
    # Move both inherited rows past LOST_AFTER without sleeping or changing their relative time.
    stamp = (datetime.now(timezone.utc) - timedelta(minutes=1)).isoformat(timespec="milliseconds")
    with closing(b.db()) as db, db:
        for table in ("thread_sends", "thread_instant"):
            updated = db.execute(f"UPDATE {table} SET created_at=? WHERE thread_id=? AND client_id=?",
                                 (stamp, thread, CLIENT))
            assert updated.rowcount == 1


def test_explicit_delete_reaches_other_device_without_sse(pending):
    b, thread, (first, second), turns = pending
    root = f"/v1/threads/{thread}"
    path = root + "/sends/" + CLIENT
    params = {"agent": AGENT}

    def changes(headers=second, **extra):
        r = b.get(root + "/changes", params={**params, **extra}, headers=headers)
        assert r.status_code == 200
        return r.json()

    # The second device goes offline while the instant reply is still visible.
    before = changes()
    ids = {"s_" + CLIENT, "i_" + CLIENT}
    assert ids.issubset(before["order"])
    assert next(i for i in before["items"] if i["id"] == "s_" + CLIENT)["sending"]
    line = next(i for i in before["items"] if i["id"] == "i_" + CLIENT)
    assert line["instant"] and line["answers"] == CLIENT

    # On the first device a lost send hides its reply before any explicit deletion.
    age_pending(b, thread)
    lost = changes(headers=first)
    assert "s_" + CLIENT in lost["order"] and "i_" + CLIENT not in lost["order"]
    assert next(i for i in lost["items"] if i["id"] == "s_" + CLIENT)["not_sent"]
    assert not any(i["id"] == "i_" + CLIENT for i in lost["items"])
    assert lost["deleted"] == []
    assert b.delete(path, headers=first, params=params).status_code == 200
    with closing(b.db()) as db:
        version, = db.execute("SELECT version FROM threads WHERE id=?", (thread,)).fetchone()
        assert db.execute("SELECT dirty FROM lab_migration").fetchone()[0] == 1
    assert version > 0
    b.restart()
    delta = changes(since=before["sync_cursor"], compact=1)
    assert not delta["reset"]
    assert delta["deleted"] == [dict(id=item, version=version) for item in sorted(ids)]
    assert ids.isdisjoint(delta["removed"]) and ids.isdisjoint(delta["order"])
    assert changes(headers=first, since=lost["sync_cursor"])["deleted"] == delta["deleted"]
    repeat = changes(since=delta["sync_cursor"])
    assert repeat["deleted"] == [] and repeat["items"] == []
    assert b.delete(path, headers=first, params=params).status_code == 404
    assert changes(since="expired")["reset"]
    # Lose the older checkpoint exactly as the 32-window retention policy does.
    # A reset must leave the new checkpoint canonical for other readers.
    with closing(b.db()) as db, db:
        assert db.execute("DELETE FROM lab_windows WHERE thread_id=? AND sync_cursor=?",
                          (thread, before["sync_cursor"])).rowcount == 1
    reset = changes(since=before["sync_cursor"], compact=1)
    assert reset["reset"] and reset["sync_cursor"] == delta["sync_cursor"]
    assert reset["deleted"] == [{"id": "s_" + CLIENT, "version": version}]
    assert not reset["removed"] and ids.isdisjoint(reset["order"])
    cold = changes()
    assert cold["reset"] and not cold["deleted"] and cold["items"] == reset["items"]
    current = changes(since=reset["sync_cursor"], compact=1)
    assert current["unchanged"] and current["deleted"] == current["items"] == []
    payload = dict(agent=AGENT, client_id=CLIENT, text=WORDS)
    assert b.post(root + "/messages", headers=second, json=payload).status_code == 409
    with closing(b.db()) as db:
        assert not db.execute("SELECT 1 FROM lab_requests WHERE client_id=?", (CLIENT,)).fetchone()
        assert not db.execute("SELECT 1 FROM thread_sends WHERE client_id=?", (CLIENT,)).fetchone()
        assert not db.execute("SELECT 1 FROM thread_instant WHERE client_id=?", (CLIENT,)).fetchone()
    assert not turns
    payload["client_id"] = "new-deliberate-send"
    assert b.post(root + "/messages", headers=second, json=payload).status_code == 200
    assert b.delete(root + "/sends/" + payload["client_id"], headers=first, params=params).status_code == 409


def test_delete_refuses_maintenance_and_rolls_back_both_rows(pending):
    b, thread, keys, turns = pending
    age_pending(b, thread)
    path = f"/v1/threads/{thread}/sends/{CLIENT}"

    def attempt():
        return b.delete(path, headers=keys[0], params={"agent": AGENT}).status_code

    def snapshot():
        with closing(b.db()) as db:
            return [list(map(tuple, db.execute(sql))) for sql in (
                "SELECT version,updated_at FROM threads ORDER BY id", "SELECT dirty FROM lab_migration",
                "SELECT * FROM thread_sends", "SELECT * FROM thread_instant", "SELECT * FROM lab_deletions")]

    with closing(b.db()) as db, db:
        db.execute("UPDATE lab_migration SET phase='maintenance'")
    before = snapshot()
    assert attempt() == 423
    assert snapshot() == before
    with closing(b.db()) as db, db:
        db.execute("UPDATE lab_migration SET phase='active'")
        db.execute("""CREATE TRIGGER reject_second_marker BEFORE INSERT ON lab_deletions
                      WHEN substr(NEW.item_id,1,2)='i_' BEGIN SELECT RAISE(ABORT,'test'); END""")
    before = snapshot()
    assert attempt() == 500
    assert snapshot() == before
    with closing(b.db()) as db, db:
        db.execute("DROP TRIGGER reject_second_marker")
    assert attempt() == 200
    assert not turns
