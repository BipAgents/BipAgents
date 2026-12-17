"""A stuck repository cleanup must yield to a backup, including its exclusive restic lock."""
import subprocess

from bipinstall import backup
from test_backup import LockedRepository, T
from test_backup_activity import a_place


def test_backup_never_starts_cleanup_and_cleanup_uses_one_quiet_history(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    commands = []
    repo = LockedRepository()

    def restic(args, env, timeout=3600):
        commands.append(args)
        return repo(args, env, timeout)

    monkeypatch.setattr(backup, "restic", restic)
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    backup.run(home, now=T)
    assert repo.calls == ["unlock", "cat", "backup"]
    original = (home / backup.STATE).read_bytes()
    assert backup.cleanup(home, T)["pruned"] == T
    assert commands[-2] == ["forget", "--quiet", "--host", "place", "--group-by", "host", *backup.KEEP]
    assert commands[-1] == ["prune", "--quiet", "--max-unused", "0"]
    assert (home / backup.STATE).read_bytes() == original


def test_cleanup_yields_its_exclusive_lock_to_a_due_backup(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    repo = LockedRepository()
    monkeypatch.setattr(backup, "restic", repo)
    backup.run(home, now=T)
    with backup.repository_access(home, cleaning=True) as acquired:
        assert acquired
        repo.locked = True
        repo.calls.clear()
        db.execute("INSERT INTO messages VALUES ('new')")
        db.commit()

        run = subprocess.run

        def stop(args, **kw):
            if args[0] != "systemctl":
                return run(args, **kw)
            assert args == ["systemctl", "--user", "stop", "bipagents-backup-thin.service"]
            assert kw["timeout"] <= 30
            assert not repo.calls
            import fcntl
            fcntl.flock(acquired, fcntl.LOCK_UN)
            return subprocess.CompletedProcess(args, 0)

        monkeypatch.setattr(subprocess, "run", stop)
        assert backup.check(home, now=T + 900, server=tmp_path / "lock")["backup"]
        assert repo.calls == ["unlock", "cat", "backup"]


def test_storage_poll_in_an_encrypted_data_directory_does_not_trigger_a_snapshot(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    data = home / ".local/share/bipagents/space/open/data"
    data.mkdir(parents=True)
    config = home / ".config/bipagents/bridge.toml"
    config.write_text(config.read_text().replace(str(home / "data"), str(data)))
    monkeypatch.setattr(backup, "restic", LockedRepository())
    backup.run(home, now=T)
    for minute in range(5, 65, 5):
        (data / "storage.json").write_text('{"at": %d}' % minute)
        assert not backup.check(home, now=T + 60 * minute)["backup"]
    assert backup.read_json(home / backup.CHECK)["current_at"] == T + 3600
    personal = data / "uploads/bipagents/storage.json"
    personal.parent.mkdir(parents=True)
    personal.write_text("personal")
    assert backup.check(home, now=T + 3900)["backup"]


def test_cleanup_skips_a_busy_repository_an_unpaired_place_and_a_restore(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    repo = LockedRepository()
    monkeypatch.setattr(backup, "restic", repo)
    assert not backup.cleanup(home, T)
    backup.run(home, now=T)
    repo.calls.clear()
    with backup.repository_access(home, cleaning=False):
        assert not backup.cleanup(home, T)
    for marker in (home / backup.MARKER, home / ".config/bipagents/setup.json"):
        marker.touch()
        assert not backup.cleanup(home, T)
        marker.unlink()
    assert not repo.calls and not (home / backup.THIN_STATE).exists()


def test_cleanup_never_buffers_the_path_listing(monkeypatch):
    for action in ("forget", "prune"):
        def run(args, **kw):
            assert kw["stdout"] == subprocess.DEVNULL
            assert kw["stderr"] == subprocess.PIPE
            return subprocess.CompletedProcess(args, 0)
        monkeypatch.setattr(subprocess, "run", run)
        assert backup.restic([action], {}).returncode == 0


def test_a_changed_file_list_cannot_keep_forgotten_data_forever(tmp_path, monkeypatch):
    import json
    import shutil
    import pytest
    if not shutil.which("restic"):
        pytest.skip("requires restic")
    home, db = a_place(tmp_path)
    env = backup.environment(backup.settings(home), home)
    monkeypatch.setattr(backup, "room_mb", lambda: None)

    def restic(*args):
        return subprocess.run(["restic", *args], env=env, text=True, capture_output=True, check=True).stdout

    restic("init")
    gone, kept = home / "gone", home / "kept"
    gone.write_text("forget this")
    kept.write_text("keep this")
    restic("backup", "--host", backup.HOST, "--time", "2026-10-01 10:00:00", str(gone), str(kept))
    gone.unlink()
    restic("backup", "--host", backup.HOST, "--time", "2026-11-01 10:00:00", str(kept))
    backup.write_private(home / backup.STATE, {"last_ok": T})
    assert backup.cleanup(home, T)["pruned"] == T
    snapshots = json.loads(restic("snapshots", "--json"))
    assert [s["paths"] for s in snapshots] == [[str(kept)]]
    restic("check", "--read-data")


def test_upgrade_preserves_an_interrupted_cleanup_until_its_own_timer_takes_over(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    monkeypatch.setattr(backup, "restic", LockedRepository())
    backup.write_private(home / backup.STATE, {"last_ok": T, "thin_started_at": T, "pruned": T - 86400})
    assert backup.run(home, now=T + 60)["thin_started_at"] == T
    state = backup.cleanup(home, T + 120)
    assert state["thin_failing_since"] == T and state["pruned"] == T - 86400
    current = backup.run(home, now=T + 180)
    assert "thin_started_at" not in current and "pruned" not in current
    assert backup.read_json(home / backup.THIN_STATE) == state
