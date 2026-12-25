"""Backups and cleanup take turns, even when restic holds an exclusive lock."""
import contextlib
import fcntl
import json
import os
import random
import shutil
import signal
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
from pathlib import Path
from types import SimpleNamespace

import pytest

from bipinstall import backup
from test_backup import LAST, OLD, LockedRepository, T, printed
from test_backup_activity import a_place


def test_backup_never_runs_cleanup_inline_and_cleanup_uses_one_quiet_history(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    commands = []
    limits = {}
    repo = LockedRepository()

    def restic(args, env, timeout=3600, **kwargs):
        commands.append(args)
        limits[args[0]] = timeout
        return repo(args, env, timeout)

    monkeypatch.setattr(backup, "restic", restic)
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    backup.run(home, now=T)
    assert repo.calls == ["unlock", "cat", "backup"]
    original = (home / backup.STATE).read_bytes()
    assert backup.cleanup(home, T)["pruned"] == T
    assert commands[3:] == [["unlock"], ["list", "snapshots", "--quiet"],
                            ["snapshots", "--quiet", "--compact", LAST, OLD], ["forget", "--quiet", OLD],
                            ["prune", "--quiet", "--max-unused", "0"]]
    assert (home / backup.STATE).read_bytes() == original
    assert limits["forget"] == 600 and limits["prune"] == 2400 and limits["unlock"] == 120
    assert 2400 < backup.THIN_BUDGET < 45 * 60


def test_two_preemptions_yield_the_repository_without_a_failure_or_six_hour_delay(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    repo = LockedRepository()
    monkeypatch.setattr(backup, "restic", repo)
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    backup.run(home, now=T)
    run = subprocess.run

    def stop(args, **kw):
        if args[0] != "systemctl":
            return run(args, **kw)
        assert args == ["systemctl", "--user", "stop", "bipagents-backup-thin.service"]
        assert kw["timeout"] <= 30
        assert not repo.calls
        service.close()
        return subprocess.CompletedProcess(args, 0)

    monkeypatch.setattr(subprocess, "run", stop)
    status = home / backup.THIN_STATE
    for attempt in (1, 2):
        due = T + attempt * 900
        with contextlib.ExitStack() as service:
            assert service.enter_context(backup.repository_access(home, cleaning=True)) is not None
            backup.write_private(status, dict(backup.read_json(status), thin_started_at=due - 60))
            repo.locked = True
            repo.calls.clear()
            db.execute("INSERT INTO messages VALUES ('new')")
            db.commit()
            assert backup.check(home, now=due, server=tmp_path / "lock")["backup"]
            assert repo.calls == ["unlock", "cat", "backup"]
        state = backup.read_json(status)
        assert state == {"thin_preemptions": attempt}
        assert backup.thin_due(state, due + 7 * 60)
    retried = backup.cleanup(home, due + 8 * 60)
    assert retried == {"pruned": due + 8 * 60, "retention": backup.RETENTION}


def test_after_two_stops_the_backup_waits_without_holding_the_server_lock(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    server = tmp_path / "server.lock"
    server.touch()
    repo = LockedRepository()
    monkeypatch.setattr(backup, "restic", repo)
    monkeypatch.setattr(backup, "SERVER_LOCK", server)
    status = home / backup.THIN_STATE
    backup.write_private(status, {"thin_preemptions": 2, "thin_started_at": T})
    with contextlib.ExitStack() as service:
        assert service.enter_context(backup.repository_access(home, cleaning=True)) is not None

        def finish(seconds):
            assert not repo.calls
            with server.open() as other:
                fcntl.flock(other, fcntl.LOCK_EX | fcntl.LOCK_NB)
            backup.write_private(status, {"pruned": T, "retention": backup.RETENTION})
            service.close()

        # Only the lock wait ends cleanup. subprocess may also sleep while waiting for Git in manifest().
        monkeypatch.setattr(backup, "time", SimpleNamespace(monotonic=lambda: 0, sleep=finish))
        assert backup.run(home, now=T + 60)["last_ok"] == T + 60
        assert backup.read_json(status)["pruned"] == T
        assert repo.calls == ["unlock", "cat", "backup"]


def test_only_the_initial_cleanup_is_spread_across_places(tmp_path, monkeypatch):
    for delay in (0, 899):
        def draw(limit):
            assert limit == 900
            return delay
        monkeypatch.setattr(backup.secrets, "randbelow", draw)
        timer = dict(backup.units(tmp_path, tmp_path / "python"))["bipagents-backup-thin.timer"]
        assert f"OnActiveSec={120 + delay}s\n" in timer
        assert "OnUnitInactiveSec=7min\nRandomizedDelaySec=1min\nAccuracySec=10s" in timer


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
    if not shutil.which("restic"):
        pytest.skip("requires restic")
    home, db = a_place(tmp_path)
    env = backup.environment(backup.settings(home), home)
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    now = time.time()

    def restic(*args):
        return subprocess.run(["restic", *args], env=env, text=True, capture_output=True, check=True).stdout

    restic("init")
    gone, kept = home / "gone", home / "kept"
    gone.write_text("forget this")
    kept.write_text("keep this")
    ours = ("backup", "--host", backup.HOST, "--tag", "bipagents", "--json", "--quiet", "--time")
    restic(*ours, "2026-10-01 10:00:00", str(gone), str(kept))
    gone.unlink()
    last = json.loads(restic(*ours, "2026-11-01 10:00:00", str(kept)).splitlines()[-1])["snapshot_id"]
    backup.write_private(home / backup.STATE, {"last_ok": now, "snapshot": last})
    assert backup.cleanup(home, now)["pruned"] == now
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


def test_a_successful_backup_requests_due_cleanup_after_releasing_the_locks(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    unit = home / ".config/systemd/user/bipagents-backup-thin.service"
    unit.parent.mkdir(parents=True)
    unit.touch()
    server = tmp_path / "server.lock"
    server.touch()
    monkeypatch.setattr(backup, "SERVER_LOCK", server)
    monkeypatch.setattr(backup, "restic", LockedRepository())
    requested = []
    run = subprocess.run

    def start(args, **kw):
        if args[0] != "systemctl":
            return run(args, **kw)
        assert args == ["systemctl", "--user", "start", "--no-block", unit.name]
        assert kw["timeout"] <= 5
        for path in (home / backup.OWN_LOCK, home / backup.THIN_LOCK, server):
            with path.open() as lock:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        requested.append(backup.read_json(home / backup.STATE)["last_ok"])
        raise subprocess.TimeoutExpired(args, 5)  # a failed start cannot undo the backup

    monkeypatch.setattr(subprocess, "run", start)
    assert backup.check(home, now=T)["backup"]
    assert backup.run(home, now=T + 1)["last_ok"] == T + 1
    backup.write_private(home / backup.THIN_STATE, {"thin_failed_at": T})
    assert backup.run(home, now=T + 2)["last_ok"] == T + 2
    assert requested == [T, T + 1]


@pytest.mark.parametrize("action", ["forget", "prune"])
def test_hung_cleanup_times_out_while_another_place_backs_up(tmp_path, monkeypatch, capsys, action):
    home, db = a_place(tmp_path)
    other, other_db = a_place(tmp_path / "other")
    server = tmp_path / "server.lock"
    server.touch()
    monkeypatch.setattr(backup, "SERVER_LOCK", server)
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    thin_server = server.with_name("backup-thin.lock")
    thin_server.touch()
    monkeypatch.setitem(backup.THIN_TIMEOUTS, action, 2)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("PATH", str(tmp_path) + os.pathsep + os.environ["PATH"])
    marker = tmp_path / "running"
    fake = tmp_path / "restic"
    fake.write_text(f"""#!/usr/bin/env python3
import os, signal, sys, time
if sys.argv[1] == "{action}":
    if sys.argv[1] == "prune":
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
    print(os.environ["RESTIC_PASSWORD"], file=sys.stderr, flush=True)
    with open({str(marker)!r} + ".tmp", "w") as f:
        f.write(str(os.getpid()))
    os.replace({str(marker)!r} + ".tmp", {str(marker)!r})
    time.sleep(60)
elif sys.argv[1] == "backup":
    print('{{"message_type":"summary","snapshot_id":"{LAST}"}}')
elif sys.argv[1] in ("list", "snapshots"):
    print({{"list": {printed(["list"])!r}, "snapshots": {printed(["snapshots", OLD, LAST])!r}}}[sys.argv[1]])
""")
    fake.chmod(0o700)
    assert backup.check(home, now=T)["snapshot"] == LAST
    start = time.monotonic()
    with ThreadPoolExecutor(max_workers=1) as pool:
        future = pool.submit(backup.cleanup, home, T)
        while not marker.exists() and not future.done() and time.monotonic() - start < 5:
            time.sleep(0.01)
        assert marker.exists()
        if sys.platform == "linux":
            # These two locks survive if the service manager kills Python first.
            fds = Path("/proc") / marker.read_text() / "fd"
            targets = {fd.resolve() for fd in fds.iterdir()}
            assert (home / backup.THIN_LOCK).resolve() in targets and server.resolve() not in targets
            assert thin_server.resolve() in targets and (home / backup.SERVICE_LOCK).resolve() not in targets
        with backup.repository_access(home, cleaning=True) as acquired:
            assert acquired is None
        with server.open() as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        assert backup.check(other, now=T, wait=0)["snapshot"] == LAST
        deferred = backup.cleanup(other, T)
        assert deferred["thin_failing_since"] == T and "thin_failed_at" not in deferred
        assert "thin_started_at" not in deferred and backup.thin_due(deferred, T + 1)
        assert not future.done()
        state = future.result(timeout=10)
    assert time.monotonic() - start < 12
    with pytest.raises(ProcessLookupError):
        os.kill(int(marker.read_text()), 0)
    assert state == backup.read_json(home / backup.THIN_STATE)
    assert state["thin_failing_since"] == T and "thin_started_at" not in state
    assert state["thin_error"] == f"{action}: exit 124: timed out after 2 s"
    diagnostic = state["thin_diagnostics"]
    assert diagnostic["step"] == action and diagnostic["at"] > 0
    if sys.platform == "linux":
        assert diagnostic["state"] in ("S", "D", "R")
    journal = capsys.readouterr().err
    assert state["thin_error"] in journal and json.dumps(diagnostic) in journal
    assert "the-key-of-this-place" not in journal + str(state)
    with backup.one_at_a_time(home, wait=0) as (busy, _):
        assert busy is None
    assert backup.run(home, now=T + 60)["last_ok"] == T + 60
    monkeypatch.setattr(backup, "restic", LockedRepository())
    assert backup.cleanup(other, T + 1) == {"pruned": T + 1, "retention": backup.RETENTION}
    recovered = backup.cleanup(home, T + backup.THIN_RETRY)
    assert "thin_failing_since" not in recovered and "thin_diagnostics" not in recovered


def test_timeout_diagnostics_use_only_process_state_and_slice_counters(tmp_path):
    proc, root = tmp_path / "proc", tmp_path / "cgroup"
    (proc / "self").mkdir(parents=True)
    (proc / "self/cgroup").write_text("0::/user.slice/user-123.slice/user@123.service/bipagents_thin.slice/bipagents-backup-thin.service\n")
    child = proc / "123"
    child.mkdir()
    (child / "stat").write_text("123 (private ) name) D 1 2 3\n")
    (child / "wchan").write_text("io_schedule\n")
    (child / "environ").write_text("private password")
    (child / "cmdline").write_text("private args")
    place = root / "user.slice/user-123.slice"
    place.mkdir(parents=True)
    for key in ("memory.current", "memory.high", "memory.max", "memory.swap.current", "memory.events"):
        (place / key).write_text(f"place {key}\n")
    for name in (backup.BACKUP_SLICE, backup.THIN_SLICE):
        folder = place / "user@123.service" / name
        folder.mkdir(parents=True)
        for key in ("memory.current", "memory.high", "memory.events", "memory.pressure", "io.pressure", "cpu.pressure"):
            (folder / key).write_text(f"{name} {key}\n")
    report = backup.thin_diagnostics(123, proc, root)
    assert report["state"] == "D" and report["wchan"] == "io_schedule"
    for name in (backup.BACKUP_SLICE, backup.THIN_SLICE):
        assert len(report[name]) == 6
        assert all(value == f"{name} {key}" for key, value in report[name].items())
    assert len(report["user-123.slice"]) == 5
    assert all(value == f"place {key}" for key, value in report["user-123.slice"].items())
    assert "private" not in str(report)
    assert backup.thin_diagnostics(999, proc, root)["state"] == "unavailable"


def test_slow_forget_leaves_only_the_remaining_service_budget_for_prune(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    backup.write_private(home / backup.STATE, {"last_ok": T, "snapshot": LAST})
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    elapsed = 0
    monkeypatch.setattr(backup, "time", SimpleNamespace(monotonic=lambda: elapsed))
    limits = {}

    def restic(args, env, timeout, **kwargs):
        nonlocal elapsed
        limits[args[0]] = timeout
        if args[0] == "forget":
            elapsed += 590
        return subprocess.CompletedProcess(args, 0, printed(args), "")

    monkeypatch.setattr(backup, "restic", restic)
    assert backup.cleanup(home, T)["pruned"] == T
    assert limits["prune"] == backup.THIN_BUDGET - 590


@pytest.mark.parametrize("operation", ["backup", "cleanup"])
def test_killing_python_leaves_restic_in_charge_until_it_exits(tmp_path, monkeypatch, capsys, operation):
    home, db = a_place(tmp_path)
    other, other_db = a_place(tmp_path / "other")
    server = tmp_path / "backup.lock"
    server.touch()
    server.with_name("backup-thin.lock").touch()
    monkeypatch.setattr(backup, "SERVER_LOCK", server)
    backup.write_private(home / backup.STATE, {"last_ok": T - 60, "snapshot": LAST})
    marker = tmp_path / "child"
    fake = tmp_path / "restic"
    fake.write_text(f"""#!/usr/bin/env python3
import os, signal, sys, time
if sys.argv[1] == {"backup" if operation == "backup" else "forget"!r}:
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    with open({str(marker)!r} + ".tmp", "w") as f:
        f.write(str(os.getpid()))
    os.replace({str(marker)!r} + ".tmp", {str(marker)!r})
    time.sleep(60)
elif sys.argv[1] in ("list", "snapshots"):
    print({{"list": {printed(["list"])!r}, "snapshots": {printed(["snapshots", OLD, LAST])!r}}}[sys.argv[1]])
""")
    fake.chmod(0o700)
    env = dict(os.environ, HOME=str(home), PYTHONPATH=str(Path(backup.__file__).resolve().parents[1]),
               PATH=str(tmp_path) + os.pathsep + os.environ["PATH"])
    task = "backup.run" if operation == "backup" else "backup.cleanup"
    code = (f"from bipinstall import backup; from pathlib import Path; "
            f"backup.SERVER_LOCK = Path({str(server)!r}); {task}(now={T})")
    repo = LockedRepository()
    monkeypatch.setattr(backup, "restic", repo)
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    with subprocess.Popen([sys.executable, "-c", code], env=env) as parent:
        try:
            until = time.monotonic() + 10
            while not marker.exists() and parent.poll() is None and time.monotonic() < until:
                time.sleep(0.02)
            assert marker.exists()
            parent.kill()
            assert parent.wait(timeout=5) == -signal.SIGKILL
            assert not backup.cleanup(home, T + 1)
            blocked = backup.read_json(home / backup.STATE)
            assert blocked["restic_blocked"] and blocked["last_ok"] == T - 60 and blocked["failed_at"] > 0
            assert f"previous {operation}" in blocked["last_error"]
            assert blocked["last_error"] in capsys.readouterr().err
            with pytest.raises(backup.BackupError, match="still holds the repository lock"):
                backup.run(home)
            assert backup.read_json(home / backup.STATE) == blocked
            assert not repo.calls  # even unlock would be unsafe
            assert backup.check(other, now=T, wait=0)["backup"]
            if operation == "cleanup":
                incident = backup.read_json(home / backup.THIN_STATE)
                assert incident["thin_failing_since"] == T and incident["thin_error"] == blocked["last_error"]
                assert "pruned" not in backup.cleanup(other, T)
            else:
                assert backup.cleanup(other, T)["pruned"] == T
        finally:
            if parent.poll() is None:
                parent.kill()
            if marker.exists():
                with contextlib.suppress(ProcessLookupError):
                    os.kill(int(marker.read_text()), signal.SIGKILL)
    with (home / backup.THIN_LOCK).open() as lock:
        assert backup._take(lock.fileno(), time.monotonic() + 5)
    recovered = backup.run(home)
    assert recovered["snapshot"] == LAST and "last_error" not in recovered and "restic_blocked" not in recovered
    assert backup.cleanup(home, T + backup.THIN_RETRY)["pruned"] == T + backup.THIN_RETRY


def test_cleanup_waits_for_the_server_lock_during_a_seat_agent_upgrade(tmp_path, monkeypatch):
    home, db = a_place(tmp_path)
    server = tmp_path / "backup.lock"
    server.touch()
    repo = LockedRepository()
    monkeypatch.setattr(backup, "SERVER_LOCK", server)
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    monkeypatch.setattr(backup, "restic", repo)
    backup.run(home, now=T)
    repo.calls.clear()
    assert backup.cleanup(home, T)["thin_failing_since"] == T
    assert backup.cleanup(home, T + 60)["thin_failing_since"] == T
    assert not repo.calls
    server.with_name("backup-thin.lock").touch()
    assert backup.cleanup(home, T + 120) == {"pruned": T + 120, "retention": backup.RETENTION}


def test_backup_reports_a_stop_that_does_not_release_the_service_lock(tmp_path, monkeypatch, capsys):
    home, db = a_place(tmp_path)
    backup.write_private(home / backup.STATE, {"last_ok": T})
    backup.write_private(home / backup.THIN_STATE, {"thin_started_at": T})
    monkeypatch.setattr(subprocess, "run", lambda *a, **kw: subprocess.CompletedProcess([], 0))
    with backup.repository_access(home, cleaning=True):
        clock = [0]
        monkeypatch.setattr(backup, "time", SimpleNamespace(monotonic=lambda: clock[0], time=lambda: T + 60,
                                                            sleep=lambda seconds: clock.__setitem__(0, clock[0] + seconds)))
        with pytest.raises(backup.BackupError, match="still holds the repository lock"):
            backup.run(home)
    blocked = backup.read_json(home / backup.STATE)
    assert blocked["last_ok"] == T and blocked["failed_at"] == T + 60
    assert blocked["last_error"] in capsys.readouterr().err
    assert backup.read_json(home / backup.THIN_STATE) == {"thin_started_at": T}


RESTIC_RULE = ["--keep-within", "2h", "--keep-within-hourly", "48h", "--keep-within-daily", "20d"]


def at(text):
    """A UTC time of 2026, "10-25 00:30"."""
    return datetime.strptime(f"2026-{text} +0000", "%Y-%m-%d %H:%M %z").timestamp()


def every(minutes, start, end):
    return [at(start) + 60 * minutes * n for n in range(int((at(end) - at(start)) // (60 * minutes)) + 1)]


HISTORIES = {
    "ordinary": every(1440, "10-01 09:07", "11-02 09:07") + every(35, "11-03 20:00", "11-04 12:00"),
    "clock": every(1440, "10-05 22:30", "10-23 22:30") + every(20, "10-24 22:10", "10-25 04:50"),   # 3:00 is 2:00 again
    "one": [at("10-30 10:00")],
}


@pytest.fixture
def paris(monkeypatch):
    monkeypatch.setenv("TZ", "Europe/Paris")
    time.tzset()
    yield
    monkeypatch.undo()
    time.tzset()


@pytest.mark.skipif(not shutil.which("restic"), reason="requires restic")
def test_the_rule_is_restic_s_own_and_foreign_snapshots_are_never_touched(tmp_path, monkeypatch, paris):
    home, db = a_place(tmp_path)
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    env = backup.environment(backup.settings(home), home)

    def restic(*args, zone="Europe/Paris"):
        return subprocess.run(["restic", *args], env={**env, "TZ": zone}, text=True, capture_output=True, check=True).stdout

    def snapshot(name, when, host=backup.HOST, tag="bipagents"):
        (home / name).touch()
        local = datetime.fromtimestamp(when).astimezone()   # with its offset, as restic writes the time it takes itself
        made = restic("backup", "--json", "--quiet", "--host", host, "--tag", tag, "--time", f"{local:%Y-%m-%d %H:%M:%S}",
                      str(home / name), zone=f"Etc/GMT-{local.utcoffset().seconds // 3600}")
        return json.loads(made.splitlines()[-1])["snapshot_id"]

    def rule(*only):
        group, = json.loads(restic("forget", "--dry-run", "--json", "--host", backup.HOST, "--tag", "bipagents",
                                   "--group-by", "host", *only, *RESTIC_RULE))
        return {found["id"] for found in group["remove"] or []}

    restic("init")
    with ThreadPoolExecutor(8) as pool:
        made = {name: dict(zip(pool.map(lambda when: snapshot(name, when), times), times)) for name, times in HISTORIES.items()}
        foreign = set(pool.map(lambda kw: snapshot("foreign", at("09-01 08:00"), **kw), [{"host": "other"}, {"tag": "theirs"}]))
    for name, times in made.items():
        dated = backup._times(list(times), restic("snapshots", "--compact", *times, zone="UTC"))
        assert dated == times
        assert set(backup._outdated(dated, time.time())) == rule("--path", str(home / name)), name
    assert len(rule("--path", str(home / "clock"))) > 10 and not rule("--path", str(home / "one"))
    everything = {name: when for times in made.values() for name, when in times.items()}
    gone, last = rule(), max(everything, key=everything.get)
    backup.write_private(home / backup.STATE, {"last_ok": time.time(), "snapshot": last, "files": 100_000})   # packs of 8
    assert "pruned" in backup.cleanup(home)
    assert set(restic("list", "snapshots").split()) == foreign | set(everything) - gone
    restic("check", "--read-data")


def test_a_doubtful_time_keeps_the_snapshot_and_a_part_of_the_history_lets_nothing_more_go(paris):
    now = at("11-04 12:00")
    assert backup._outdated({}, now) == [] == backup._outdated({"a": now + 60, "b": now + 86400}, now)
    twins = {"old": now - 9 * 86400, "a": now - 5 * 86400, "b": now - 5 * 86400, "c": now - 5 * 86400 - 60, "new": now}
    assert backup._outdated(twins, now) == ["c"]   # which of a and b is the later one isn't known
    assert backup._outdated({**twins, "ahead": now + 40 * 86400}, now) == ["c"]   # a clock that ran ahead
    draw = random.Random(5)
    for _ in range(100):
        times = {str(n): now - draw.choice((3, 72, 700)) * 3600 * draw.random() for n in range(150)}
        gone = set(backup._outdated(times, now))
        part = dict(draw.sample(sorted(times.items()), draw.randrange(1, 150)))
        assert set(backup._outdated(part, now)) <= gone and max(times, key=times.get) not in gone


def late_place(tmp_path, monkeypatch, count, **state):
    """A paired place with `count` snapshots 5 minutes apart up to T, and a restic that holds them."""
    home, db = a_place(tmp_path)
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    history = {f"{n:064x}"[::-1]: T - 300 * n for n in range(count)}
    backup.write_private(home / backup.STATE, {"last_ok": T, "snapshot": next(iter(history)), **state})
    calls = []

    def restic(args, env, timeout, **kwargs):
        calls.append(args)
        said = printed(args, history)
        for name in args if args[0] == "forget" else ():
            history.pop(name, None)
        return subprocess.CompletedProcess(args, 0, said, "")

    return home, history, calls, restic


@pytest.mark.parametrize("broken", [
    lambda args, said: (1, said) if args[0] == "list" else None,
    lambda args, said: (0, "") if args[0] == "list" else None,
    lambda args, said: (0, said.replace("0" * 64, "")) if args[0] == "list" else None,           # without the last backup
    lambda args, said: (0, said + "warning: cut\n") if args[0] == "list" else None,
    lambda args, said: (1, said) if args[0] == "snapshots" and "9" + "0" * 63 in args else None,
    lambda args, said: (0, "\n".join(said.splitlines()[:-3])) if args[0] == "snapshots" else None,   # one unreadable
    lambda args, said: (0, said.replace("2026-", "26-", 1)) if args[0] == "snapshots" else None,
    lambda args, said: (0, said + said) if args[0] == "snapshots" else None,
    lambda args, said: (0, said.replace("place       bipagents", "bipagents   place")) if args[0] == "snapshots" else None,
])
def test_nothing_is_removed_unless_every_snapshot_is_listed_and_dated(tmp_path, monkeypatch, broken):
    home, history, calls, restic = late_place(tmp_path, monkeypatch, 120)

    def doubtful(args, env, **kwargs):
        done = restic(args, env, **kwargs)
        done.returncode, done.stdout = broken(args, done.stdout) or (0, done.stdout)
        return done

    monkeypatch.setattr(backup, "restic", doubtful)
    state = backup.cleanup(home, T)
    assert not {"forget", "prune"} & {args[0] for args in calls} and len(history) == 120
    assert state["thin_error"].startswith(("list: ", "snapshots: ")) and state["thin_failed_at"] == T


def test_the_last_backup_never_leaves_even_dated_before_others_by_a_clock_gone_back(tmp_path, monkeypatch):
    home, history, calls, restic = late_place(tmp_path, monkeypatch, 120)
    last = sorted(history, key=history.get)[60]
    assert last in backup._outdated(history, T)
    backup.write_private(home / backup.STATE, {"last_ok": T, "snapshot": last})
    monkeypatch.setattr(backup, "restic", restic)
    assert backup.cleanup(home, T)["pruned"] == T
    assert last in history and len(history) < 60


def test_a_late_place_catches_up_by_packs_over_passes(tmp_path, monkeypatch):
    home, history, calls, restic = late_place(tmp_path, monkeypatch, 2300)
    clock, slow = [0], {"snapshots": 60, "forget": 60}
    last = next(iter(history))

    def paced(args, env, timeout, **kwargs):
        clock[0] += slow.get(args[0], 1)
        return restic(args, env, timeout, **kwargs)

    monkeypatch.setattr(backup, "restic", paced)
    monkeypatch.setattr(backup, "time", SimpleNamespace(monotonic=lambda: clock[0]))
    now, left = T, []
    while "pruned" not in (state := backup.cleanup(home, now)):
        left.append(len(history))
        assert state["thin_failing_since"] == T and "thin_failed_at" not in state
        assert backup.thin_due(state, now + 1)   # at the timer's next look, not in six hours
        now += 420
    assert left == sorted(left, reverse=True) and 1 <= len(left) <= 9 and state == {"pruned": now, "retention": backup.RETENTION}
    assert last in history and len(history) == 2300 - len(backup._outdated({f"{n:064x}"[::-1]: T - 300 * n for n in range(2300)}, T))
    assert max(len(args) for args in calls) == 3 + backup.THIN_PACK and [args[0] for args in calls].count("prune") == 1


def test_a_pack_removed_stays_removed_and_a_prune_that_fails_again_waits(tmp_path, monkeypatch):
    home, history, calls, restic = late_place(tmp_path, monkeypatch, 200, files=100_000)   # packs of 8
    refused = ["forget", "prune", "prune"]

    def failing(args, env, timeout, **kwargs):
        if refused and args[0] == refused[0] and (args[0] == "prune" or len(history) < 150):
            refused.pop(0)
            return subprocess.CompletedProcess(args, 1, "", "refused")
        return restic(args, env, timeout, **kwargs)

    monkeypatch.setattr(backup, "restic", failing)
    state = backup.cleanup(home, T)
    assert len(history) == 144 and state["thin_error"] == "forget: exit 1: refused" and backup.thin_due(state, T + 1)
    state = backup.cleanup(home, T + 420)
    assert len(history) < 60 and state["thin_error"] == "prune: exit 1: refused" and backup.thin_due(state, T + 421)
    history.update({f"ff{n:02x}" + "0" * 60: T - 7260 - 300 * n for n in range(30)})
    before = len(history)
    state = backup.cleanup(home, T + 840)
    assert 8 < before - len(history) < 50   # packs went, too few for a quick resume
    assert not refused and not backup.thin_due(state, T + 841) and state["thin_failing_since"] == T
    assert all(len(args) <= 3 + 8 for args in calls)
