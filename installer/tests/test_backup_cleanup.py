"""Backups and cleanup take turns, even when restic holds an exclusive lock."""
import contextlib
import fcntl
import json
import os
import signal
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace

import pytest

from bipinstall import backup
from test_backup import LockedRepository, T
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
    assert commands[-2] == ["forget", "--quiet", "--host", "place", "--group-by", "host", *backup.KEEP]
    assert commands[-1] == ["prune", "--quiet", "--max-unused", "0"]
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
    import shutil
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
    print('{{"message_type":"summary","snapshot_id":"saved"}}')
""")
    fake.chmod(0o700)
    assert backup.check(home, now=T)["snapshot"] == "saved"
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
        assert backup.check(other, now=T, wait=0)["snapshot"] == "saved"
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
    backup.write_private(home / backup.STATE, {"last_ok": T})
    monkeypatch.setattr(backup, "room_mb", lambda: None)
    elapsed = 0
    monkeypatch.setattr(backup, "time", SimpleNamespace(monotonic=lambda: elapsed))
    limits = {}

    def restic(args, env, timeout, **kwargs):
        nonlocal elapsed
        limits[args[0]] = timeout
        if args[0] == "forget":
            elapsed += 590
        return subprocess.CompletedProcess(args, 0, "", "")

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
    backup.write_private(home / backup.STATE, {"last_ok": T - 60})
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
    assert recovered["snapshot"] == "s2" and "last_error" not in recovered and "restic_blocked" not in recovered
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
