"""Cross the offline repair boundary with two real Rust turns and a previously issued cursor.

The synthetic source here comes from the bridge under test without lab mode.
Real 1.2.1 / Hermes source generation is separately exercised by scripts/refonte-lab.
"""

import importlib.util
import sqlite3
from contextlib import closing
from pathlib import Path

import pytest
from bbkit.common import AUTH
from test_empty_sessions import idle
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send

REPO = Path(__file__).resolve().parents[2]
SQL = REPO / "bridge-rs/src/threads/lab.sql"


def copy_db(src, dst):
    assert src.is_file(), src
    with closing(sqlite3.connect(src)) as a, closing(sqlite3.connect(dst)) as b:
        a.backup(b)


@pytest.mark.skipif(not SQL.is_file(), reason="laboratory only")
def test_repair_keeps_native_reply_and_invalidates_cursor(bridges, monkeypatch, tmp_path):
    spec = importlib.util.spec_from_file_location("migration", REPO / "scripts/refonte-lab/migration.py")
    lab = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(lab)
    monkeypatch.setenv("BIPAGENTS_LAB_REFONTE", "1")
    fake = MockOpenAI(lambda _: {"content": "Le plan est disponible."}).start()
    try:
        bridge = _setup_rust_bridge(bridges, fake.url)
        params = {"agent": "wellness"}
        thread = bridge.get("/v1/threads/main", headers=AUTH, params=params).json()["id"]

        def talk(client, text):
            r = send(bridge, thread, client, text)
            assert r.status_code == 200, r.text
            idle(bridge, thread)
            item = page(bridge, thread)["items"][-1]
            assert item["role"] == "agent", item
            return item["id"]

        def changes(**kw):
            r = bridge.get(f"/v1/threads/{thread}/changes", headers=AUTH, params={**params, **kw})
            assert r.status_code == 200, r.text
            return r.json()

        first = talk("before-cut", "Mon premier plan ?")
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

        def omit(folder):
            with lab.database(folder / "state.db") as db:
                assert (
                    db.execute("DELETE FROM messages WHERE message_uid=?", (first.removeprefix("m_"),)).rowcount
                    == 1
                )

        def start(folder):
            copy_db(folder / "bridge.db", bridge.db_path)
            copy_db(folder / "state.db", state)
            bridge.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
            bridge.start()

        lab.migrate(root, "prepare", SQL, importer=omit)
        selected = lab.migrate(root, "activate")
        start(selected)
        assert first not in changes()["order"]
        second = talk("after-cut", "Et mon second plan ?")
        view = changes()
        assert second in view["order"] and first != second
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
        assert send(bridge, thread, "after-cut", "Et mon second plan ?").json()["state"] == "known"
        idle(bridge, thread)
        assert sum(bool(call.get("stream")) for call in fake.calls) == 2
        assert lab.fingerprint(source) == before
    finally:
        fake.stop()
