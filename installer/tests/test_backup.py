import json
import os
import shutil
import sqlite3
import subprocess
import time
from contextlib import closing
from pathlib import Path

import pytest

from bipinstall import backup, cloud

T = 1_790_000_000.0
OLD, LAST = "a" * 64, "5" * 64
HISTORY = {OLD: T - 30 * 86400, LAST: T}   # one snapshot the rule lets go, and the last backup's


def printed(args, history=HISTORY):
    """What `restic list snapshots` and `restic snapshots --compact <ids>` (0.18, TZ=UTC) say of this history."""
    if args[0] == "list":
        return "".join(name + "\n" for name in history)
    rows = [(name[:8], time.strftime("%Y-%m-%d %H:%M:%S", time.gmtime(history[name]))) for name in args if name in history]
    return "" if args[0] != "snapshots" else "".join(
        ["ID        Time                 Host        Tags       Size\n", "-" * 57 + "\n",
         *(f"{name}  {at}  place       bipagents  10 B\n" for name, at in rows), "-" * 57 + "\n", f"{len(rows)} snapshots\n"])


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
    assert first["last_ok"] == T and first["snapshot"] and backup.cleanup(home, T)["pruned"] == T
    db.execute("INSERT INTO messages VALUES ('au revoir')")      # written meanwhile, in the WAL
    db.commit()
    (home / ".hermes" / "memories" / "MEMORY.md").write_text("Alex aime le thé.\n")
    second = backup.run(home, now=T + 3600)
    assert second["snapshot"] != first["snapshot"] and backup.cleanup(home, T + 3600)["pruned"] == T   # thinned once a day
    env = backup.environment(backup.settings(home), home)
    listed = subprocess.run(["restic", "ls", "latest"], env=env, capture_output=True, text=True).stdout
    assert str(home / ".hermes" / "memories" / "MEMORY.md") in listed
    assert str(home / "data" / "agent-pages" / "vie" / "courses.store.json") in listed   # a page's store too
    assert str(home / "cache") not in listed and "big.bin" not in listed               # caches stay
    copy = str(backup.sqlite_path(home / ".hermes" / "state.db", home / backup.STAGE))
    assert copy in listed and f"\n{home / '.hermes' / 'state.db'}\n" not in listed     # the copy, not the live file
    out = tmp_path / "restored"
    subprocess.run(["restic", "restore", "latest", "--target", str(out)], env=env, check=True, capture_output=True)
    # Restic repeats the absolute source path under out. Open the restored bytes
    # under a short name so a long pytest temp directory fits SQLite's limit.
    short = (out / copy.lstrip("/")).replace(tmp_path / "restored.db")
    with closing(sqlite3.connect(short)) as restored:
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
    units = dict(backup.units(tmp_path / "repo", tmp_path / "python"))
    unit, text = units["bipagents-backup.service"], units["bipagents-backup.timer"]
    assert "Nice=19" in unit and "IOSchedulingClass=idle" in unit and "-m bipinstall backup --quiet" in unit
    for made in units.values():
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
    assert backup._staged(db, stage, seen)[0] is None
    assert time.monotonic() - started < 5
    assert seen == {} and not list(stage.rglob("*.part"))
    holder.close()   # the browser closed: its database is copied
    copied = backup._staged(db, stage, seen)[0]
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

    def __call__(self, args, env, timeout=3600, **kwargs):
        self.calls.append(args[0])
        if args[0] == "unlock":
            self.locked = False
            return subprocess.CompletedProcess(args, 0, "successfully removed 1 locks\n", "")
        if self.locked:
            return subprocess.CompletedProcess(args, 11, "", self.REFUSED)
        if args[0] == "backup":
            out = json.dumps({"message_type": "summary", "snapshot_id": LAST, "total_files_processed": 3,
                              "total_bytes_processed": 10, "data_added": 1})
            return subprocess.CompletedProcess(args, 0, out, "")
        return subprocess.CompletedProcess(args, 0, printed(args), "")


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
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    done = backup.run(home, now=T)
    assert done["last_ok"] == T and done["snapshot"] == LAST and "last_error" not in done
    assert restic.calls[0] == "unlock" and restic.calls.count("unlock") == 1


def test_a_thinning_that_fails_never_stops_the_backups_says_why_and_comes_back(tmp_path, monkeypatch):
    """02/12: the daily `forget --prune` killed at the place's memory ceiling had silently stopped every backup after
    it. Now two steps (forget, light; prune, heavy): a prune that dies is said (`thin_error`, `thin_failing_since`),
    the next backups go on (its lock lifted by `restic unlock`) without trying it again at each of them, and it is
    tried again THIN_RETRY later; once it works, the snapshots and the repository are thinned and the error goes."""
    home, _ = a_place(tmp_path)
    monkeypatch.setenv("HOME", str(home))
    backup.configure(str(tmp_path / "repo"), "token-of-this-place")
    (home / ".config" / "bipagents" / "setup.json").unlink()
    restic = LockedRepository()
    restic.locked, calls = False, []
    monkeypatch.setattr(backup, "room_mb", lambda: None)

    def prune_killed(args, env, timeout=3600, **kwargs):
        calls.append(args[0])
        if args[0] == "prune":   # killed after taking its exclusive lock: the lock stays
            restic.locked = True
            return subprocess.CompletedProcess(args, -9, "", "")
        return restic(args, env, timeout)
    monkeypatch.setattr(backup, "restic", prune_killed)
    done = backup.run(home, now=T)
    assert done["last_ok"] == T and "pruned" not in done
    done = backup.cleanup(home, T)
    assert done["thin_error"].startswith("prune: exit -9") and done["thin_failing_since"] == T
    assert calls[-2:] == ["forget", "prune"]   # the snapshots out of the rules forgotten first, apart
    calls.clear()
    later = backup.run(home, now=T + 3600)   # the lock lifted, the backup goes on, the prune not tried again yet
    assert later["last_ok"] == T + 3600 and "last_error" not in later
    assert calls[0] == "unlock" and "prune" not in calls and backup.cleanup(home, T + 3600)["thin_failing_since"] == T
    monkeypatch.setattr(backup, "restic", restic)
    again = backup.cleanup(home, T + backup.THIN_RETRY)
    assert again["pruned"] == T + backup.THIN_RETRY
    assert not {"thin_error", "thin_failed_at", "thin_failing_since"} & set(again)


def test_the_prune_waits_for_room_in_a_place_nearly_full(tmp_path, monkeypatch):
    """Measured 02/12 (Debian 13, restic 0.18.0, a place of a VPS-1 at 4 places with its memory and swap nearly
    full): the prune held the place at its MemoryHigh for minutes, its programs waiting on memory (PSI full ~50 %),
    the state `unstick` stops a program in. The snapshots are forgotten all the same; the prune waits, said."""
    home, _ = a_place(tmp_path)
    monkeypatch.setenv("HOME", str(home))
    backup.configure(str(tmp_path / "repo"), "token-of-this-place")
    (home / ".config" / "bipagents" / "setup.json").unlink()
    restic = LockedRepository()
    restic.locked = False
    monkeypatch.setattr(backup, "restic", restic)
    monkeypatch.setattr(backup, "room_mb", lambda: 93)
    done = backup.run(home, now=T)
    assert done["last_ok"] == T and "pruned" not in done and "prune" not in restic.calls
    done = backup.cleanup(home, T)
    assert "forget" in restic.calls and done["thin_error"].startswith("prune: exit 1: postponed: the place has 93 MB")
    monkeypatch.setattr(backup, "room_mb", lambda: 600)
    again = backup.cleanup(home, T + backup.THIN_RETRY)
    assert again["pruned"] == T + backup.THIN_RETRY and "prune" in restic.calls and "thin_error" not in again


def test_restic_s_memory_stays_inside_the_room_the_place_has_over_its_soft_share(tmp_path, monkeypatch):
    """02/12: the daily prune went over a VPS-1 place's MemoryMax (768 / 896 MB at 4 places) and was killed. restic
    gets a low GOGC, and a GOMEMLIMIT inside the room between the slice's MemoryHigh and MemoryMax."""
    cgroup = tmp_path / "cgroup"
    root = tmp_path / "fs"
    place = root / "user.slice" / "user-1002.slice"
    place.mkdir(parents=True)
    cgroup.write_text("0::/user.slice/user-1002.slice/user@1002.service/app.slice/bipagents-backup-check.service\n")
    (place / "memory.high").write_text("%d\n" % (768 * backup.MIB))
    (place / "memory.max").write_text("%d\n" % (896 * backup.MIB))
    env = backup.memory_env(cgroup, root)
    assert env == {"GOGC": backup.RESTIC_GOGC, "GOMEMLIMIT": "%dMiB" % int(128 * backup.GO_LIMIT_SHARE)}
    # the room left: memory up to MemoryHigh and swap up to MemorySwapMax (the lab's place held stuck: over its
    # MemoryHigh, 1 MB of swap left, 92 MB to its MemoryMax that it couldn't use)
    (place / "memory.current").write_text("%d\n" % (804 * backup.MIB))
    (place / "memory.swap.max").write_text("%d\n" % (1152 * backup.MIB))
    (place / "memory.swap.current").write_text("%d\n" % (1151 * backup.MIB))
    assert backup.room_mb(cgroup, root) == 1
    (place / "memory.current").write_text("%d\n" % (700 * backup.MIB))
    (place / "memory.swap.current").write_text("%d\n" % (400 * backup.MIB))
    assert backup.room_mb(cgroup, root) == 68 + 752
    assert int(env["GOMEMLIMIT"][:-3]) < 128   # never the whole room: the place's own programs move in it too
    # a bigger server's place: more room, more for restic (within GO_LIMIT_MAX_MB)
    (place / "memory.high").write_text("%d\n" % (1520 * backup.MIB))
    (place / "memory.max").write_text("%d\n" % (3000 * backup.MIB))
    assert backup.memory_env(cgroup, root)["GOMEMLIMIT"] == "%dMiB" % backup.GO_LIMIT_MAX_MB
    # no ceiling (an install of one's own, a slice without MemoryMax): only GOGC
    (place / "memory.max").write_text("max\n")
    (place / "memory.high").write_text("max\n")
    assert backup.memory_env(cgroup, root) == {"GOGC": backup.RESTIC_GOGC} and backup.room_mb(cgroup, root) is None
    cgroup.write_text("0::/system.slice/cron.service\n")
    assert backup.memory_env(cgroup, root) == {"GOGC": backup.RESTIC_GOGC}
    # restic gets them, unless its environment already says otherwise
    monkeypatch.setattr(backup, "memory_env", lambda: {"GOGC": "25", "GOMEMLIMIT": "96MiB"})
    data = {"url": "https://guichet.test/v1/backup/", "token": "tok", "password": "pw"}
    monkeypatch.delenv("GOGC", raising=False)
    monkeypatch.setenv("GOMEMLIMIT", "300MiB")
    env = backup.environment(data, tmp_path)
    assert env["GOGC"] == "25" and env["GOMEMLIMIT"] == "300MiB"


@pytest.mark.skipif(not hasattr(os, "fork"), reason="a process killed mid-way")
def test_a_backup_that_worked_is_recorded_before_the_thinning_and_a_killed_thinning_never_brings_it_back(
        tmp_path, monkeypatch):
    """02/12 from 15:27, server 1's pre-test places: each look backed up (the snapshot written at the guichet), then
    the thinning's forget took its lock, listed the snapshots, and its process was gone with the look's (the next
    look's unlock found its lock stale). The state was written only at the end: the backup that worked was never
    recorded (backup_at frozen at the guichet, last_ok old), so every look backed up again, and thinned again. Now
    the backup is recorded at once; a thinning stopped mid-way counts as failed (THIN_RETRY), said."""
    import signal
    home, db = a_place(tmp_path)   # db kept open to the end: `_` is reused below, and closing it rewrites state.db
    monkeypatch.setenv("HOME", str(home))
    backup.configure(str(tmp_path / "repo"), "token-of-this-place")
    (home / ".config" / "bipagents" / "setup.json").unlink()
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    calls = []

    def restic(args, env, timeout=3600, **kwargs):
        calls.append(args[0])
        if args[0] == "forget" and os.environ.get("KILL_THE_THINNING") == "1":
            os.kill(os.getpid(), signal.SIGKILL)   # the look's process gone, as with the unit stopped
        if args[0] == "backup":
            out = json.dumps({"message_type": "summary", "snapshot_id": LAST,
                              "total_files_processed": 3, "total_bytes_processed": 10, "data_added": 1})
            return subprocess.CompletedProcess(args, 0, out, "")
        return subprocess.CompletedProcess(args, 0, printed(args), "")
    monkeypatch.setattr(backup, "restic", restic)
    child = os.fork()
    if child == 0:   # the look, killed during its thinning
        os.environ["KILL_THE_THINNING"] = "1"
        try:
            backup.run(home, now=T)
            backup.cleanup(home, T)
        finally:
            os._exit(0)
    _, status = os.waitpid(child, 0)
    assert os.WIFSIGNALED(status) and os.WTERMSIG(status) == signal.SIGKILL
    state = backup.read_json(home / backup.STATE)
    assert state.get("last_ok") == T and state.get("snapshot"), state   # recorded before the thinning
    # what the seat agent tells the guichet (backup_at): that backup
    import importlib.util
    import pwd
    from pathlib import Path
    spec = importlib.util.spec_from_file_location(
        "seat_agent_record", Path(__file__).resolve().parents[1] / "cloud" / "seat-agent.py")
    agent = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(agent)
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda name: pwd.struct_passwd(
        (name, "x", 1000, 1000, "", str(home), "/bin/bash")))
    assert agent.last_backup("bip") == T
    # the next look: nothing changed since that backup, nothing done (not « first backup » again)
    lock = tmp_path / "server.lock"
    lock.write_text("")
    assert backup.check(home, now=T + 300, server=lock) == {"backup": False,
                                                            "why": "nothing changed since the last backup"}
    # a backup now (the app's button): recorded, the thinning not tried again before THIN_RETRY, and why it is said
    later = backup.run(home, now=T + 600)
    assert later["last_ok"] == T + 600 and "forget" not in calls
    later = backup.cleanup(home, T + 600)
    assert later["thin_error"].startswith("interrupted") and backup.cleanup(home, T + 3600)["thin_failing_since"] == T
    again = backup.cleanup(home, T + backup.THIN_RETRY)
    assert "forget" in calls and again["pruned"] == T + backup.THIN_RETRY and "thin_error" not in again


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


def test_backups_run_in_their_own_slice_beside_the_agents_share(tmp_path):
    """09/12 lab: a first backup pushed the place (935 of 1018 MB) over its MemoryHigh and left ~440 MB of Hermes in
    zram. The backup and its look run in their own slice, held to BACKUP_HIGH_MB there (never a MemoryMax: restic
    killed mid-way leaves a lock), and restic's GOMEMLIMIT is cut from that share."""
    made = dict(backup.units(tmp_path / "repo", tmp_path / "python"))
    assert made[backup.BACKUP_SLICE] == backup.BACKUP_SLICE_UNIT
    assert "[Slice]\nMemoryHigh=320M\n" in backup.BACKUP_SLICE_UNIT and "MemoryMax" not in backup.BACKUP_SLICE_UNIT
    for name in ("bipagents-backup.service", "bipagents-backup-check.service"):
        assert "\nSlice=bipagents_backup.slice\n" in made[name]
    assert "Slice=" not in made["bipagents-backup.timer"]
    cgroup, root = tmp_path / "cgroup", tmp_path / "fs"
    own = root / "user.slice" / "user-1002.slice" / "user@1002.service" / "bipagents_backup.slice"
    own.mkdir(parents=True)
    (own / "memory.high").write_text("%d\n" % (320 * backup.MIB))
    place = own.parent.parent
    (place / "memory.high").write_text("%d\n" % (768 * backup.MIB))
    (place / "memory.max").write_text("%d\n" % (896 * backup.MIB))
    cgroup.write_text("0::/user.slice/user-1002.slice/user@1002.service/bipagents_backup.slice/"
                      "bipagents-backup-check.service\n")
    # (review 10/12) the share less the Python around restic: never under the prune's ~174 MB live heap
    assert backup.memory_env(cgroup, root) == {"GOGC": backup.RESTIC_GOGC, "GOMEMLIMIT": "192MiB"}
    assert int(backup.memory_env(cgroup, root)["GOMEMLIMIT"][:-3]) >= 174
    # the room before a prune is its own slice's, not the place's (the agents may fill theirs)
    (own / "memory.current").write_text("%d\n" % (60 * backup.MIB))
    (place / "memory.current").write_text("%d\n" % (768 * backup.MIB))
    (place / "memory.swap.max").write_text("%d\n" % (512 * backup.MIB))
    (place / "memory.swap.current").write_text("%d\n" % (500 * backup.MIB))
    assert backup.room_mb(cgroup, root) == 260 + 12 >= backup.THIN_ROOM_MB
    # its slice without a share (an install of one's own): the place's room, as before
    (own / "memory.high").write_text("max\n")
    assert backup.memory_env(cgroup, root)["GOMEMLIMIT"] == "%dMiB" % int(128 * backup.GO_LIMIT_SHARE)


def test_installed_backups_move_to_their_slice_at_the_update(tmp_path, monkeypatch):
    from bipinstall import hermes, migrations
    units = tmp_path / ".config" / "systemd" / "user"
    units.mkdir(parents=True)
    (units / "bipagents-backup.service").write_text("[Service]\nType=oneshot\n")
    runner = hermes.Runner()
    monkeypatch.setattr(runner, "run", lambda args, **kw: None)
    assert "own slice" in migrations.backup_slice(runner, tmp_path)
    assert (units / backup.BACKUP_SLICE).read_text() == backup.BACKUP_SLICE_UNIT
    assert "Slice=bipagents_backup.slice" in (units / "bipagents-backup-check.service").read_text()
    assert migrations.BACKUP_SLICE in migrations.BRIDGE_ONLY
    assert migrations.backup_slice(runner, tmp_path / "none") == "no backups here"


@pytest.mark.parametrize("shared", [False, True])
@pytest.mark.parametrize("export", [False, True])
def test_locked_agent_wal_never_replaces_a_good_copy(tmp_path, monkeypatch, shared, export):
    from bipinstall import moving

    home, db = a_place(tmp_path)
    db.close()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setattr(moving, "SQLITE_BUSY_WAIT", 0.1)
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    repo = LockedRepository()
    monkeypatch.setattr(backup, "restic", repo)
    backup.configure(str(tmp_path / "repo"), "token-of-this-place")
    (home / ".config/bipagents/setup.json").unlink()
    inv = moving.read_inventory(home / ".config/bipagents/bridge.toml", home)
    root = inv.data_dir / "shares/bip" if shared else inv.hermes_home / "profiles/bip/workspace"
    root.mkdir(parents=True)
    path = root / "notes.sqlite"
    output = tmp_path / "export.bipagents"
    with closing(sqlite3.connect(path)) as writer:
        assert writer.execute("PRAGMA locking_mode=EXCLUSIVE").fetchone() == ("exclusive",)
        assert writer.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)
        writer.execute("PRAGMA wal_autocheckpoint=0")
        writer.execute("CREATE TABLE notes (id INTEGER PRIMARY KEY)")
        writer.execute("INSERT INTO notes VALUES (1)")
        writer.commit()
        assert writer.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()[0] == 0
    if export:
        moving.export(inv, output, "test-only", None)
        previous = output.read_bytes()
    else:
        first = backup.run(home, now=T)
        assert first["last_ok"] == T
        before = (home / backup.CHECK).read_bytes()
        repo.calls.clear()
    with closing(sqlite3.connect(path)) as writer:
        assert writer.execute("PRAGMA locking_mode=EXCLUSIVE").fetchone() == ("exclusive",)
        writer.execute("PRAGMA wal_autocheckpoint=0")
        writer.execute("INSERT INTO notes VALUES (2)")
        writer.commit()
        assert path.with_name(path.name + "-wal").stat().st_size > 0
        assert writer.execute("SELECT COUNT(*) FROM notes").fetchone() == (2,)
        if export:
            with pytest.raises(moving.SealedError, match="consistent SQLite"):
                moving.export(inv, output, "test-only", None)
            assert output.read_bytes() == previous
            assert not list(tmp_path.glob("*.part")) and not list(tmp_path.glob(".bip-export-*"))
        else:
            with pytest.raises(backup.BackupError, match="consistent SQLite"):
                backup.run(home, now=T + 60)
            assert "backup" not in repo.calls
            failed = backup.read_json(home / backup.STATE)
            assert failed["last_ok"] == T and failed["snapshot"] == first["snapshot"]
            assert failed["failed_at"] == T + 60 and path.name not in failed["last_error"]
            assert (home / backup.CHECK).read_bytes() == before
            assert not list((home / backup.STAGE).rglob("*.part"))
            assert not backup.decide(T + 61, True, T, T, failed["failed_at"])[0]
            assert backup.decide(T + 60 + backup.RETRY, True, T, T, failed["failed_at"])[0]
    if export:
        moving.export(inv, output, "test-only", None)
        tar, _, handle = moving.open_archive(output, "test-only")
        restored = tmp_path / "restored.sqlite"
        with handle, tar:
            for member in tar:
                if member.name.endswith("/notes.sqlite"):
                    assert not restored.exists()
                    restored.write_bytes(tar.extractfile(member).read())
    else:
        retry = T + 60 + backup.RETRY
        result = backup.run(home, now=retry)
        assert result["last_ok"] == retry and "last_error" not in result
        assert repo.calls.count("backup") == 1
        restored = backup.sqlite_path(path, home / backup.STAGE)
        assert os.fsencode(restored) in (home / backup.STAGE / "files").read_bytes().split(b"\0")
    assert restored.is_file()
    with closing(sqlite3.connect(restored)) as copy:
        assert copy.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        assert copy.execute("SELECT id FROM notes ORDER BY id").fetchall() == [(1,), (2,)]


@pytest.fixture
def paired_place(tmp_path, monkeypatch):
    from bipinstall import moving
    home, db = a_place(tmp_path)
    db.close()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    monkeypatch.setattr(backup, "restic", LockedRepository())
    backup.configure(str(tmp_path / "repo"), "token-of-this-place")
    (home / ".config/bipagents/setup.json").unlink()
    return moving.read_inventory(home / ".config/bipagents/bridge.toml", home)


@pytest.mark.parametrize("shared", [False, True])
def test_sqlite_header_alone_cannot_block_a_place(paired_place, tmp_path, shared):
    from bipinstall import moving
    inv = paired_place
    folder = inv.data_dir / "shared-files/famille" if shared else inv.hermes_home / "profiles/bip/workspace"
    folder.mkdir(parents=True)
    file = folder / "facture.pdf"
    contents = b"SQLite format 3\0" + b"\xff" * 84 + b"not a database"
    file.write_bytes(contents)
    for now in (T, T + 3600):
        assert backup.run(inv.home, now=now)["last_ok"] == now
        assert os.fsencode(file) in (inv.home / backup.STAGE / "files").read_bytes().split(b"\0")
    out = tmp_path / "out.bipagents"
    moving.export(inv, out, "test-only", None)
    tar, _, handle = moving.open_archive(out, "test-only")
    with handle, tar:
        member = next(m for m in tar if m.name.endswith("/facture.pdf"))
        assert tar.extractfile(member).read() == contents


def test_deep_database_uses_a_short_sqlite_target_and_keeps_committed_wal(paired_place, tmp_path):
    home = paired_place.home
    deep = paired_place.hermes_home / "profiles/bip/workspace/project"
    while len(os.fsencode(deep)) < 415:
        deep /= "subfolder"
    deep.mkdir(parents=True)
    path = deep / "fixture.sqlite"
    stage = home / backup.STAGE
    archived = backup.sqlite_path(path, stage)
    assert len(os.fsencode(stage / "sqlite" / str(path).lstrip("/"))) > 512
    assert len(os.fsencode(archived)) < 512
    with closing(sqlite3.connect(path)) as db:
        db.execute("PRAGMA journal_mode=WAL")
        db.execute("CREATE TABLE t(v)")
        db.execute("INSERT INTO t VALUES (1)")
        db.commit()
        assert backup.run(home, now=T)["last_ok"] == T
        assert os.fsencode(archived) in (stage / "files").read_bytes().split(b"\0")
        assert backup.read_json(stage / "manifest.json")["sqlite_paths"][archived.name] == str(path)
        with closing(sqlite3.connect(archived)) as copy:
            assert copy.execute("SELECT v FROM t").fetchall() == [(1,)]


def test_persistent_lock_sends_raw_with_warning_then_retries(paired_place, monkeypatch):
    from bipinstall import moving
    home = paired_place.home
    monkeypatch.setenv("LC_ALL", "C")
    path = paired_place.hermes_home / "state.db"
    stage = home / backup.STAGE
    assert backup.run(home, now=T)["last_ok"] == T
    monkeypatch.setattr(moving, "SQLITE_BUSY_WAIT", 0.05)
    holder = sqlite3.connect(path)
    try:
        holder.execute("PRAGMA locking_mode=EXCLUSIVE")
        holder.execute("INSERT INTO messages VALUES ('second')")
        holder.commit()
        for delta in (0, backup.RETRY):
            with pytest.raises(backup.BackupError):
                backup.run(home, now=T + 1 + delta)
            assert backup.read_json(home / backup.STATE)["sqlite_locked_since"] == T + 1
        state = backup.run(home, now=T + 1 + moving.SQLITE_DEFER)
        assert state["sqlite_raw"] and state["last_error"] == "Backup may be incomplete. We’ll try again."
        assert state["last_ok"] == T + 1 + moving.SQLITE_DEFER
        listed = (stage / "files").read_bytes().split(b"\0")
        assert os.fsencode(path) in listed and os.fsencode(path) + b"-wal" in listed
        assert backup.read_json(home / backup.CHECK)["backed"]["sum"] is None
    finally:
        holder.close()
    state = backup.run(home, now=T + 3600)
    assert not {"sqlite_raw", "last_error", "sqlite_locked_since"}.intersection(state)
    assert os.fsencode(path) not in (stage / "files").read_bytes().split(b"\0")


def test_database_paths_accept_older_snapshots_and_validate_hashed_ones(tmp_path):
    root = tmp_path / "sqlite"
    source = "/home/bip/data/bridge.db"
    old = root / source.lstrip("/")
    old.parent.mkdir(parents=True)
    old.write_bytes(b"old")
    info = {"roots": {"data": "/home/bip/data"}}
    assert list(backup._database_copies(root, info)) == [(old, source)]
    current = backup.sqlite_path(Path(source), tmp_path)
    old.rename(current)
    info["sqlite_paths"] = {current.name: source}
    assert list(backup._database_copies(root, info)) == [(current, source)]
    for bad in ("/other/data.db", "/home/bip/data/../settings", "/home/bip/data/another.db"):
        info["sqlite_paths"] = {current.name: bad}
        with pytest.raises(backup.BackupError):
            list(backup._database_copies(root, info))
    info["sqlite_paths"] = {current.name: source}
    current.unlink()
    with pytest.raises(backup.BackupError):
        list(backup._database_copies(root, info))


def test_database_beyond_sqlites_source_path_limit_travels_as_is(paired_place, tmp_path):
    from bipinstall import moving
    home = paired_place.home
    deep = paired_place.hermes_home / "profiles/bip/workspace"
    while len(os.fsencode(deep)) < 535:
        deep /= "subfolder"
    deep.mkdir(parents=True)
    file = deep / "fixture.sqlite"
    shutil.copyfile(paired_place.hermes_home / "state.db", file)
    assert backup.run(home, now=T)["last_ok"] == T
    listed = (home / backup.STAGE / "files").read_bytes().split(b"\0")
    # SQLite builds with a larger pathname limit may make a consistent copy.
    assert os.fsencode(file) in listed or os.fsencode(backup.sqlite_path(file, home / backup.STAGE)) in listed
    out = tmp_path / "out.bipagents"
    moving.export(paired_place, out, "test-only", None)
    tar, _, handle = moving.open_archive(out, "test-only")
    with handle, tar:
        member = next(m for m in tar if m.name.endswith("/fixture.sqlite"))
        assert member.size == file.stat().st_size


def test_legacy_mirrors_survive_until_the_first_complete_snapshot(paired_place, monkeypatch, tmp_path):
    inv = paired_place
    stage = inv.home / backup.STAGE
    source = inv.hermes_home / "state.db"
    previous = stage / "sqlite" / str(source).lstrip("/")
    previous.parent.mkdir(parents=True)
    shutil.copyfile(source, previous)
    old = previous.read_bytes()
    signature = backup._signature(source)
    backup.write_private(stage / "seen.json", {str(source): signature})
    # Cleanup must never enter a directory through a symlink.
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "keep").write_bytes(b"untouched")
    previous.with_name("nested").symlink_to(outside, target_is_directory=True)
    time.sleep(0.02)  # past one tick of the disk's clock: same size, only the time tells it changed
    with closing(sqlite3.connect(source)) as db:
        db.execute("INSERT INTO messages VALUES ('changed since the upgrade')")
        db.commit()

    real = backup.restic
    for status in (1, 3):
        def incomplete(args, env, timeout=3600, **kwargs):
            done = real(args, env, timeout, **kwargs)
            if args[0] == "backup":
                done.returncode = status
            return done
        monkeypatch.setattr(backup, "restic", incomplete)
        if status == 1:
            with pytest.raises(backup.BackupError):
                backup.run(inv.home, now=T)
        else:
            backup.run(inv.home, now=T + 1)
        assert previous.read_bytes() == old
        # A previous installer must not mistake the old copy for the updated one.
        assert backup.read_json(stage / "seen.json").get(str(source)) != backup._signature(source)

    monkeypatch.setattr(backup, "restic", real)
    assert backup.run(inv.home, now=T + 2)["snapshot"]
    assert not previous.exists()
    assert (outside / "keep").read_bytes() == b"untouched"
    with closing(sqlite3.connect(backup.sqlite_path(source, stage))) as db:
        assert db.execute("SELECT text FROM messages ORDER BY rowid DESC").fetchone() == ("changed since the upgrade",)


@pytest.mark.parametrize("language,expected", [
    ("fr", "Sauvegarde peut-être incomplète. On réessaie."),
    ("en", "Backup may be incomplete. We’ll try again."),
    ("de", "Sicherung eventuell unvollständig. Wir versuchen es erneut."),
    ("es", "La copia puede estar incompleta. Lo intentaremos de nuevo."),
])
def test_busy_backup_uses_the_places_language_and_the_bips_name(paired_place, monkeypatch, language, expected):
    from bipinstall import moving
    inv = paired_place
    with inv.config.open("a") as f:
        f.write('\n[agents.daily]\ndisplay_name = "Vie"\n')
    backup.write_private(inv.data_dir / "notebook/state.json", {"language": language})
    monkeypatch.setenv("LANG", "es_ES.UTF-8")
    db = inv.hermes_home / "profiles/daily/workspace/private/state.db"
    db.parent.mkdir(parents=True)
    shutil.copyfile(inv.hermes_home / "state.db", db)
    monkeypatch.setattr(moving, "sqlite_backup", lambda path, target: moving.LOCKED if path == db else moving.UNREADABLE)
    backup.write_private(inv.home / backup.STATE, {"sqlite_locked_since": T - moving.SQLITE_DEFER})
    warning = backup.run(inv.home, now=T)["last_error"]
    assert warning == f"Vie — {expected}"
    assert len(warning.splitlines()) == 1 and len(warning) < 80


def test_complete_snapshot_releases_changed_and_obsolete_mirrors(paired_place):
    inv = paired_place
    stage = inv.home / backup.STAGE
    source = inv.hermes_home / "state.db"
    previous = stage / "sqlite" / str(source).lstrip("/")
    previous.parent.mkdir(parents=True)
    previous.write_bytes(b"old")
    orphan = previous.with_name("removed.db")
    orphan.write_bytes(b"removed")
    stable = source.with_name("unchanged.db")
    shutil.copyfile(source, stable)
    mirror = previous.with_name(stable.name)
    shutil.copyfile(stable, mirror)
    inode = mirror.stat().st_ino
    backup.write_private(stage / "seen.json", {str(source): [1, 2, 3, 4], str(stable): backup._signature(stable)})
    assert backup.run(inv.home, now=T)["snapshot"]
    assert backup.sqlite_path(source, stage).is_file()
    assert backup.sqlite_path(stable, stage).stat().st_ino == inode
    assert not previous.exists() and not orphan.exists() and not mirror.exists()
