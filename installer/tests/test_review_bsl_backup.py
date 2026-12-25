"""Review 02/12 of backup-stale-lock 44a10a72d: minor m2 (red on 44a10a72d, not blocking)."""
import json
import subprocess

from bipinstall import backup
from test_backup import LAST, T, a_place, printed


def test_review_m2_a_prune_past_its_timeout_keeps_the_backup_that_worked_and_says_why(tmp_path, monkeypatch):
    """m2: `restic()` raises subprocess.TimeoutExpired past its timeout (3600 s for the prune; bounded by GOMEMLIMIT
    it runs ~4x slower). Nothing catches it: run() writes no state, so the backup that just worked is not recorded
    (last_ok, told to the guichet: its 3-hour alert), no thin_failed_at, and the prune comes back at every backup."""
    home, _ = a_place(tmp_path)
    monkeypatch.setenv("HOME", str(home))
    backup.configure(str(tmp_path / "repo"), "token-of-this-place")
    (home / ".config" / "bipagents" / "setup.json").unlink()
    monkeypatch.setattr(backup, "room_mb", lambda: None)

    def restic(args, env, timeout=3600, **kwargs):
        if args[0] == "prune":
            raise subprocess.TimeoutExpired(["restic", *args], timeout)
        if args[0] == "backup":
            out = json.dumps({"message_type": "summary", "snapshot_id": LAST, "total_files_processed": 3,
                              "total_bytes_processed": 10, "data_added": 1})
            return subprocess.CompletedProcess(args, 0, out, "")
        return subprocess.CompletedProcess(args, 0, printed(args), "")
    monkeypatch.setattr(backup, "restic", restic)
    backup.run(home, now=T)
    cleanup = backup.cleanup(home, T)
    state = backup.read_json(home / backup.STATE)
    assert state.get("last_ok") == T and state.get("snapshot") == LAST, state
    assert cleanup.get("thin_failed_at") == T and "prune" in cleanup.get("thin_error", ""), cleanup
