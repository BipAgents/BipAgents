"""Linux-only RV13 probe. Real StateDb::open, synthetic stop observer, no delegated model."""
import contextlib
import hashlib
import os
import sys
import tarfile
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.lab_migration import copy_db
from conftest import managed_install, profile, wait_registered
from test_rust_agent_122_parity import MockOpenAI
from test_threads_send import send

REPO = Path(__file__).resolve().parents[2]


@pytest.mark.skipif(sys.platform != "linux" or "REFONTE_SYNTHETIC" not in os.environ,
                    reason="offline Linux pilot with the pinned Hermes fixtures")
@pytest.mark.parametrize("hermes", [1, 6], ids=["0.23.1", "0.23.6"])
@pytest.mark.parametrize("variable", [False, True], ids=["archive", "identities"])
def test_open_during_checking_then_preserve_stopped_child(bridges, fakes, monkeypatch, tmp_path, hermes, variable, request):
    monkeypatch.syspath_prepend(str(REPO / "scripts/refonte-lab"))
    import test_subagent_repair as probe

    lab = probe.lab
    monkeypatch.setenv("BIPAGENTS_LAB_REFONTE", "1")
    archive = Path(os.environ["REFONTE_SYNTHETIC"])
    assert hashlib.sha256(archive.read_bytes()).hexdigest() == probe.fixture.ARCHIVE
    with tarfile.open(archive) as fixtures:
        files = [m for m in fixtures if not Path(m.name).name.startswith("._")]
        fixtures.extractall(tmp_path / "fixtures", members=files, filter="data")
    root = tmp_path / "fixtures" / f"source{hermes}"
    neighbor = root.parent / f"source{7 - hermes}" / "source"
    if variable:
        import test_subagent_identities as identities

        stack = contextlib.ExitStack()
        request.addfinalizer(stack.close)
        root, policy = stack.enter_context(identities.bench.account(root / "source", tools=("memory",)))
    source = root / "source"
    before = lab.fingerprint(source), lab.fingerprint(neighbor)
    with lab.database(source / "state.db", cold=True) as db:
        assert lab.schema(db) == {1: 33, 6: 34}[hermes]
        assert bool(lab.schema_objects(db, lab.SUBAGENTS)) == (hermes == 6)
        history = db.execute(probe.RAW).fetchall() if hermes == 6 else []
        assert len(history) == (3 if variable and hermes == 6 else 0)

    model = MockOpenAI(lambda _: {"content": "Unexpected model call"}).start()
    try:
        b = bridges.new()
        b.config.update(agents={}, cloud=True, place={"agents_max": 4})
        home = managed_install(b, fakes, agents=("bip",), rust_agent=True, hub_url="http://127.0.0.1:1")
        b.config["agents"]["bip"]["hermes_url"] = "http://127.0.0.1:1/p/bip"
        for folder in (home, profile(home, "bip")):
            (folder / "config.yaml").write_text(
                f"model:\n  provider: custom\n  default: test-model\n  base_url: {model.url}\n"
                "  key_env: CUSTOM_MODEL_API_KEY\n")
            (folder / ".env").write_text("CUSTOM_MODEL_API_KEY=synthetic-key\nAPI_SERVER_KEY=old-key\n")
        b.start()
        wait_registered(b, ["bip"])
        b.stop()
        primary = home / "profiles/bip/state.db"
        b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"

        def open_checking(folder, dirty):
            # GET cannot adopt the missing main segment during checking.
            # B1 rejects a send before resolving that alias, even on a fresh import.
            assert lab.status(folder) == ("checking", dirty)
            copy_db(folder / "bridge.db", b.db_path)
            copy_db(folder / "state.db", primary)
            b.start(write=False)
            try:
                read = b.get("/v1/threads/main", headers=AUTH, params={"agent": "bip"})
                tried = send(b, "main", "checking-send-" + folder.name, "Bonjour", agent="bip")
                assert read.status_code == 503, read.text
                assert tried.status_code == 423, tried.text
                assert tried.json()["detail"] == "This account is read-only while it is being repaired."
            finally:
                b.stop()
            copy_db(b.db_path, folder / "bridge.db")
            copy_db(primary, folder / "state.db")
            with lab.database(folder / "state.db", cold=True) as db:
                assert lab.schema(db) == {1: 33, 6: 34}[hermes]
                assert db.execute("SELECT COUNT(*) FROM lab_clock").fetchone() == (1,)
                if variable:
                    assert db.execute(probe.RAW).fetchall() == (expected[0] if dirty else history)
                else:
                    assert db.execute(probe.RAW).fetchall() == ([probe.stopped()] if dirty else [])
            assert not probe.rows(folder, "SELECT 1 FROM lab_requests WHERE agent='bip'")
            assert lab.status(folder) == ("checking", dirty)
            assert not any(c.get("stream") for c in model.calls)

        old = lab.migrate(root, "prepare", probe.SQL)
        open_checking(old, False)
        assert lab.migrate(root, "activate") == old
        # Rust emits events only. The offline observer writes on the
        # frozen parent's segment, never on the probe agent bip.
        if variable:
            args = identities.observe(old, policy)
        else:
            run = probe.parent(old)
            probe.observe(old, probe.stopped())
        expected = probe.records(old)
        for _ in range(2):
            with pytest.raises(lab.Refused, match="forward repair"):
                lab.migrate(root, "rollback")
            fixed = lab.migrate(root, "repair", probe.SQL)
            open_checking(fixed, True)
            assert lab.migrate(root, "activate") == fixed
            assert lab.status(fixed) == ("active", True)
            assert probe.records(fixed) == expected
            if variable:
                with lab.database(fixed / "bridge.db") as db:
                    assert db.execute(identities.query("UPDATE lab_dispatch SET phase='started'"), args).rowcount == 0
                assert (root / "calls").read_text().splitlines() == [args[-1]]
            else:
                assert probe.dispatch.begin(fixed, "child", run) == 0
                assert (root / "calls").read_text().splitlines() == ["start child " + run]
            assert (lab.fingerprint(source), lab.fingerprint(neighbor)) == before
            old = fixed
        assert model.calls == []
    finally:
        model.stop()
