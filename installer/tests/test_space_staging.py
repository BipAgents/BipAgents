"""Offline, synthetic directory layout only. No mount, service, network or credentials."""
import json
import sqlite3
from pathlib import Path

import pytest

from bipinstall import backup, space


@pytest.fixture
def layout(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    mount = tmp_path / space.SPACE / "open"
    (mount / "state").mkdir(parents=True)
    (mount / space.MARKER).touch()
    (mount.parent / "space.json").write_text(json.dumps({"enabled": True}))
    state = tmp_path / backup.STATE.parent
    state.parent.mkdir(parents=True)
    state.symlink_to(mount / "state")
    return tmp_path, mount, state


@pytest.mark.parametrize("broken", ["missing", "ordinary", "locked", "redirect", "stage", "invalid"])
@pytest.mark.parametrize("operation", ["run", "fetch", "check"])
def test_no_clear_staging_on_an_incomplete_space(layout, monkeypatch, broken, operation):
    base, mount, state = layout
    if broken in ("missing", "ordinary", "redirect"):
        state.unlink()
        if broken == "ordinary":
            state.mkdir()
        if broken == "redirect":
            other = base / "other"
            other.mkdir()
            state.symlink_to(other)
    elif broken == "locked":
        (mount / space.MARKER).unlink()
    elif broken == "stage":
        (base / (backup.RESTORE_TMP if operation == "fetch" else backup.STAGE)).symlink_to(base)
    else:
        (mount.parent / "space.json").write_text("{")
    monkeypatch.setattr(backup, "settings", lambda *_: pytest.fail("must stop before backup access"))
    with pytest.raises(backup.BackupError, match="encrypted space"):
        if operation == "fetch":
            backup.fetch(base, "synthetic")
        elif operation == "check":
            backup.check(base)
        else:
            backup.run(base)
    assert not (base / "sqlite").exists()
    assert not (base / backup.STATE).exists()


def test_late_sqlite_snapshot_includes_wal_under_open_state(layout):
    base, mount, state = layout
    stage = base / backup.STAGE
    backup._check_staging(base, backup.STAGE)
    db = mount / "data" / "bridge.db"
    db.parent.mkdir()
    writer = sqlite3.connect(db)
    try:
        assert writer.execute("PRAGMA journal_mode=WAL").fetchone()[0] == "wal"
        writer.execute("CREATE TABLE messages(body TEXT)")
        writer.execute("INSERT INTO messages VALUES ('synthetic-wal-message')")
        writer.commit()
        assert db.with_name("bridge.db-wal").is_file()
        copied = backup.sqlite_copy(db, stage, {})
        assert copied.resolve().is_relative_to((mount / "state").resolve())
        reader = sqlite3.connect(copied)
        try:
            assert reader.execute("SELECT body FROM messages").fetchall() == [("synthetic-wal-message",)]
        finally:
            reader.close()
    finally:
        writer.close()
    assert state.is_symlink()


def test_plain_and_rolled_back_places_do_not_require_a_mount(layout):
    base, mount, state = layout
    state.unlink()
    (mount / space.MARKER).unlink()  # rollback unmounts open/ before disabling the space
    settings = mount.parent / "space.json"
    settings.write_text('{"enabled":false}')
    backup._check_staging(base, backup.STAGE)
    settings.unlink()
    backup._check_staging(base, backup.RESTORE_TMP)
    assert not state.exists()


@pytest.mark.parametrize("case", ["ok", "old-data", "sealed", "sealed-complete", "redirect", "personal", "external", "extra-root"])
def test_encrypted_restore_keeps_managed_roots_or_refuses_before_copy(layout, case):
    base, mount, _ = layout
    for folder, name in [(base / ".hermes", "hermes"), (base / backup.CONFIG_DIR, "config")]:
        (mount / name).mkdir()
        folder.parent.mkdir(parents=True, exist_ok=True)
        folder.symlink_to(mount / name)
    data = mount / "data"
    data.mkdir()
    service = mount.parent / "keyservice.json"
    service.write_text("target")
    config = base / backup.CONFIG_DIR / "bridge.toml"
    original = f'cloud=true\ndata_dir="{data}"\n'
    config.write_text(original)
    backup.keep_fresh(base)
    assert backup.back_to_fresh(base)
    assert config.parent.is_symlink()
    assert config.read_text() == original

    old = base / "source"
    fetched = base / backup.RESTORE_TMP
    roots = {"config": str(old / backup.CONFIG_DIR), "hermes": str(old / ".hermes"),
             "data": str(old / space.SPACE / "open/data"),
             "space-keyservice": str(old / space.SPACE / "keyservice.json")}
    if case == "sealed-complete":
        roots["space-vault"] = str(old / space.SPACE / "vault.share")
    if case == "old-data":
        roots["data"] = str(old / ".local/share/bipagents")
    if case == "extra-root":
        roots["file-0"] = str(old / "other")
    if case == "redirect":
        (base / ".hermes").unlink()
        (base / ".hermes").symlink_to(base)
    stage = old / backup.STAGE
    info = {"roots": roots, "source": {"home": str(old), "repo": str(old / "repo")}, "stage": str(stage), "ports": {}}

    def write(path, text):
        dest = fetched / str(path).lstrip("/")
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(text)

    write(stage / "manifest.json", json.dumps(info))
    write(roots["space-keyservice"], "source")
    write(old / ".hermes/memories/MEMORY.md", "synthetic")
    if case == "sealed-complete":
        write(roots["space-vault"], "synthetic-share")
    if case.startswith("sealed"):
        write(old / space.SPACE / "open/data/keys.sealed.json", "{}")
    if case == "personal":
        write(old / backup.CONFIG_DIR / "existing-hermes.json", '{"preexisting":true}')
    hub = old / ("other-home" if case == "external" else ".hermes")
    write(old / backup.CONFIG_DIR / "bridge.toml",
          f'cloud=true\ndata_dir="{roots["data"]}"\n[hermes]\nhome="{hub}"\nrust_agent=true\n')
    if case in ("ok", "sealed-complete"):
        backup.put_back(fetched, base, base / "repo", None)
        if case == "sealed-complete":
            assert (mount.parent / "vault.share").read_text() == "synthetic-share"
            assert (mount.parent / "vault-service.json").read_text() == "source"
            from bipinstall import moving
            again = moving.read_inventory(config, base).roots()
            assert again["space-vault-service"] == mount.parent / "vault-service.json"
            assert "space-keyservice" not in again
        assert (mount / "hermes/memories/MEMORY.md").read_text() == "synthetic"
        assert (base / ".hermes").is_symlink() and config.parent.is_symlink()
        assert str(data) in config.read_text() and str(old) not in config.read_text()
    else:
        with pytest.raises(backup.BackupError, match="encrypted space"):
            backup.put_back(fetched, base, base / "repo", None)
        assert config.read_text() == original
        assert not (mount / "hermes/memories").exists()
        assert not (base / "memories").exists()
    assert service.read_text() == "target"


def test_incompatible_restore_stops_before_changing_password_or_services(layout, monkeypatch):
    from types import SimpleNamespace
    from bipinstall import update
    base, mount, _ = layout
    config = base / backup.CONFIG_DIR
    (mount / "config").mkdir()
    config.parent.mkdir(parents=True)
    config.symlink_to(mount / "config")
    (config / "bridge.toml").write_text(f'cloud=true\ndata_dir="{mount}/data"\n')
    (base / backup.SETTINGS).write_text('{"url":"synthetic","password":"original"}')

    def fake_restic(args, env, **kwargs):
        if args[0] == "restore":
            stage = base / backup.RESTORE_TMP / "old" / backup.STAGE
            stage.mkdir(parents=True)
            (stage / "manifest.json").write_text('{"roots":{"data":"/old/plain"}}')
        return SimpleNamespace(returncode=0)

    monkeypatch.setattr(backup, "environment", lambda *_: {})
    monkeypatch.setattr(backup, "restic", fake_restic)
    monkeypatch.setattr(update, "gateway_units", lambda: pytest.fail("no service calls"))
    with pytest.raises(backup.BackupError, match="encrypted space"):
        backup.restore("synthetic", None, base=base, repo=base / "repo")
    assert backup.settings(base)["password"] == "original"
    assert not (base / backup.RESTORE_TMP).exists()
    assert not (base / backup.FRESH_COPY).exists()


def test_snapshot_refuses_a_redirect_below_the_stage(layout):
    base, _, _ = layout
    stage = base / backup.STAGE
    (stage / "sqlite").mkdir(parents=True)
    backup.sqlite_path(Path("profiles/synthetic/state.db"), stage).symlink_to(base / "outside")
    with pytest.raises(backup.BackupError, match="staging folder"):
        backup.sqlite_copy(Path("profiles/synthetic/state.db"), stage, {})
    assert not (base / "synthetic").exists()


@pytest.mark.parametrize("info", [{"encrypted_space": True}, {"roots": {"data": "/old/space/open/data"}}])
def test_plain_destination_refuses_new_and_legacy_encrypted_backups(tmp_path, info):
    with pytest.raises(backup.BackupError, match="needs an encrypted space"):
        backup._require_protected_target(info, None)
    backup._require_protected_target(info, tmp_path / "open")


def test_locked_backup_is_rejected_before_plain_staging(tmp_path, monkeypatch):
    from types import SimpleNamespace
    snapshot = "a" * 64
    calls = []

    def restic(args, env, **kwargs):
        calls.append(args[0])
        assert args[0] != "restore"
        value = [{"snapshots": [{"id": snapshot, "paths": [f"/old/{backup.STAGE}/manifest.json"]}]}]
        if args[0] == "dump":
            assert args[1] == snapshot
            value = {"roots": {"data": "/old/space/open/data"}}
        return SimpleNamespace(returncode=0, stdout=json.dumps(value))

    monkeypatch.setattr(backup, "settings", lambda _: {"url": "synthetic"})
    monkeypatch.setattr(backup, "environment", lambda *_: {})
    monkeypatch.setattr(backup, "restic", restic)
    with pytest.raises(backup.BackupError, match="encrypted space"):
        backup.fetch(tmp_path, "synthetic")
    assert calls == ["cat", "unlock", "snapshots", "dump"]
    assert not (tmp_path / backup.RESTORE_TMP).exists()
