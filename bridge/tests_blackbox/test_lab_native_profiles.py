"""Linux only. A real direct creation on a migrated synthetic account."""
import importlib.util
import shutil
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.lab_migration import copy_db
from bbkit.servers import wait_until
from conftest import managed_install, profile, wait_registered
from test_rust_agent_122_parity import MockOpenAI
from test_threads_send import page, send

REPO = Path(__file__).resolve().parents[2]
SQL = REPO / "bridge-rs/src/threads/lab.sql"
# scripts/ stays private (scripts/public-paths.txt): the public repository has no laboratory migration
LAB = REPO / "scripts/refonte-lab/migration.py"
needs_lab = pytest.mark.skipif(not LAB.is_file(), reason="scripts/refonte-lab/ is private, not in this export")


@needs_lab
@pytest.mark.parametrize("with_file", [False, True])
def test_first_private_turn_after_migration(bridges, fakes, monkeypatch, tmp_path, with_file):
    spec = importlib.util.spec_from_file_location("migration", LAB)
    lab = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(lab)
    monkeypatch.setenv("BIPAGENTS_LAB_REFONTE", "1")
    model = MockOpenAI(lambda _: {"content": "Bonjour Lilas"}).start()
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
        assert b.get("/v1/threads/main", headers=AUTH, params={"agent": "bip"}).status_code == 200
        b.stop()
        root = tmp_path / "pilot"
        source = root / "source"
        source.mkdir(parents=True)
        primary = home / "profiles/bip/state.db"
        native = home / "profiles/lilas/state.db"
        copy_db(b.db_path, source / "bridge.db")
        copy_db(primary, source / "state.db")
        (root / "current").symlink_to("source")
        before = lab.fingerprint(source)
        (root / ".synthetic").write_text(before)
        lab.migrate(root, "prepare", SQL)
        selected = lab.migrate(root, "activate")
        b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"

        def start(folder):
            copy_db(folder / "bridge.db", b.db_path)
            copy_db(folder / "state.db", primary)
            if (folder / "profiles").exists():
                copy_db(folder / "profiles/lilas/state.db", native)
            b.start(write=False)  # Keep the new agent's TOML section across restarts.

        start(selected)
        created = b.post("/v1/agents", headers=AUTH, json={
            "name": "Lilas", "kind": "work", "role": "Suivre les ventes", "client_id": "create-lilas"})
        assert created.status_code == 201 and created.json()["id"] == "lilas", created.text
        with lab.database(native) as db, lab.database(b.db_path) as bridge:
            assert db.execute(lab.PHASE).fetchone() == bridge.execute(lab.PHASE).fetchone() == ("active", 1, 1)
            assert db.execute("SELECT agent,origin,born FROM lab_profile_origin").fetchall() == bridge.execute(
                "SELECT * FROM lab_native_profiles").fetchall()
            assert db.execute("SELECT count(*) FROM sessions WHERE title='Bot Chat'").fetchone() == (1,)
            assert not db.execute("SELECT 1 FROM messages WHERE role='user'").fetchone()
            lab.check_native(db, 1)
        files = []
        if with_file:
            r = b.post("/v1/files", headers=AUTH, data={"agent": "lilas", "upload_id": "upload-lilas"},
                       files={"file": ("plan.txt", b"Compte rendu", "text/plain")})
            assert r.status_code == 200, r.text
            uploaded = Path(r.json()["path"])
            files.append(dict(kind="document", name="plan.txt", mime="text/plain", path=str(uploaded), size=12))

        def attempt(client="first-lilas"):
            return send(b, "main", client, "Bonjour", agent="lilas", attachments=files)

        sent = attempt()
        assert sent.status_code == 200 and sent.json()["state"] == "started", sent.text
        ack = sent.json()
        thread = ack["thread"]

        def completed():
            r = b.get(f"/v1/threads/{thread}/sends/first-lilas", headers=AUTH, params={"agent": "lilas"})
            assert r.status_code == 200, r.text
            return r.json().get("dispatch_state") == "completed"

        assert wait_until(completed, timeout=15)
        first = attempt().json()
        assert first["state"] == "known" and first["message_id"] == ack["message_id"] and first["reply_id"]
        b.stop()
        b.start(write=False)
        assert attempt().json() == first
        b.stop()
        copy_db(b.db_path, selected / "bridge.db")
        copy_db(primary, selected / "state.db")
        (selected / "profiles/lilas").mkdir(parents=True)
        copy_db(native, selected / "profiles/lilas/state.db")
        if with_file:
            rel = uploaded.relative_to(native.parent / "uploads")
            exported = Path("uploads/lilas") / rel
            (selected / exported).parent.mkdir(parents=True)
            shutil.copyfile(uploaded, selected / exported)
        with pytest.raises(lab.Refused, match="forward repair"):
            lab.migrate(root, "rollback")
        start(selected)
        assert attempt("maintenance-lilas").status_code == 423
        b.stop()
        lab.migrate(root, "repair", SQL)
        fixed = lab.migrate(root, "activate")
        if with_file:
            assert (fixed / exported).read_bytes() == b"Compte rendu"
            uploaded.unlink()
            shutil.copyfile(fixed / exported, uploaded)
        start(fixed)
        assert attempt().json() == first
        items = page(b, thread, agent="lilas")["items"]
        for key in ("message_id", "reply_id"):
            assert sum(i["id"] == first[key] for i in items) == 1
        with lab.database(native) as db:
            assert db.execute(lab.PHASE).fetchone() == ("active", 2, 1)
            db.execute("UPDATE lab_migration SET generation=1")
        assert attempt("stale-lilas").status_code == 423
        b.stop()
        assert sum(bool(c.get("stream")) for c in model.calls) == 1
        assert lab.fingerprint(source) == before
    finally:
        model.stop()
