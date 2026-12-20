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


@pytest.mark.parametrize("sealed", [False, True])
def test_pre_wave_hosted_backup_restores_inside_target_mount(tmp_path, monkeypatch, sealed):
    base = tmp_path / "target"
    monkeypatch.setenv("HOME", str(base))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    target = layout(base, None)
    old = tmp_path / "old"
    data = old / ".local/share/bipagents"
    roots = {"config": str(old / backup.CONFIG_DIR), "hermes": str(old / ".hermes"), "data": str(data)}
    stage = old / backup.STAGE
    fetched = base / backup.RESTORE_TMP

    def write(path, text):
        dst = fetched / path.relative_to("/")
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_text(text)

    write(stage / "manifest.json", json.dumps({"source": {"home": str(old), "repo": str(old / "repo")},
                                               "roots": roots, "stage": str(stage), "ports": {}}))
    write(old / backup.CONFIG_DIR / "bridge.toml",
          f'cloud=true\ndata_dir="{data}"\n[hermes]\nhome="{old}/.hermes"\n[outbox]\ndb_path="{data}/bridge.db"')
    write(data / "note", "present")
    if sealed:
        write(data / "space/vault.share", "synthetic")
        write(data / "space/keyservice.json", "old-service")
        write(data / "keys.sealed.json", "{}")
    backup.put_back(fetched, base, base / "repo", None)
    assert (target.data_dir / "note").read_text() == "present"
    assert not (target.data_dir / "space").exists()
    assert moving.read_inventory(target.config, base).data_dir == target.data_dir
    assert (base / space.SPACE / "keyservice.json").read_text() == "target"
    if sealed:
        assert (base / space.SPACE / "vault-service.json").read_text() == "old-service"


def test_migrated_browser_file_is_backed_up_once_and_rehomed_without_an_alias(tmp_path, monkeypatch):
    base = tmp_path / "target"
    monkeypatch.setenv("HOME", str(base))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    target = layout(base, None)
    source = layout(tmp_path / "source", None)
    alias = (source.home / space.SPACE).parent / "browsers"
    alias.symlink_to(source.data_dir / "browsers")
    password = source.data_dir / "browsers/agent/vnc.pass"
    password.parent.mkdir(parents=True)
    password.write_text("synthetic")
    source.config.write_text(source.config.read_text() +
                             f'[agents.agent]\ndesktop_vnc_password_file="{alias}/agent/vnc.pass"\n')
    restore_from(moving.read_inventory(source.config, source.home), base)
    new = moving.read_inventory(target.config, base)
    assert new.agents()["agent"]["desktop_vnc_password_file"] == str(new.data_dir / "browsers/agent/vnc.pass")
    assert (new.data_dir / "browsers/agent/vnc.pass").is_file()


def test_older_bridge_refused_only_when_the_restored_vault_has_its_own_grant(tmp_path):
    import os
    from pathlib import Path
    import subprocess

    def git(repo, *args):
        return subprocess.check_output(["git", "-C", repo, *args], text=True).strip()

    origin, installed = tmp_path / "source", tmp_path / "installed"
    origin.mkdir()
    git(origin, "init", "-q")
    git(origin, "config", "user.email", "test@example.invalid")
    git(origin, "config", "user.name", "Test")
    (origin / "bridge-rs").mkdir()
    (origin / "bridge-rs/SEALED_KEYS_VERSION").write_text("1")
    git(origin, "add", ".")
    git(origin, "commit", "-qm", "Legacy sealed vault")
    old = git(origin, "rev-parse", "HEAD")
    (origin / "bridge-rs/RESTORED_VAULT_SERVICE").touch()
    git(origin, "add", ".")
    git(origin, "commit", "-qm", "Independent boot grant")
    new = git(origin, "rev-parse", "HEAD")
    git(tmp_path, "clone", "-q", str(origin), str(installed))
    home = tmp_path / "home"
    inv = layout(home, None)
    (inv.data_dir / "keys.sealed.json").touch()
    service = home / space.SPACE / "vault-service.json"
    service.touch()
    script = (Path(__file__).resolve().parents[2] / "install.sh").read_text()
    functions = script[script.index("to_version() {"):script.index("origin() {")]

    def update(commit):
        env = dict(os.environ, DIR=str(installed), HOME=str(home), BIPAGENTS_TO=commit, BIPAGENTS_TO_REPO="")
        return subprocess.run(["bash", "-c", functions + "\nto_version"], env=env).returncode

    assert update(old) != 0 and git(installed, "rev-parse", "HEAD") == new
    assert update(new) == 0
    service.unlink()
    assert update(old) == 0 and git(installed, "rev-parse", "HEAD") == old


def test_relay_requires_open_storage_and_pins_the_snapshot(tmp_path, monkeypatch):
    import hashlib
    import io
    import sys
    from bipinstall import placemove, cloud
    base = tmp_path / "destination"
    monkeypatch.setenv("HOME", str(base))
    mid = "backup-m-0123456"
    digest = hashlib.sha256(b"test").hexdigest()
    monkeypatch.setattr(backup, "settings", lambda _: {"token": "test"})
    with pytest.raises(ValueError, match="protected destination"):
        placemove.relay("receive", digest, mid)
    shutil.rmtree(base)
    layout(base, None)
    (base / backup.CONFIG_DIR / "setup.json").write_text("{}")
    monkeypatch.setattr(sys, "stdin", io.StringIO("k" * 43))
    assert placemove.relay("receive", digest, mid) == {"received": True}
    staged = base / space.SPACE / "open/state" / (".relay-" + mid)
    assert staged.stat().st_mode & 0o777 == 0o600
    monkeypatch.setattr(sys, "stdin", io.StringIO("x" * 43))
    with pytest.raises(ValueError, match="different relay"):
        placemove.relay("receive", digest, mid)
    with pytest.raises(ValueError, match="installation changed"):
        placemove.relay("restore", "e" * 64, mid, "a" * 64)
    calls = []
    monkeypatch.setattr(cloud, "public_address", lambda: None)
    from bipinstall import family, migrations, update
    monkeypatch.setattr(backup, "fetch", lambda home, key, *, pinned: calls.append((key, pinned)))
    monkeypatch.setattr(backup, "put_back", lambda *args: {})
    monkeypatch.setattr(migrations, "run", lambda runner: [])
    monkeypatch.setattr(update, "gateway_units", lambda: [])
    monkeypatch.setattr(family, "bridge_restart", lambda home: ["true"])
    assert placemove.relay("restore", digest, mid, "a" * 64) == {"restored": True}
    assert backup.claimed(base)
    # Lost the worker after the bridge restarted but before it reported done.
    assert placemove.relay("restore", digest, mid, "a" * 64) == {"restored": True}
    with pytest.raises(ValueError, match="different restore"):
        placemove.relay("restore", digest, mid, "b" * 64)
    with pytest.raises(ValueError, match="already in use"):
        placemove.relay("restore", digest, mid + "1", "a" * 64)
    assert calls == [("k" * 43, "a" * 64)]
    assert not staged.exists()


def test_pinned_restore_reuses_partial_files_only_for_the_same_snapshot(tmp_path, monkeypatch):
    import subprocess
    base = tmp_path / "target"
    monkeypatch.setenv("HOME", str(base))
    layout(base, None)
    backup.configure("local-repository", "test", base)
    part = base / backup.RESTORE_TMP / "part"
    reused = []

    def interrupted(args, env, **kwargs):
        if args[0] != "restore":
            return subprocess.CompletedProcess(args, 0)
        reused.append(part.exists())
        part.write_text("already downloaded")
        return subprocess.CompletedProcess(args, 1, stderr="interrupted")

    monkeypatch.setattr(backup, "restic", interrupted)
    for snapshot in ("a", "a", "b"):
        with pytest.raises(backup.BackupError, match="interrupted"):
            backup.fetch(base, "test", pinned=snapshot * 64)
    assert reused == [False, True, False]
