import json
import os
import shutil
import sqlite3
import subprocess
import time

import pytest

from bipinstall import backup, cloud

T = 1_790_000_000.0


def a_place(tmp_path):
    """An account with a bridge, a Hermes with a memory, a database and a cache, still waiting for its app."""
    home = tmp_path / "bip"
    config = home / ".config" / "bipagents"
    config.mkdir(parents=True)
    hermes_home = home / ".hermes"
    (hermes_home / "memories").mkdir(parents=True)
    (hermes_home / "memories" / "MEMORY.md").write_text("Alex aime le café.\n")
    (hermes_home / "cache").mkdir()
    (hermes_home / "cache" / "big.bin").write_bytes(b"x" * 1000)
    db = sqlite3.connect(hermes_home / "state.db")
    db.execute("PRAGMA journal_mode=WAL")
    db.execute("CREATE TABLE messages (text TEXT)")
    db.execute("INSERT INTO messages VALUES ('bonjour')")
    db.commit()
    (config / "bridge.toml").write_text(f'bridge_key = "k"\ndata_dir = "{home / "data"}"\n\n[hermes]\nhome = '
                                        f'"{hermes_home}"\n')
    (home / "data").mkdir()
    # an agent's page and what was typed in it (bridge page_store.rs): kept like the page
    pages = home / "data" / "agent-pages" / "vie"
    pages.mkdir(parents=True)
    (pages / "courses.html").write_text("<h1>Courses</h1>")
    (pages / "courses.store.json").write_text('{"rev": 1, "keys": {"courses": {"items": []}}, "acts": []}')
    (config / "setup.json").write_text('{"pair": "secret"}')
    return home, db


@pytest.mark.skipif(shutil.which("restic") is None, reason="no restic here")
def test_a_paired_place_is_backed_up_encrypted_without_caches(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    monkeypatch.setenv("HOME", str(home))
    data = backup.configure(str(tmp_path / "repo"), "token-of-this-place")
    assert len(data["password"]) >= 40 and (home / backup.SETTINGS).stat().st_mode & 0o777 == 0o600
    assert backup.configure(str(tmp_path / "repo"), "new-token")["password"] == data["password"]   # same key
    assert backup.run(home)["skipped"] == "not paired yet"
    assert not (tmp_path / "repo").exists()
    (home / ".config" / "bipagents" / "setup.json").unlink()     # the app paired it
    first = backup.run(home, now=T)
    assert first["last_ok"] == T and first["snapshot"] and first["pruned"] == T
    db.execute("INSERT INTO messages VALUES ('au revoir')")      # written meanwhile, in the WAL
    db.commit()
    (home / ".hermes" / "memories" / "MEMORY.md").write_text("Alex aime le thé.\n")
    second = backup.run(home, now=T + 3600)
    assert second["snapshot"] != first["snapshot"] and second["pruned"] == T   # thinned once a day
    env = backup.environment(backup.settings(home), home)
    listed = subprocess.run(["restic", "ls", "latest"], env=env, capture_output=True, text=True).stdout
    assert str(home / ".hermes" / "memories" / "MEMORY.md") in listed
    assert str(home / "data" / "agent-pages" / "vie" / "courses.store.json") in listed   # a page's store too
    assert str(home / "cache") not in listed and "big.bin" not in listed               # caches stay
    copy = str(home / backup.STAGE / "sqlite" / str(home / ".hermes" / "state.db").lstrip("/"))
    assert copy in listed and f"\n{home / '.hermes' / 'state.db'}\n" not in listed     # the copy, not the live file
    out = tmp_path / "restored"
    subprocess.run(["restic", "restore", "latest", "--target", str(out)], env=env, check=True, capture_output=True)
    restored = sqlite3.connect(out / copy.lstrip("/"))
    assert [r[0] for r in restored.execute("SELECT text FROM messages")] == ["bonjour", "au revoir"]
    assert (out / str(home / ".hermes" / "memories" / "MEMORY.md").lstrip("/")).read_text() == "Alex aime le thé.\n"
    manifest = json.loads((out / str(home / backup.STAGE / "manifest.json").lstrip("/")).read_text())
    assert manifest["roots"]["hermes"] == str(home / ".hermes") and manifest["stage"] == str(home / backup.STAGE)
    state = json.loads((home / backup.STATE).read_text())
    assert state["last_ok"] == T + 3600 and "last_error" not in state
    wrong = dict(backup.settings(home), password="not the key")
    (home / backup.SETTINGS).write_text(json.dumps(wrong))
    with pytest.raises(backup.BackupError):
        backup.run(home, now=T + 7200)
    state = json.loads((home / backup.STATE).read_text())
    assert state["last_ok"] == T + 3600 and state["last_error"] and "not the key" not in state["last_error"]


def test_the_guichet_s_address_carries_the_token_and_the_units_run_at_low_priority(tmp_path):
    data = {"url": "https://guichet.test/v1/backup/", "token": "tok", "password": "pw"}
    assert backup.repository(data) == "rest:https://place:tok@guichet.test/v1/backup/"
    env = backup.environment(data, tmp_path)
    assert env["RESTIC_PASSWORD"] == "pw" and "tok" in env["RESTIC_REPOSITORY"]
    (service, unit), (looking, look), (timer, text) = backup.units(tmp_path / "repo", tmp_path / "python")
    assert "Nice=19" in unit and "IOSchedulingClass=idle" in unit and "-m bipinstall backup --quiet" in unit
    for made in (unit, look, text):
        assert "pw" not in made and "tok" not in made                                 # no secret in the units
    assert "OnCalendar=*:0/5" in text and "FixedRandomDelay=true" in text   # test_backup_activity.py: the rest


def locked_by_its_program(path):
    """A database its program keeps locked, as a running Chrome keeps its profile's (exclusive locking mode)."""
    path.parent.mkdir(parents=True, exist_ok=True)
    holder = sqlite3.connect(path, isolation_level=None)
    holder.execute("PRAGMA locking_mode=EXCLUSIVE")
    holder.execute("CREATE TABLE t (v TEXT)")
    holder.execute("INSERT INTO t VALUES ('session=1')")   # its first write takes the lock until it closes
    return holder


def test_a_database_its_program_keeps_locked_goes_as_it_is_without_waiting(tmp_path, monkeypatch):
    """01/12, place 6 of server 2: Python's backup() retries a locked database forever (never an sqlite3.Error), so
    a look copying a running Chrome's database held the server's backup lock for hours, and every other place of the
    server backed up only once 2 hours late. Given up once still busy after SQLITE_BUSY_WAIT: the file goes as it is."""
    from bipinstall import moving
    monkeypatch.setattr(moving, "SQLITE_BUSY_WAIT", 0.3)
    db = tmp_path / "browsers" / "vie" / "profile" / "Default" / "Cookies"
    holder = locked_by_its_program(db)
    stage, seen = tmp_path / "stage", {}
    started = time.monotonic()
    assert backup.sqlite_copy(db, stage, seen) is None
    assert time.monotonic() - started < 5
    assert seen == {} and not list(stage.rglob("*.part"))
    holder.close()   # the browser closed: its database is copied
    copied = backup.sqlite_copy(db, stage, seen)
    assert copied and sqlite3.connect(copied).execute("SELECT v FROM t").fetchone() == ("session=1",)


class LockedRepository:
    """restic as a repository answers once a killed `forget --prune` left its exclusive lock in it (02/12, server 1's
    places 1 and 2: the daily thinning stopped right after taking its lock, never refreshed nor removed): every command
    needing a lock is refused, `unlock` removes it (the process holding it is gone: stale, as restic sees it)."""
    REFUSED = ("unable to create lock in backend: repository is already locked exclusively by PID 4242 on server by "
               "bip2 (UID 1002)\nlock was created at 2026-12-02 06:36:12 (3h4m ago)\nstorage ID 7f1e0521\nthe `unlock` "
               "command can be used to remove stale locks")

    def __init__(self):
        self.locked, self.calls = True, []

    def __call__(self, args, env, timeout=3600):
        self.calls.append(args[0])
        if args[0] == "unlock":
            self.locked = False
            return subprocess.CompletedProcess(args, 0, "successfully removed 1 locks\n", "")
        if self.locked:
            return subprocess.CompletedProcess(args, 11, "", self.REFUSED)
        if args[0] == "backup":
            out = json.dumps({"message_type": "summary", "snapshot_id": "s2", "total_files_processed": 3,
                              "total_bytes_processed": 10, "data_added": 1})
            return subprocess.CompletedProcess(args, 0, out, "")
        return subprocess.CompletedProcess(args, 0, "", "")


def test_a_lock_left_by_a_killed_restic_never_stops_the_place_s_backups(tmp_path, monkeypatch):
    """02/12: a `forget --prune` killed mid-way left its exclusive lock, and every backup of the place after it was
    refused (« repository is already locked exclusively »), for good: nothing ever removed it. Each run starts with
    `restic unlock`, which removes stale locks only (their process gone, or not refreshed for 30 minutes)."""
    home, _ = a_place(tmp_path)
    monkeypatch.setenv("HOME", str(home))
    backup.configure(str(tmp_path / "repo"), "token-of-this-place")
    (home / ".config" / "bipagents" / "setup.json").unlink()     # paired
    restic = LockedRepository()
    monkeypatch.setattr(backup, "restic", restic)
    done = backup.run(home, now=T)
    assert done["last_ok"] == T and done["snapshot"] == "s2" and "last_error" not in done
    assert restic.calls[0] == "unlock" and restic.calls.count("unlock") == 1


def test_a_thinning_that_fails_says_why(tmp_path, monkeypatch):
    """The daily `forget --prune` failing was silent: its reason kept beside the backup (the backup itself worked)."""
    home, _ = a_place(tmp_path)
    monkeypatch.setenv("HOME", str(home))
    backup.configure(str(tmp_path / "repo"), "token-of-this-place")
    (home / ".config" / "bipagents" / "setup.json").unlink()
    restic = LockedRepository()
    restic.locked = False

    def forget_killed(args, env, timeout=3600):
        if args[0] == "forget":
            return subprocess.CompletedProcess(args, -9, "", "")
        return restic(args, env, timeout)
    monkeypatch.setattr(backup, "restic", forget_killed)
    done = backup.run(home, now=T)
    assert done["last_ok"] == T and "pruned" not in done and "-9" in done["thin_error"]
    restic.locked = False
    monkeypatch.setattr(backup, "restic", restic)
    again = backup.run(home, now=T + 3600)
    assert again["pruned"] == T + 3600 and "thin_error" not in again


def test_the_setup_s_backup_must_be_https_with_a_token(tmp_path):
    path = tmp_path / "cloud.json"
    base = {"v": 1, "pair": "p" * 43, "language": "fr", "profile": "solo"}
    path.write_text(json.dumps({**base, "backup": {"url": "https://guichet.test/v1/backup/", "token": "t" * 43}}))
    assert cloud.read(path).backup == {"url": "https://guichet.test/v1/backup/", "token": "t" * 43}
    path.write_text(json.dumps(base))
    assert cloud.read(path).backup is None
    for bad in ({"url": "http://guichet.test/", "token": "t" * 43}, {"url": "https://g.test/"}, "x"):
        path.write_text(json.dumps({**base, "backup": bad}))
        with pytest.raises(cloud.CloudError):
            cloud.read(path)
