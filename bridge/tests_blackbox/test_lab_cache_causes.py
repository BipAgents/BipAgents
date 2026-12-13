"""D1. Synthetic private fixture. No apps, SSE, external models or real accounts."""
import os
import sqlite3
import time
from contextlib import closing
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, get, journal, pilot, send

ZONE = "Europe/Paris"


@pytest.fixture
def ready(bridges):
    fake = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        b = pilot(bridges, fake)
        thread = get(b, "/v1/threads/main")["id"]
        root = f"/v1/threads/{thread}"
        assert send(b, thread, "d1-first", "Jeudi ?", agent=AGENT).status_code == 200
        assert wait_until(lambda: get(b, root + "/timeline")["pending"]["run"] is None)
        assert wait_until(lambda: len(journal(b)) == 1 and journal(b)[0]["push"] != "pending")
        profile = Path(b.config["hermes"]["home"]) / "profiles" / AGENT / "state.db"
        yield b, thread, root + "/changes", profile
    finally:
        fake.stop()


def fill(profile, count):
    with closing(sqlite3.connect(profile)) as db, db:
        sid, t = db.execute("SELECT session_id,MAX(timestamp) FROM messages").fetchone()
        db.executemany("INSERT INTO messages(id,display_order,session_id,role,content,timestamp,message_uid)"
                       " VALUES(?,?,?,?,?,?,?)", (
                           (n, n, sid, "user" if n % 2 else "assistant", f"Line {n}", t + n / 1000, f"msg_{n:032x}")
                           for n in range(3, count + 1)))
        db.execute("UPDATE sessions SET message_count=? WHERE id=?", (count, sid))


def resume(b, path, initial):
    r = b.get(path, headers=AUTH, params=dict(agent=AGENT, tz=ZONE, since=initial["sync_cursor"], compact=1))
    assert r.status_code == 200
    view = r.json()
    print("D1", "bytes", len(r.content), "version delta", view["version"] - initial["version"],
          "order", len(view.get("order", [])), "history changed", initial["history_cursor"] != view["history_cursor"])
    return view


def exact(view, initial):
    assert view.get("unchanged") is True
    assert not view["reset"] and not view["read_only"]
    assert view["items"] == view["removed"] == view["deleted"] == []
    assert "order" not in view and "window" not in view
    for field in ("version", "sync_cursor", "history_cursor", "thread", "pending"):
        assert view[field] == initial[field]


def test_reply_read_is_badge_only(ready):
    b, thread, path, profile = ready
    fill(profile, 80)
    initial = get(b, path, tz=ZONE)
    assert len(initial["items"]) == 80 and get(b, "/v1/threads/main")["unread"] == 1
    for expected in [1, 0]:
        r = b.post("/v1/notifications/read", headers=AUTH, json=dict(agent=AGENT, thread=thread, others=True))
        assert r.status_code == 200 and len(r.json()["read"]) == expected
        assert get(b, "/v1/threads/main")["unread"] == 0
        assert journal(b)[0]["read_at"] is not None
        exact(resume(b, path, initial), initial)
    assert get(b, path, tz=ZONE) == initial
    with closing(b.db()) as db, db:
        db.execute("UPDATE notifications SET hidden=1")
    changed = resume(b, path, initial)
    assert not changed.get("unchanged") and changed["version"] == initial["version"] + 1
    assert changed["history_cursor"] != initial["history_cursor"]


def test_cold_interposed_zone(ready):
    b, _, path, profile = ready
    fill(profile, 89)
    # Force noon, so the two projections agree even during the midnight boundary.
    with closing(sqlite3.connect(profile)) as db, db:
        db.execute("UPDATE messages SET timestamp=1765022400+id")
    paris = get(b, path, tz=ZONE)
    assert len(paris["order"]) == 80
    utc = get(b, path)
    assert utc["items"] == paris["items"] and utc["version"] == paris["version"]
    assert utc["sync_cursor"] != paris["sync_cursor"] and utc["history_cursor"] != paris["history_cursor"]
    exact(resume(b, path, paris), paris)
    assert get(b, path, tz=ZONE) == paris
    foreign = resume(b, path, utc)
    assert foreign["reset"] and foreign == paris
    assert get(b, path) == utc
    with closing(sqlite3.connect(profile)) as db, db:
        db.execute("UPDATE messages SET content='edit' WHERE id=3")
        db.execute("UPDATE messages SET content='Line 3' WHERE id=3")
    changed = resume(b, path, paris)
    assert not changed.get("unchanged") and changed["history_cursor"] != paris["history_cursor"]
    assert changed["version"] == paris["version"] + 2 and changed["order"] == paris["order"]


def test_zone_boundary_and_eviction_cannot_restore_an_old_cursor(ready):
    b, _, path, profile = ready
    fill(profile, 82)
    with closing(sqlite3.connect(profile)) as db, db:
        db.execute("UPDATE messages SET timestamp=1765063800+id")  # 23:30 UTC, next day in Paris
    paris = get(b, path, tz=ZONE)
    utc = get(b, path)
    assert utc["items"][0]["day"] != paris["items"][0]["day"]
    back = resume(b, path, paris)
    assert not back.get("unchanged") and back["history_cursor"] != paris["history_cursor"]
    assert get(b, path, tz=ZONE)["items"] == paris["items"]
    with closing(sqlite3.connect(profile)) as db, db:
        db.execute("UPDATE messages SET timestamp=1765022400+id")
    fresh = get(b, path, tz=ZONE)
    assert get(b, path)["items"] == fresh["items"]
    with closing(b.db()) as db, db:
        assert db.execute("DELETE FROM lab_windows WHERE sync_cursor=?", (fresh["sync_cursor"],)).rowcount == 1
    expired = resume(b, path, fresh)
    assert expired["reset"] and expired["items"] == fresh["items"]
    assert expired["history_cursor"] != fresh["history_cursor"]


@pytest.mark.skipif(os.getenv("LAB_D1_OBSERVE") != "1", reason="optional 30s scheduler probe")
@pytest.mark.parametrize("count", [9, 82])
def test_first_notes_cycle(ready, count):
    b, _, path, profile = ready
    fill(profile, count)
    # Install before the baseline. Record categories only, even inside the fixture.
    with closing(sqlite3.connect(profile)) as db, db:
        db.execute("CREATE TABLE d1_events(op TEXT, notes INTEGER)")
        for table in ("sessions", "messages"):
            for op, row in (("INSERT", "NEW"), ("UPDATE", "NEW"), ("DELETE", "OLD")):
                title = (f"{row}.title" if table == "sessions" else
                         f"(SELECT title FROM sessions WHERE id={row}.session_id)")
                db.execute(f"""CREATE TRIGGER d1_{table}_{op} AFTER {op} ON {table} BEGIN
                    INSERT INTO d1_events VALUES('{table}.{op}',{title} GLOB 'BipAgents · notes · *');
                    END""")
        start, = db.execute("SELECT tick FROM lab_clock").fetchone()
    with closing(b.db()) as db:
        bridge, = db.execute("SELECT tick FROM lab_agent_clock WHERE agent=?", (AGENT,)).fetchone()
    initial = get(b, path, tz=ZONE)
    assert initial["version"] == bridge + start
    assert len(initial["items"]) == min(count, 80)
    time.sleep(36)
    with closing(sqlite3.connect(profile)) as db:
        ops = db.execute("SELECT op,notes FROM d1_events ORDER BY rowid").fetchall()
        delta = db.execute("SELECT tick FROM lab_clock").fetchone()[0] - start
    print("D1 notes", count, "profile delta", delta, "ops", ops)
    with closing(b.db()) as db:
        assert db.execute("SELECT tick FROM lab_agent_clock WHERE agent=?", (AGENT,)).fetchone() == (bridge,)
    after = resume(b, path, initial)
    if count == 9:
        assert ops == [] and delta == 0
        exact(after, initial)
    else:
        assert delta == 11 and len(ops) == 11 and all(flag == 1 for _, flag in ops)
        assert ops[0][0] == "sessions.INSERT" and ops[-1][0] == "sessions.DELETE"
        assert after["version"] == initial["version"] + delta and not after.get("unchanged")
        assert after["history_cursor"] != initial["history_cursor"] and after["order"] == initial["order"]
        assert after["items"] == after["removed"] == after["deleted"] == []
        assert get(b, path, tz=ZONE)["items"] == initial["items"]
