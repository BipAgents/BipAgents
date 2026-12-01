"""« J'ai déjà Hermes » on Linux, test of 1/12 (passation-pro/briefs/test-hermes-existant-linux.md): BipAgents'
fixes in the person's own Hermes code, after Hermes updated itself (B1)."""
import json
import subprocess
from pathlib import Path

import pytest

from bipinstall import existing, hermes, update


def git(checkout: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(checkout), *args], check=True, capture_output=True, text=True).stdout


@pytest.fixture
def account(tmp_path, monkeypatch):
    """A person's Hermes v0.23.1 (a git checkout) with two BipAgents fixes on it, put on by the installer: 0001 adds
    a file and calls it from run.py, 0030 changes tools/local.py (v0.23.5 took 0030 in as it was)."""
    home = tmp_path / "account"
    checkout = home / ".hermes" / "hermes-agent"
    (checkout / "tools").mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("HERMES_HOME", str(home / ".hermes"))
    monkeypatch.setenv("HERMES_INSTALL_DIR", str(checkout))
    lines = "".join(f"line {i}\n" for i in range(1, 30))
    (checkout / "run.py").write_text("import os\n" + lines + "def main():\n    return 1\n")
    (checkout / "tools" / "local.py").write_text(lines + "ENV = ['PATH']\n" + lines)
    git(checkout, "init", "-q")
    git(checkout, "add", ".")
    git(checkout, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "v0.23.1")
    patches = tmp_path / "BipAgents" / "hermes" / "patches"
    patches.mkdir(parents=True)
    (checkout / "agent").mkdir()
    (checkout / "agent" / "closed_tools.py").write_text("CLOSED = ('terminal',)\n")
    (checkout / "run.py").write_text("import os\nfrom agent.closed_tools import CLOSED\n" + lines
                                     + "def main():\n    return 1\n")
    git(checkout, "add", "-N", "agent/closed_tools.py")
    (patches / "0001-closed-tools.patch").write_text(git(checkout, "diff"))
    git(checkout, "reset", "-q")
    git(checkout, "checkout", "--", ".")
    (checkout / "agent" / "closed_tools.py").unlink()
    (checkout / "agent").rmdir()
    (checkout / "tools" / "local.py").write_text(lines + "ENV = ['PATH', 'DISPLAY']\n" + lines)
    (patches / "0030-sandbox-env.patch").write_text(git(checkout, "diff"))
    git(checkout, "checkout", "--", ".")
    monkeypatch.setattr(update, "PATCHES", patches)
    applied: list = []
    assert hermes.apply_patches(hermes.Runner(), patches, applied=applied) == []
    record = home / ".config" / "bipagents" / existing.RECORD
    runner = hermes.Runner()
    monkeypatch.setattr(runner, "run", lambda args, **kw: runner.log.append(" ".join(args)) or "")
    existing.apply_changes(runner, [], record, "service", applied)
    return checkout, patches, record


def hermes_updates_itself(checkout: Path, patches: Path) -> None:
    """What `hermes update` did on 1/12 (vm15): our changes put aside (the file we added, untracked and in no way of
    the update, stays), v0.23.5 checked out (0030 in it as it was, run.py changed where 0001 changes it), and the
    changes put aside clash: not put back."""
    git(checkout, "stash", "push", "-q")
    git(checkout, "apply", str(patches / "0030-sandbox-env.patch"))
    run = (checkout / "run.py").read_text().replace("import os\n", "import os, sys\n")
    (checkout / "run.py").write_text(run)
    git(checkout, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qam", "v0.23.5")


def changed_code(checkout: Path) -> str:
    return git(checkout, "status", "--porcelain", "--untracked-files=all")


def uninstall(record: Path, monkeypatch) -> list:
    from bipinstall.uninstall import uninstall as run_uninstall
    (record.parent / "bridge.toml").write_text('bridge_key = "x"\nport = 9203\n')
    runner = hermes.Runner()
    real = runner.run
    # git for real (Hermes' code), the rest (systemctl, hermes config) only written down
    monkeypatch.setattr(runner, "run", lambda args, **kw: real(args, **kw) if args[0] == "git"
                        else runner.log.append(" ".join(args)) or "")
    return run_uninstall(runner, everything=False, home=Path.home(), system="linux", tailscale=None)


def test_uninstall_takes_the_fixes_off_hermes_as_they_went_on(account, monkeypatch):
    checkout, _, record = account
    assert "agent/closed_tools.py" in changed_code(checkout) and "tools/local.py" in changed_code(checkout)
    assert uninstall(record, monkeypatch) == []
    assert changed_code(checkout) == ""   # Hermes' own code, nothing else


def test_after_hermes_updated_itself_uninstall_deletes_none_of_its_code(account, monkeypatch):
    """B1: v0.23.5 has 0030 in its own code; its reverse « applies », and the uninstall of 1/12 took those lines out
    of Hermes. Only what is ours, still as we put it, comes out: the file 0001 added, left over by the update."""
    checkout, patches, record = account
    hermes_updates_itself(checkout, patches)
    left = (checkout / "agent" / "closed_tools.py")
    assert left.exists() and "?? agent/closed_tools.py" in changed_code(checkout)
    notes = uninstall(record, monkeypatch)
    assert changed_code(checkout) == ""   # nothing of Hermes' code changed, our leftover gone
    assert "DISPLAY" in (checkout / "tools" / "local.py").read_text()
    assert not (checkout / "agent").exists()
    assert len(notes) == 1 and "Hermes was updated" in notes[0] and "1 file(s) they had added" in notes[0]


def test_code_changed_since_is_left_as_it_is_and_said(account, monkeypatch):
    """Not as we left it (the person changed a line our fix changed): nothing of Hermes' code is touched, and the
    person is told which files differ."""
    checkout, _, record = account
    local = checkout / "tools" / "local.py"
    local.write_text(local.read_text().replace("'DISPLAY'", "'DISPLAY', 'LANG'"))
    before = {p: (checkout / p).read_bytes() for p in ("run.py", "tools/local.py", "agent/closed_tools.py")}
    notes = uninstall(record, monkeypatch)
    assert {p: (checkout / p).read_bytes() for p in before} == before
    assert len(notes) == 1 and "left it as it is" in notes[0] and "tools/local.py" in notes[0]


def test_a_patch_file_changed_by_a_later_bipagents_still_comes_off(account, monkeypatch):
    """What went on comes off: the copies kept at install, not the patch files a BipAgents update may have changed."""
    checkout, patches, record = account
    patch = patches / "0030-sandbox-env.patch"
    patch.write_text(patch.read_text().replace("'DISPLAY'", "'DISPLAY', 'XAUTHORITY'"))
    assert uninstall(record, monkeypatch) == []
    assert changed_code(checkout) == ""


def test_a_fix_hermes_took_in_is_not_counted_as_ours(account):
    """`bipagents hermes-update` takes our fixes off before Hermes' update: never one Hermes' code has as its own."""
    checkout, patches, _ = account
    hermes_updates_itself(checkout, patches)
    assert [p.name for p in update.applied_now()] == []


def test_after_hermes_updated_itself_the_leftovers_go_and_the_fixes_are_offered_again(account):
    """`bipagents update` / `hermes-update`: the install isn't left half-way (files of ours with nothing calling
    them, fixes counted as on that aren't); the fixes are offered again by `hermes-update --fixes-only`."""
    checkout, patches, record = account
    assert existing.settle_fixes(hermes.Runner(), record) is None   # all on, as they went on: nothing to settle
    hermes_updates_itself(checkout, patches)
    said = existing.settle_fixes(hermes.Runner(), record)
    assert said and "bipagents hermes-update --fixes-only" in said
    assert changed_code(checkout) == "" and json.loads(record.read_text())["patched"] == []
    assert [p.name for p in update.new_fixes(update.recorded_patches(), [], [], include_declined=False)] == \
        ["0001-closed-tools.patch", "0030-sandbox-env.patch"]
    assert existing.settle_fixes(hermes.Runner(), record) is None
