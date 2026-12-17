"""Cross the offline repair boundary with two real Rust turns and a previously issued cursor.

The synthetic source here comes from the bridge under test without lab mode.
Real 1.2.1 / Hermes source generation is separately exercised by scripts/refonte-lab.
"""

import importlib.util
from contextlib import closing
from pathlib import Path

import pytest
from bbkit.common import AUTH
from bbkit.lab_migration import copy_db, omit_reply
from bbkit.servers import wait_until
from test_empty_sessions import idle
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send
from test_voice_and_approvals import register

REPO = Path(__file__).resolve().parents[2]
SQL = REPO / "bridge-rs/src/threads/lab.sql"
# scripts/ stays private (scripts/public-paths.txt): the public repository has no laboratory migration
LAB = REPO / "scripts/refonte-lab/migration.py"
needs_lab = pytest.mark.skipif(not LAB.is_file(), reason="scripts/refonte-lab/ is private, not in this export")
ANSWER = "Le plan est disponible."


@needs_lab
@pytest.mark.skipif(not SQL.is_file(), reason="laboratory only")
def test_repair_keeps_native_reply_and_invalidates_cursor(bridges, fakes, monkeypatch, tmp_path):
    spec = importlib.util.spec_from_file_location("migration", LAB)
    lab = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(lab)
    monkeypatch.setenv("BIPAGENTS_LAB_REFONTE", "1")
    fake = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        bridge = _setup_rust_bridge(bridges, fake.url)
        register(bridge)
        params = {"agent": "wellness"}
        thread = bridge.get("/v1/threads/main", headers=AUTH, params=params).json()["id"]

        def reply_pushes():
            return [p for p in fakes.apns.payloads() if p.get("t") == "reply"]

        def talk(client, text):
            r = send(bridge, thread, client, text)
            assert r.status_code == 200, r.text
            run = r.json()["run_id"]
            assert run
            idle(bridge, thread)

            # Idle can precede both the push and its durable acknowledgement.
            def delivered():
                with closing(bridge.db()) as db:
                    return db.execute(
                        "SELECT 1 FROM notifications WHERE ref_id=? AND push='sent:1' "
                        "AND NOT EXISTS (SELECT 1 FROM watched_runs WHERE run_id=?)",
                        (run, run),
                    ).fetchone()

            assert wait_until(delivered), journal(bridge)
            item = page(bridge, thread)["items"][-1]
            assert item["role"] == "agent" and item["text"] == ANSWER, item
            note, = journal(bridge)
            assert (note["agent"], note["type"], note["c"], note["ref"], note["m"]) == (
                params["agent"], "reply", thread, run, item["id"]
            )
            return note

        def changes(**kw):
            r = bridge.get(f"/v1/threads/{thread}/changes", headers=AUTH, params={**params, **kw})
            assert r.status_code == 200, r.text
            return r.json()

        old = talk("before-cut", "Mon premier plan ?")
        first = old["m"]
        old_push, = reply_pushes()
        assert old_push["n"] == old["id"]
        bridge.stop()
        prof = Path(bridge.config["hermes"]["home"]) / "profiles" / "wellness"
        state = prof / "state.db"
        root = tmp_path / "pilot"
        source = root / "source"
        (source / "files").mkdir(parents=True)
        copy_db(bridge.db_path, source / "bridge.db")
        copy_db(state, source / "state.db")
        (root / "current").symlink_to("source")
        before = lab.fingerprint(source)
        (root / ".synthetic").write_text(before)

        def start(folder):
            copy_db(folder / "bridge.db", bridge.db_path)
            copy_db(folder / "state.db", state)
            bridge.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
            bridge.start()

        # An orphan must fail during prepare, before even selecting a generation.
        with pytest.raises(lab.Refused, match="^orphan notification$"):
            lab.migrate(root, "prepare", SQL, importer=lambda p: omit_reply(lab, p, old, keep_notification=True))
        assert (root / "current").resolve() == source.resolve()
        assert not list(root.glob("g[0-9]*"))
        assert lab.fingerprint(source) == before

        # A fresh import misses the reply and its links together. No user deletion.
        prepared = lab.migrate(
            root, "prepare", SQL, importer=lambda p: omit_reply(lab, p, old, keep_notification=False)
        )
        assert lab.status(prepared) == ("checking", False)
        with lab.database(prepared / "bridge.db", cold=True) as db:
            assert not db.execute("SELECT 1 FROM lab_deletions").fetchone()
            assert db.execute(
                "SELECT json_extract(pk,'$[0]') FROM lab_import_gaps WHERE name='notifications'"
            ).fetchall() == [(old["id"],)]
        with lab.database(prepared / "state.db", cold=True) as db:
            assert db.execute("SELECT name FROM lab_import_gaps").fetchall() == [("messages",)]
        selected = lab.migrate(root, "activate")
        start(selected)
        assert first not in changes()["order"]
        assert [i["client_id"] for i in page(bridge, thread)["items"] if i.get("role") == "person"] == ["before-cut"]
        assert bridge.get("/v1/notifications/" + old_push["n"], headers=AUTH).status_code == 404
        new = talk("after-cut", "Et mon second plan ?")
        second = new["m"]
        pushes = reply_pushes()
        assert len(pushes) == 2 and pushes[0] == old_push and pushes[1]["n"] == new["id"]
        view = changes()
        assert second in view["order"] and first != second
        assert first not in view["order"]
        assert old["id"] != new["id"] and old["ref"] != new["ref"]
        bridge.stop()
        copy_db(bridge.db_path, selected / "bridge.db")
        copy_db(state, selected / "state.db")
        with pytest.raises(lab.Refused, match="forward repair"):
            lab.migrate(root, "rollback")
        start(selected)
        assert send(bridge, thread, "during-maintenance", "Bloqué ?").status_code == 423
        bridge.stop()
        lab.migrate(root, "repair", SQL)
        start(lab.migrate(root, "activate"))
        fixed = changes(since=view["sync_cursor"])
        assert fixed["reset"] and fixed["sync_cursor"] != view["sync_cursor"]
        assert fixed["order"].count(first) == fixed["order"].count(second) == 1
        assert fixed["order"].index(first) < fixed["order"].index(second)
        assert send(bridge, thread, "before-cut", "Mon premier plan ?").json()["state"] == "known"
        retry = send(bridge, thread, "after-cut", "Et mon second plan ?")
        assert retry.status_code == 200 and retry.json()["state"] == "known", retry.text
        assert retry.json()["run_id"] == new["ref"]
        idle(bridge, thread)

        # Follow each original push through the journal to an exact, single-row anchor.
        for push, expected in zip(pushes, (old, new)):
            r = bridge.get("/v1/notifications/" + push["n"], headers=AUTH)
            assert r.status_code == 200, r.text
            note = r.json()
            assert note == expected
            assert (push["c"], push["r"], push["m"]) == (thread, note["ref"], note["m"])
            window = page(bridge, note["c"], around=note["m"], before_count=0, after_count=0)
            assert window["anchor"] == note["m"]
            item, = window["items"]
            assert (item["id"], item["role"], item["text"]) == (note["m"], "agent", ANSWER)
        assert sorted(n["id"] for n in journal(bridge)) == sorted([old["id"], new["id"]])
        items = page(bridge, thread)["items"]
        assert [i["client_id"] for i in items if i.get("role") == "person"] == ["before-cut", "after-cut"]
        assert [i["id"] for i in items if i.get("role") == "agent"] == [first, second]
        bridge.stop()
        assert reply_pushes() == pushes
        assert sum(bool(call.get("stream")) for call in fake.calls) == 2
        assert lab.fingerprint(source) == before
    finally:
        fake.stop()
