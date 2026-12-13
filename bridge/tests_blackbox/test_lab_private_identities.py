"""Preserve a freshly issued private account on both Hermes schemas, never the archive's Wellness/t1."""
import hashlib
import io
import os
import sys
import tarfile
from contextlib import contextmanager
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.lab_migration import copy_db
from conftest import managed_install, profile, wait_registered
from test_rust_agent_122_parity import MockOpenAI

REPO = Path(__file__).resolve().parents[2]


def transcript(lab, folder, policy, schema):
    """Read the exact visible parent and its messages from closed stores, excluding child sessions."""
    with lab.database(folder / "bridge.db", cold=True) as db:
        [(agent, thread)] = db.execute("SELECT agent,id FROM threads WHERE kind='main' AND hidden=0 AND origin IS NULL")
        [(owner, parent, position, linked)] = db.execute(
            "SELECT agent,session_id,position,linked FROM thread_segments WHERE thread_id=?", (thread,))
    assert (agent, thread) == (policy["agent"], policy["thread"]) and agent.islower()
    assert (owner, parent, position, linked) == (agent, policy["parent"], 0, "main")
    assert thread and thread not in ("main", "t1")
    with lab.database(folder / "state.db", cold=True) as db:
        assert lab.schema(db) == schema
        # The three additional private notes on schema 34 must stay out of both HTTP views.
        assert len(lab.messages(db)) == (3 if schema == 33 else 6)
        [(store,)] = db.execute("SELECT value FROM state_meta WHERE key='store_instance_id'")
        assert store == policy["store"]
        rows = db.execute("SELECT message_uid,role,content FROM messages WHERE session_id=? ORDER BY display_order,id",
                          (parent,)).fetchall()
    assert [role for _, role, _ in rows] == ["user", "assistant", "user"]
    assert len({uid for uid, _, _ in rows}) == 3 and all(uid and text.strip() for uid, _, text in rows)
    roles = {"user": "person", "assistant": "agent"}
    return agent, thread, parent, [("m_" + uid, roles[role], text) for uid, role, text in rows]


def install(b, fakes, agent, model):
    b.config.update(agents={}, cloud=True, place={"agents_max": 4})
    hub = "http://127.0.0.1:1"
    home = managed_install(b, fakes, agents=(agent,), rust_agent=True, hub_url=hub)
    b.config["agents"][agent]["hermes_url"] = f"{hub}/p/{agent}"
    primary = profile(home, agent)
    for folder in (home, primary):
        (folder / "config.yaml").write_text(
            f"model:\n  provider: custom\n  default: test-model\n  base_url: {model.url}\n"
            "  key_env: CUSTOM_MODEL_API_KEY\n")
        (folder / ".env").write_text("CUSTOM_MODEL_API_KEY=synthetic-key\nAPI_SERVER_KEY=old-key\n")
    try:
        b.start()
        wait_registered(b, [agent])
    finally:
        b.stop()
    b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
    return primary / "state.db"


@contextmanager
def opened(b, state, folder):
    # Return both stores to the same generation before the offline verifier runs.
    copy_db(folder / "bridge.db", b.db_path)
    copy_db(folder / "state.db", state)
    try:
        b.start(write=False)
        yield
    finally:
        b.stop()
    copy_db(b.db_path, folder / "bridge.db")
    copy_db(state, folder / "state.db")


def check_windows(reader, path, agent, thread, windows, generation, other):
    assert reader.generation(path, agent, thread, windows) == generation > 0
    # Change one input at a time. An idle reader may legitimately reuse the same pair.
    assert other["agent"] != agent and other["thread"] != thread
    for owner, target in ((other["agent"], thread), (agent.upper(), thread), (agent, other["thread"])):
        with pytest.raises(ValueError):
            reader.generation(path, owner, target, windows)
    for index, (sync, history) in enumerate(windows):
        for bad in ((sync + "x", history), (sync, history + "x")):
            altered = windows.copy()
            altered[index] = bad
            with pytest.raises(ValueError):
                reader.generation(path, agent, thread, altered)


@pytest.mark.skipif(sys.platform != "linux" or "REFONTE_SYNTHETIC" not in os.environ,
                    reason="offline Linux pilot with the pinned Hermes fixtures")
@pytest.mark.parametrize("hermes,schema", [(1, 33), (6, 34)], ids=["0.23.1", "0.23.6"])
def test_private_thread_survives_migration(bridges, fakes, monkeypatch, tmp_path, hermes, schema):
    monkeypatch.syspath_prepend(str(REPO / "scripts/refonte-lab"))
    monkeypatch.syspath_prepend(str(REPO / "scripts/release-battery"))
    import migration as lab
    import private_window
    import synthetic_subagents as bench
    import test_repair as fixture

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("BIPAGENTS_LAB_REFONTE", "1")
    raw = Path(os.environ["REFONTE_SYNTHETIC"]).read_bytes()
    assert hashlib.sha256(raw).hexdigest() == fixture.ARCHIVE
    with tarfile.open(fileobj=io.BytesIO(raw)) as archive:
        members = [m for m in archive if not Path(m.name).name.startswith("._")]
        archive.extractall(tmp_path / "fixtures", members=members, filter="data")
    templates = {v: tmp_path / f"fixtures/source{v}/source" for v in (1, 6)}
    frozen = {v: lab.fingerprint(path) for v, path in templates.items()}
    assert set(frozen.values()) == lab.PRIVATE_FIXTURES
    for v, path in templates.items():
        assert (path.parent / ".synthetic").read_text().strip() == frozen[v]

    with (
        bench.account(templates[hermes], tools=("memory",)) as (root, policy),
        bench.account(templates[hermes], tools=("memory",)) as (neighbor, other),
    ):
        untouched = lab.fingerprint(neighbor / "source")
        source = root / "source"
        origin = lab.fingerprint(source)
        assert origin == (root / ".synthetic").read_text().strip() and origin not in lab.PRIVATE_FIXTURES
        assert policy["private"] is True
        before = transcript(lab, source, policy, schema)
        agent, thread, parent, messages = before
        b = bridges.new()

        def read(endpoint, read_only, **params):
            response = b.get(f"/v1/threads/{thread}/{endpoint}", headers=AUTH,
                             params={"agent": agent, "tz": "Europe/Paris", **params})
            assert response.status_code == 200, response.text
            page = response.json()
            row = page["thread"]
            assert (row["agent"], row["id"], row["kind"], row["tip"]) == (agent, thread, "main", parent)
            assert row["hidden"] is False
            assert row["read_only"] is page["read_only"] is read_only
            actual = [(item["id"], item["role"], item["text"]) for item in page["items"]]
            assert actual == ([] if "since" in params else messages)
            return page

        model = MockOpenAI(lambda _: {"content": "Unexpected model call"}).start()
        try:
            state = install(b, fakes, agent, model)
            folder = lab.migrate(root, "prepare", fixture.SQL)
            assert lab.status(folder) == ("checking", False)
            with opened(b, state, folder):
                read("timeline", True)
            assert lab.status(folder) == ("checking", False)
            assert transcript(lab, folder, policy, schema) == before
            selected = lab.migrate(root, "activate")
            assert selected == folder == (root / "current").resolve()
            assert lab.status(folder) == ("active", False)
            generation = int(folder.name[1:])
            with opened(b, state, folder):
                windows = []
                params = {}
                for reset in (True, False):
                    page = read("changes", False, **params)
                    assert page["reset"] is reset and page["removed"] == page["deleted"] == []
                    assert page["order"] == [uid for uid, _, _ in messages]
                    pair = page["sync_cursor"], page["history_cursor"]
                    assert all(isinstance(value, str) and value.strip() for value in pair)
                    windows.append(pair)
                    params["since"] = page["sync_cursor"]
                check_windows(private_window, b.db_path, agent, thread, windows, generation, other)
                # Same account and generation, but this offline copy predates both HTTP reads.
                with pytest.raises(ValueError):
                    private_window.generation(folder / "bridge.db", agent, thread, windows)
            assert lab.status(folder)[0] == "active"
            assert transcript(lab, folder, policy, schema) == before
            assert model.calls == []
        finally:
            model.stop()
        assert lab.fingerprint(source) == origin
        assert lab.fingerprint(neighbor / "source") == untouched
    assert {v: lab.fingerprint(path) for v, path in templates.items()} == frozen
