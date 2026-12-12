"""Private pilot. Only an exact, inactive, authorized scope can reuse a checkpoint."""
import shutil
import sqlite3
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, get, journal, pilot, send


@pytest.fixture
def pair(bridges):
    fake = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        b = pilot(bridges, fake)
        b.stop()
        profiles = Path(b.config["hermes"]["home"]) / "profiles"
        b.config["agents"]["Wellness"] = dict(b.config["agents"]["Vie"], display_name="Wellness")
        shutil.copytree(profiles / AGENT, profiles / "wellness")
        b.start()
        ids = {}
        for agent in (AGENT, "wellness"):
            thread = ids[agent] = get(b, "/v1/threads/main", agent=agent)["id"]
            assert send(b, thread, "initial-" + agent, "Bonjour", agent=agent).status_code == 200
            assert wait_until(lambda: get(b, f"/v1/threads/{thread}/timeline", agent=agent)["pending"]["run"] is None)
        assert wait_until(lambda: len(journal(b)) >= 1)
        yield b, ids
    finally:
        fake.stop()


def test_interleaved_agents_and_restart_keep_exact_compact_cursor(pair):
    b, ids = pair
    path = f"/v1/threads/{ids[AGENT]}/changes"
    initial = get(b, path, tz="Europe/Paris")
    assert len(initial["items"]) == 2

    def unchanged(stage):
        view = get(b, path, tz="Europe/Paris", since=initial["sync_cursor"], compact=1)
        for key in ("sync_cursor", "history_cursor", "version", "thread", "pending"):
            assert view[key] == initial[key], (stage, key)
        assert view.get("unchanged") and not view["reset"] and "order" not in view and "window" not in view, stage
        assert not view["removed"] and not view["deleted"] and not view["items"]
        assert get(b, path, tz="Europe/Paris") == initial

    unchanged("warm")
    other = ids["wellness"]
    get(b, f"/v1/threads/{other}/changes", agent="wellness")
    unchanged("other read")
    assert send(b, other, "wellness-second", "Un second tour", agent="wellness").status_code == 200
    assert wait_until(lambda: get(b, f"/v1/threads/{other}/timeline", agent="wellness")["pending"]["run"] is None)
    unchanged("other write")
    b.restart()
    unchanged("restart")
    old = get(b, path, tz="Europe/Paris", since=initial["sync_cursor"])
    assert old["order"] == initial["order"] and not old.get("unchanged")
    assert b.get(path, headers=AUTH, params={"agent": "wellness", "since": initial["sync_cursor"]}).status_code == 404
    other_zone = get(b, path, tz="Europe/Brussels", since=initial["sync_cursor"], compact=1)
    assert other_zone["reset"] and not other_zone.get("unchanged") and len(other_zone["items"]) == 2
    with b.db() as db:
        db.execute("UPDATE lab_migration SET phase='maintenance'")
    denied = get(b, path, tz="Europe/Paris", since=initial["sync_cursor"], compact=1)
    assert denied["read_only"] and not denied.get("unchanged")
    with b.db() as db:
        db.execute("UPDATE lab_migration SET phase='active'")
    assert not get(b, path, tz="Europe/Paris", since=initial["sync_cursor"], compact=1).get("unchanged")

    live = get(b, path)
    resume = {"agent": AGENT, "since": live["sync_cursor"], "compact": 1}
    with b.db() as db:
        db.execute("UPDATE threads SET hidden=1 WHERE id=?", (ids[AGENT],))
    assert b.get(path, headers=AUTH, params=resume).status_code == 404
    with b.db() as db:
        db.execute("UPDATE threads SET hidden=0 WHERE id=?", (ids[AGENT],))
    assert not get(b, path, **resume).get("unchanged")
    with b.db() as db:
        db.execute("UPDATE lab_migration SET generation=generation+1")
    mismatch = get(b, path, **resume)
    assert mismatch["read_only"] and mismatch["reset"] and not mismatch.get("unchanged")


def test_mutations_follow_both_owners_and_failed_clock_aborts_write(pair):
    b, ids = pair
    with b.db() as db:
        a, c = [db.execute("SELECT agent FROM threads WHERE id=?", (t,)).fetchone()[0] for t in ids.values()]

        def ticks():
            return dict(db.execute("SELECT agent,tick FROM lab_agent_clock"))

        # Observe behaviour first, even on an earlier bridge that only has a global clock.
        db.commit()
        path = f"/v1/threads/{ids[AGENT]}/changes"
        mark = get(b, path)
        db.execute("UPDATE threads SET version=version+1 WHERE id=?", (ids["wellness"],))
        db.commit()
        view = get(b, path, since=mark["sync_cursor"], compact=1)
        assert view["version"] == mark["version"] and view.get("unchanged")
        initial = ticks()
        db.execute("INSERT INTO lab_deletions VALUES(?,?,?,?)", (a, ids[AGENT], "test", 1))
        assert ticks() == {**initial, a: initial[a] + 1}
        db.execute("UPDATE lab_deletions SET agent=?,thread_id=? WHERE item_id='test'", (c, ids["wellness"]))
        moved = ticks()
        assert moved == {**initial, a: initial[a] + 2, c: initial[c] + 1}
        db.execute("UPDATE lab_deletions SET version=2 WHERE item_id='test'")
        assert ticks() == {**moved, c: moved[c] + 1}
        db.execute("CREATE TRIGGER reject_tick BEFORE UPDATE ON lab_agent_clock BEGIN SELECT RAISE(IGNORE); END")
        with pytest.raises(sqlite3.IntegrityError, match="missing lab agent clock"):
            db.execute("DELETE FROM lab_deletions WHERE item_id='test'")
        assert db.execute("SELECT count(*) FROM lab_deletions WHERE item_id='test'").fetchone()[0] == 1
        with pytest.raises(sqlite3.IntegrityError, match="missing lab agent clock"):
            db.execute("UPDATE lab_migration SET phase='maintenance'")
        assert db.execute("SELECT phase FROM lab_migration").fetchone()[0] == "active"
        db.execute("DROP TRIGGER reject_tick")
        db.execute("DELETE FROM lab_deletions WHERE item_id='test'")
        assert ticks() == {**moved, c: moved[c] + 2}


def test_pre_agent_clock_schema_requires_new_snapshot(pair):
    b, ids = pair
    path = f"/v1/threads/{ids[AGENT]}/changes"
    initial = get(b, path)
    b.stop()
    with b.db() as db:
        db.execute("CREATE TABLE IF NOT EXISTS lab_clock(singleton INTEGER PRIMARY KEY, tick INTEGER NOT NULL)")
        db.execute("INSERT OR REPLACE INTO lab_clock VALUES(1,500)")
        db.execute("DROP TABLE IF EXISTS lab_agent_clock")
        db.execute("CREATE TRIGGER IF NOT EXISTS lab_tick_threads_UPDATE AFTER UPDATE ON threads "
                   "BEGIN UPDATE lab_clock SET tick=tick+1 WHERE singleton=1; END")
    b.start()
    first = get(b, path, since=initial["sync_cursor"], compact=1)
    assert first["reset"] and first["items"] == initial["items"] and first["version"] >= 500
    assert not first.get("unchanged")
    with b.db() as db:
        db.execute("UPDATE threads SET version=version+1 WHERE id=?", (ids[AGENT],))
    next_page = get(b, path, since=first["sync_cursor"], compact=1)
    assert not next_page.get("unchanged") and next_page["version"] > first["version"]
