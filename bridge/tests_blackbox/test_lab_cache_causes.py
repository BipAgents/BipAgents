"""D1. Synthetic private fixture. No apps, SSE, external models or real accounts."""
import json
import os
import sqlite3
import threading
import time
from contextlib import closing
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, _persistent_messages, get, journal, pilot, send, uploaded

ZONE = "Europe/Paris"
POINTS = "Notes de test pour jeudi."


@pytest.fixture
def notes():
    entered, release = threading.Event(), threading.Event()
    release.set()
    return entered, release, []


@pytest.fixture
def ready(bridges, notes):
    entered, release, calls = notes

    def model(body):
        if body.get("stream") and "<!--bip:notes-->" in str(_persistent_messages(body["messages"])[-1]):
            calls.append(body)
            entered.set()
            assert release.wait(25)
            return {"content": POINTS}
        return {"content": ANSWER}

    fake = MockOpenAI(model).start()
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
        release.set()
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
    # The phone in the other zone reads, then a message comes: only an addition for the first one too.
    get(b, path)
    with closing(sqlite3.connect(profile)) as db, db:
        db.execute("INSERT INTO messages(id,display_order,session_id,role,content,timestamp,message_uid) "
                   "SELECT 90,90,session_id,'user','Line 90',timestamp+1,? FROM messages WHERE id=89", (f"msg_{90:032x}",))
        db.execute("UPDATE sessions SET message_count=message_count+1 WHERE id=(SELECT session_id FROM messages WHERE id=90)")
    tail = resume(b, path, changed)
    assert tail["history_cursor"] == changed["history_cursor"] and [i["text"] for i in tail["items"]] == ["Line 90"]


def test_zone_boundary_keeps_each_cursor_and_eviction_never_restores_one(ready):
    b, _, path, profile = ready
    fill(profile, 82)
    with closing(sqlite3.connect(profile)) as db, db:
        db.execute("UPDATE messages SET timestamp=1765063800+id")  # 23:30 UTC, next day in Paris
    paris = get(b, path, tz=ZONE)
    utc = get(b, path)
    assert utc["items"][0]["day"] != paris["items"][0]["day"]
    exact(resume(b, path, paris), paris)   # nothing written: each zone compares with its own last window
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
def test_first_notes_cycle(ready, count, notes):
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
        sid, = db.execute("SELECT session_id FROM messages WHERE id=1").fetchone()
        clock = db.execute("SELECT * FROM lab_clock").fetchone()
        start, = db.execute("SELECT tick FROM lab_clock").fetchone()
    with closing(b.db()) as db:
        bridge, = db.execute("SELECT tick FROM lab_agent_clock WHERE agent=?", (AGENT,)).fetchone()
    initial = get(b, path, tz=ZONE)
    assert initial["version"] == bridge + start
    assert len(initial["items"]) == min(count, 80)
    if count == 9:
        time.sleep(36)
        assert not notes[0].is_set()
    else:
        assert notes[0].wait(45)
        check_points(b, sid, notes)
    with closing(sqlite3.connect(profile)) as db:
        ops = db.execute("SELECT op,notes FROM d1_events ORDER BY rowid").fetchall()
        delta = db.execute("SELECT tick FROM lab_clock").fetchone()[0] - start
        current = db.execute("SELECT * FROM lab_clock").fetchone()
    print("D1 notes", count, "profile delta", delta, "ops", ops)
    with closing(b.db()) as db:
        assert db.execute("SELECT tick FROM lab_agent_clock WHERE agent=?", (AGENT,)).fetchone() == (bridge,)
    after = resume(b, path, initial)
    assert ops == [] and delta == 0 and current == clock
    assert not (b.state_dir / "briefs" / "scratch.json").exists()
    exact(after, initial)
    assert get(b, path, tz=ZONE) == initial
    if count == 82:
        # The notes must not steal tail_session from the next append.
        with closing(sqlite3.connect(profile)) as db, db:
            db.execute("INSERT INTO messages(id,display_order,session_id,role,content,timestamp,message_uid) "
                       "SELECT 83,83,session_id,'user','Line 83',timestamp+0.001,? FROM messages WHERE id=82",
                       (f"msg_{83:032x}",))
            db.execute("UPDATE sessions SET message_count=message_count+1 WHERE id=?", (sid,))
        tail = resume(b, path, initial)
        assert tail["version"] == initial["version"] + 2 and tail["order"][:-1] == initial["order"][1:]
        assert tail["history_cursor"] == initial["history_cursor"] and tail["items"][0]["text"] == "Line 83"


def check_points(b, sid, notes):
    path = b.state_dir / "briefs" / AGENT / f"{sid}.json"
    assert wait_until(lambda: json.loads(path.read_text())["points"] == POINTS)
    state = json.loads(path.read_text())
    assert state["upto"] == state["count"] == 82
    call, = notes[2]
    assert "Line 82" in str(_persistent_messages(call["messages"])[-1])
    brief = get(b, "/v1/live/brief", session=sid)
    assert brief["points_at"] == state["points_at"] and POINTS in brief["text"]


@pytest.mark.skipif(os.getenv("LAB_D1_OBSERVE") != "1", reason="optional 30s scheduler probe")
def test_changes_during_notes(ready, notes):
    b, thread, path, profile = ready
    entered, release, _ = notes
    release.clear()
    fill(profile, 82)
    note = get(b, "/v1/notifications/" + journal(b)[0]["id"])
    upload = uploaded(b, "train.txt", b"Train de 16h")
    with closing(sqlite3.connect(profile)) as db:
        sid, = db.execute("SELECT session_id FROM messages WHERE id=1").fetchone()
    initial = get(b, path, tz=ZONE)
    assert initial["more_before"] and len(initial["order"]) == 80
    assert entered.wait(45)
    exact(resume(b, path, initial), initial)

    def invalidated(old, ticks=None):
        new = resume(b, path, old)
        assert not new.get("unchanged")
        assert new["history_cursor"] != old["history_cursor"] and new["sync_cursor"] != old["sync_cursor"]
        if ticks is not None:
            assert new["version"] == old["version"] + ticks
        return new

    # Old row outside the window, changed and restored in separate commits.
    with closing(sqlite3.connect(profile)) as db:
        original, = db.execute("SELECT content FROM messages WHERE id=1").fetchone()
        for value in ("corrected", original):
            with db:
                assert db.execute("UPDATE messages SET content=? WHERE id=1", (value,)).rowcount == 1
    edited = invalidated(initial, 2)
    assert edited["order"] == initial["order"]
    with closing(b.db()) as db, db:
        assert db.execute("UPDATE thread_segments SET linked='moved' WHERE agent=? AND session_id=?",
                          (AGENT, sid)).rowcount == 1
    linked = invalidated(edited, 1)
    params = dict(agent=AGENT, run=note["ref"], session=sid, path=upload["path"])
    delivery = b.post(f"/v1/threads/{thread}/lab-delivery", headers=AUTH, params=params)
    assert delivery.status_code == 200 and delivery.json()["message_id"] == note["m"]
    late = invalidated(linked)
    with closing(sqlite3.connect(profile)) as db, db:
        assert db.execute("DELETE FROM messages WHERE id=1").rowcount == 1
    # No intervening GET. Completion must not erase the unseen deletion.
    release.set()
    check_points(b, sid, notes)
    gone = invalidated(late, 1)
    assert get(b, path, tz=ZONE)["history_cursor"] == gone["history_cursor"]


def test_persistent_hidden_lookalike_is_observed(ready):
    b, _, path, profile = ready
    initial = get(b, path, tz=ZONE)
    with closing(sqlite3.connect(profile)) as db, db:
        db.execute("INSERT INTO sessions(id,title,hidden,started_at) VALUES('tmp','BipAgents · notes · aabbccdd',1,1)")
        db.execute("INSERT INTO messages(session_id,role,content,timestamp) VALUES('tmp','user','<!--bip:notes-->',2)")
        for _ in range(7):
            db.execute("UPDATE sessions SET api_call_count=api_call_count+1 WHERE id='tmp'")
        db.execute("DELETE FROM messages WHERE session_id='tmp'")
        db.execute("DELETE FROM sessions WHERE id='tmp'")
    changed = resume(b, path, initial)
    assert changed["version"] == initial["version"] + 11 and not changed.get("unchanged")
    assert changed["history_cursor"] != initial["history_cursor"] and changed["order"] == initial["order"]


def test_private_card_notice_invalidates_an_unchanged_owner_window(ready):
    b, _, path, profile = ready
    initial = get(b, path, tz=ZONE)
    exact(resume(b, path, initial), initial)
    with closing(sqlite3.connect(profile)) as db:
        sid, = db.execute("SELECT DISTINCT session_id FROM messages").fetchone()

    # No SQLite change, no pending approval, no action and no outbox entry.
    # Two placements in the same decision group must add only one line.
    now = time.time()
    notice = dict(key="handback:card-unconfirmed-" + "cd" * 32, owner_only=True,
                  session=sid, notify=False, at=now, next=0.0)
    place = dict(agent=AGENT, session=sid, report=sid, at=now, followup=notice)
    (b.state_dir / "card-places.json").write_text(json.dumps({
        "bip-mail-one": place, "bip-mail-two": place}))
    changed = resume(b, path, initial)
    assert not changed.get("unchanged")
    [line] = [row for row in changed["items"] if (row.get("notice") or {}).get("code") == "card_unconfirmed"]
    assert line["kind"] == "notice" and line["notice"]["text"]
    assert changed["order"].count(line["id"]) == 1
    exact(resume(b, path, changed), changed)
