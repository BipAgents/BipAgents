"""Hosted restores must agree with the bridge's effective database directory."""
import json
import shutil

import pytest

from bipinstall import backup, moving, space


def layout(base, db):
    mount = base / space.SPACE / "open"
    for link, name in [(backup.CONFIG_DIR, "config"), (backup.STATE.parent, "state"), (".hermes", "hermes")]:
        (mount / name).mkdir(parents=True)
        (base / link).parent.mkdir(parents=True, exist_ok=True)
        (base / link).symlink_to(mount / name)
    (mount / space.MARKER).touch()
    (mount.parent / "space.json").write_text('{"enabled":true,"backend":"fake"}')
    (mount.parent / "keyservice.json").write_text(base.name)
    data = mount / "data"
    data.mkdir()
    text = f'cloud=true\nbridge_key="synthetic"\ndata_dir="{data}"\n'
    if db is not None:
        text += f'[outbox]\ndb_path="{data}/{db}"\n'
    config = base / backup.CONFIG_DIR / "bridge.toml"
    config.write_text(text)
    return moving.read_inventory(config, base)


def restore_from(source, base):
    """Materialize the files after transport, using the backup's actual inventory."""
    roots = source.roots()
    assert set(roots) == {"config", "hermes", "data", "space-keyservice"}
    stage = source.home / backup.STAGE
    info = {"source": {"home": str(source.home), "repo": str(source.home / "repo")},
            "roots": {name: str(p) for name, p in roots.items()}, "stage": str(stage), "ports": {}}
    fetched = base / backup.RESTORE_TMP
    manifest = fetched / stage.relative_to("/") / "manifest.json"
    manifest.parent.mkdir(parents=True, exist_ok=True)
    manifest.write_text(json.dumps(info))
    (source.hermes_home / "witness").write_text("restored")
    for path in roots.values():
        dest = fetched / path.relative_to("/")
        dest.parent.mkdir(parents=True, exist_ok=True)
        if path.is_file():
            shutil.copyfile(path, dest)
        else:
            shutil.copytree(path, dest)
    backup.put_back(fetched, base, base / "repo", None)


@pytest.mark.parametrize("side", ["source", "target"])
@pytest.mark.parametrize("db", ["nested/bridge.db", "../outside.db", "bridge.db/.."])
def test_restore_refuses_different_bridge_root_before_copy(tmp_path, monkeypatch, side, db):
    base = tmp_path / "target"
    monkeypatch.setenv("HOME", str(base))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    target = layout(base, db if side == "target" else None)
    source = layout(tmp_path / "source", db if side == "source" else None)
    before = target.config.read_bytes()
    with pytest.raises(backup.BackupError, match="encrypted space"):
        restore_from(source, base)
    assert target.config.read_bytes() == before
    assert not (target.hermes_home / "witness").exists()


@pytest.mark.parametrize("db", [None, "custom.db"])
def test_restore_reopen_and_recover_fresh_config(tmp_path, monkeypatch, db):
    base = tmp_path / "target"
    monkeypatch.setenv("HOME", str(base))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    target = layout(base, None)
    before = target.config.read_bytes()
    backup.keep_fresh(base)
    restore_from(layout(tmp_path / "source", db), base)
    mount = base / space.SPACE / "open"
    mount.rename(mount.parent / "closed")
    mount.mkdir()
    with pytest.raises(backup.BackupError, match="encrypted space"):
        backup.back_to_fresh(base)
    mount.rmdir()
    (mount.parent / "closed").rename(mount)
    current = moving.read_inventory(target.config, base)
    assert current.data_dir == mount / "data"
    assert current.toml.get("outbox", {}).get("db_path") == (str(current.data_dir / db) if db else None)
    assert (current.hermes_home / "witness").read_text() == "restored"
    assert backup.back_to_fresh(base)
    assert target.config.read_bytes() == before
    assert target.config.parent.is_symlink()
    assert (mount.parent / "keyservice.json").read_text() == "target"


@pytest.mark.parametrize("leftover", ["share", "locked.json", "marker", "broken-link", "active-locked"])
def test_staging_rejects_states_where_private_scratch_is_unavailable(tmp_path, monkeypatch, leftover):
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    root = tmp_path / space.SPACE
    mount = root / "open"
    if leftover == "active-locked":
        layout(tmp_path, None)
        (root / "locked.json").touch()
    else:
        mount.mkdir(parents=True)
        (root / "space.json").write_text('{"enabled":false}')
        if leftover == "marker":
            (mount / space.MARKER).touch()
        elif leftover == "broken-link":
            (root / "cipher").symlink_to(tmp_path / "missing")
        else:
            (root / leftover).touch()
    with pytest.raises(backup.BackupError, match="encrypted space"):
        backup._check_staging(tmp_path, backup.RESTORE_TMP)


def test_recheck_restored_database_after_text_rewrite(tmp_path, monkeypatch):
    base = tmp_path / "target"
    monkeypatch.setenv("HOME", str(base))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    target = layout(base, None)
    source = layout(tmp_path / "source", "custom.db")
    # Equivalent TOML, but the textual home substitution misses the escaped path.
    text = source.config.read_text()
    source.config.write_text(text.replace("/source/", r"/\u0073ource/"))
    before = target.config.read_bytes()
    backup.keep_fresh(base)
    with pytest.raises(backup.BackupError, match="encrypted space"):
        restore_from(source, base)
    assert backup.back_to_fresh(base)
    assert target.config.read_bytes() == before


@pytest.mark.parametrize("existing", [True, False])
def test_restore_never_imports_the_old_space_enrolment(tmp_path, monkeypatch, existing):
    base = tmp_path / "target"
    monkeypatch.setenv("HOME", str(base))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    layout(base, None)
    source = layout(tmp_path / "source", None)
    (source.home / space.KEYS).write_text('{"place":"old"}')
    settings = base / space.KEYS
    original = json.dumps({"place": "new", "opaque": str(source.home)})
    if existing:
        settings.write_text(original)
    restore_from(source, base)
    assert (base / space.SPACE / "keyservice.json").read_text() == "target"
    if existing:
        assert settings.read_text() == original
    else:
        assert not settings.exists()


def test_restore_refuses_staged_database_over_enrolment(tmp_path, monkeypatch):
    base = tmp_path / "target"
    monkeypatch.setenv("HOME", str(base))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    layout(base, None)
    source = layout(tmp_path / "source", None)
    settings = base / space.KEYS
    settings.write_text("target")
    staged = base / backup.RESTORE_TMP / (source.home / backup.STAGE).relative_to("/") / "sqlite"
    copy = staged / (source.home / space.KEYS).relative_to("/")
    copy.parent.mkdir(parents=True)
    copy.write_text("source")
    with pytest.raises(backup.BackupError, match="encrypted space"):
        restore_from(source, base)
    assert settings.read_text() == "target"
