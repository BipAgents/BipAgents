"""Hermes updated with BipAgents (hermes_auto.py, Alex 08/12): the setting, the installer's question, the migration of
installs made before, and what `bipagents update` (the nightly `--auto` one too) decides: update Hermes to the pinned
version, leave it, or skip a Hermes it can't update safely with one note (fictional checkouts only)."""
import json
import subprocess
from pathlib import Path
from types import SimpleNamespace

import pytest

from bipinstall import hermes, hermes_auto, migrations, to_bipagents as tb, update


def git(folder, *args):
    return subprocess.run(["git", "-C", str(folder), *args], check=True, capture_output=True, text=True).stdout.strip()


def commit(folder, name, text):
    (folder / name).write_text(text)
    git(folder, "add", ".")
    git(folder, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", name)
    return git(folder, "rev-parse", "HEAD")


class Runner:
    def __init__(self, dry=False):
        self.dry, self.env, self.log = dry, {}, []

    def run(self, args, **kw):
        self.log.append(args if isinstance(args, str) else " ".join(str(a) for a in args))
        return ""


@pytest.fixture
def home(tmp_path, monkeypatch):
    home = tmp_path / "home"
    (home / ".config" / "bipagents").mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setattr(Path, "home", classmethod(lambda cls: home))
    monkeypatch.setenv("HERMES_HOME", str(home / ".hermes"))
    monkeypatch.delenv("HERMES_INSTALL_DIR", raising=False)
    return home


# -- the setting -------------------------------------------------------------------------------------------------------

def test_on_by_default_and_changed_by_the_command(home, capsys):
    assert hermes_auto.enabled() and not hermes_auto.is_set()
    assert hermes_auto.main(["off"]) == 0
    assert not hermes_auto.enabled() and hermes_auto.is_set()
    assert json.loads((home / hermes_auto.SETTINGS).read_text()) == {"hermes_auto_update": False}
    assert "bipagents hermes-auto-update on" in capsys.readouterr().out
    assert hermes_auto.main(["on"]) == 0 and hermes_auto.enabled()
    assert "bipagents hermes-auto-update off" in capsys.readouterr().out
    assert hermes_auto.main([]) == 0 and hermes_auto.enabled()   # only says


def test_the_command_is_reached_from_bipagents(home):
    from bipinstall import __main__ as cli
    assert cli.main(["hermes-auto-update", "off"]) == 0
    assert not hermes_auto.enabled()


def test_a_dry_run_writes_nothing(home):
    runner = Runner(dry=True)
    hermes_auto.choose(False, runner)
    assert hermes_auto.enabled() and runner.log == [f"write {home / hermes_auto.SETTINGS}"]


# -- the installer's question ------------------------------------------------------------------------------------------

def test_the_question_says_yes_by_default_and_with_no_one_to_ask():
    from bipinstall.__main__ import yes
    asked = []

    def ask(question, default=""):
        asked.append((question, default))
        return default
    assert hermes_auto.ask_at_install(ask, yes, interactive=True)
    assert asked == [(hermes_auto.QUESTION, "y")]
    assert "Hermes" in asked[0][0] and "(y/n)" in asked[0][0]
    assert not hermes_auto.ask_at_install(lambda q, d="": "n", yes, interactive=True)
    assert hermes_auto.ask_at_install(lambda q, d="": pytest.fail("asked"), yes, interactive=False)


def test_the_installer_flag_says_no_without_asking(monkeypatch):
    from bipinstall import __main__ as cli
    monkeypatch.setattr(cli, "ask", lambda q, d="": pytest.fail("asked"))
    assert cli.hermes_follows(SimpleNamespace(no_hermes_auto_update=True)) is False
    monkeypatch.setattr(cli.sys.stdin, "isatty", lambda: False)
    assert cli.hermes_follows(SimpleNamespace(no_hermes_auto_update=False)) is True
    monkeypatch.setattr(cli.sys.stdin, "isatty", lambda: True)
    monkeypatch.setattr(cli, "ask", lambda q, d="": "n")
    assert cli.hermes_follows(SimpleNamespace(no_hermes_auto_update=False)) is False


# -- installs made before ----------------------------------------------------------------------------------------------

def test_the_migration_turns_it_on_and_says_how_to_turn_it_off(home):
    said = hermes_auto.migrate(Runner(), home)
    assert hermes_auto.enabled() and hermes_auto.is_set()
    assert "bipagents hermes-auto-update off" in said
    assert "Automatic Hermes updates" in said and "is now updated" not in said


def test_the_migration_keeps_a_choice_already_made(home):
    hermes_auto.choose(False)
    hermes_auto.migrate(Runner(), home)
    assert not hermes_auto.enabled()


def test_the_migration_is_listed_and_applies_over_the_persons_own_hermes_too(home, tmp_path, monkeypatch):
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    others = [mid for mid, _ in migrations.MIGRATIONS if mid != migrations.HERMES_AUTO_UPDATE]
    (tmp_path / "migrations.json").write_text(json.dumps({"done": others}))
    said = migrations.run(Runner(), home, own_hermes=False)
    assert any("hermes-auto-update off" in line for line in said)
    assert hermes_auto.enabled() and hermes_auto.is_set()
    assert migrations.HERMES_AUTO_UPDATE in migrations.done()


# -- what an update decides --------------------------------------------------------------------------------------------

@pytest.fixture
def checkout(home, tmp_path, monkeypatch):
    """A Hermes checkout with an old commit and BipAgents' pinned one after it; no fixes (an empty patches folder)."""
    folder = home / ".hermes" / "hermes-agent"
    folder.mkdir(parents=True)
    git(folder, "init", "-q")
    old = commit(folder, "hermes_cli.py", "VERSION = 'old'\n")
    target = commit(folder, "hermes_cli.py", "VERSION = 'pinned'\n")
    git(folder, "checkout", "-q", old)
    patches = tmp_path / "patches"
    patches.mkdir()
    (patches / "BASE").write_text(f"{target} v0.23.1\n")
    monkeypatch.setattr(hermes, "HERMES_COMMIT", target[:10])
    monkeypatch.setattr(hermes_auto, "PATCHES", patches)
    monkeypatch.setattr(update, "PATCHES", patches)
    units = home / ".config" / "systemd" / "user"
    units.mkdir(parents=True)
    (units / "bipagents-hermes.service").write_text("[Service]\nExecStart=hermes gateway run\n")
    runs = []
    monkeypatch.setattr(tb, "run", lambda *a, **k: runs.append((a, k)) or 0)
    monkeypatch.setattr(tb, "gateway_services", lambda *a: [("systemd", "bipagents-hermes")])
    monkeypatch.setattr(tb, "active_units", lambda units, runner: list(units))   # the gateway's service runs
    (home / "bridge.toml").write_text('[agents.vie]\ndisplay_name = "Vie"\nhermes_url = "http://127.0.0.1:8642"\n')
    return SimpleNamespace(folder=folder, old=old, target=target, runs=runs, config=home / "bridge.toml")


def test_behind_the_pin_it_is_updated_through_to_bipagents(checkout, capsys):
    assert hermes_auto.follow(checkout.config, Runner()) is True
    (args, kwargs), = checkout.runs
    assert args[0].yes is True and args[0].auto is True and args[1] == checkout.config and [a["id"] for a in args[2]] == ["vie"]
    assert kwargs["plan_made"].target == checkout.target and kwargs["plan_made"].relation == "behind"
    assert kwargs["plan_made"].gateway == "service"   # the installer's bipagents-hermes, not a gateway run by hand
    out = capsys.readouterr().out
    assert "Updating Hermes" in out and "move" not in out.lower()


def backup_folder(home, stamp, step, **more):
    folder = home / tb.MOVES / stamp
    folder.mkdir(parents=True)
    (folder / tb.JOURNAL).write_text(json.dumps({"step": step, **more}))
    (folder / "hermes-data.tar.gz").write_bytes(b"x" * 1000)
    return folder


def test_only_the_last_finished_update_s_backup_stays(home):
    """Review 08/12 (3): rolled-back updates and backups cut before anything changed don't pile up either; an update
    cut half-way, or a roll back that couldn't put everything back, keeps its way back."""
    backup_folder(home, "20261101-043000", "done")
    backup_folder(home, "20261102-043000", "rolled-back")
    backup_folder(home, "20261103-043000", "backup")
    backup_folder(home, "20261104-043000", "rolled-back", rollback_failed=["/h/.hermes/hermes-agent"])
    backup_folder(home, "20261105-043000", "moving")
    backup_folder(home, "20261208-043000", "done")
    backup_folder(home, "20261209-043000", "rolled-back")
    (home / tb.MOVES / "notes").mkdir()   # not a backup: left
    assert hermes_auto.drop_older_backups() >= 4000
    assert sorted(p.name for p in (home / tb.MOVES).iterdir()) == [
        "20261104-043000", "20261105-043000", "20261208-043000", "notes"]


def test_a_failed_update_is_not_tried_again_each_night(checkout, monkeypatch, capsys):
    """Review 08/12 (3): a target that rolled back is remembered and skipped until BASE changes or the person runs
    the update by hand."""
    monkeypatch.setattr(tb, "run", lambda *a, **k: 1)   # rolled back by itself
    assert hermes_auto.follow(checkout.config, Runner()) is False
    assert hermes_auto.failed_target() == checkout.target
    tries = []
    monkeypatch.setattr(tb, "run", lambda *a, **k: tries.append(a) or 0)
    capsys.readouterr()
    assert hermes_auto.follow(checkout.config, Runner()) is False and not tries
    assert "bipagents hermes-update --to-bipagents" in capsys.readouterr().out
    hermes_auto.forget_failed()   # what a run by hand does (to_bipagents.run without auto)
    assert hermes_auto.follow(checkout.config, Runner()) is True and tries


@pytest.fixture
def legacy_failure(home, checkout, monkeypatch):
    # 1.2.1 wrote just the target hash, even for the old YAML formatting false positive.
    monkeypatch.setattr(hermes_auto, "HERMES_0236", checkout.target, raising=False)
    path = home / hermes_auto.SETTINGS
    path.write_text(json.dumps({"failed_target": checkout.target, "keep": 42}))
    return path


def test_legacy_retry_after_122_only_on_an_actual_attempt(checkout, legacy_failure, monkeypatch):
    old = legacy_failure.read_bytes()
    hermes_auto.follow(checkout.config, Runner(dry=True))
    assert legacy_failure.read_bytes() == old and not checkout.runs
    with monkeypatch.context() as m:
        m.setattr(tb, "blockers", lambda p: ["not enough space"])
        assert hermes_auto.follow(checkout.config, Runner()) is False
    assert legacy_failure.read_bytes() == old and not checkout.runs
    assert hermes_auto.follow(checkout.config, Runner()) is True
    assert len(checkout.runs) == 1
    assert json.loads(legacy_failure.read_text()) == {"keep": 42, "retried_after_122": True}


def test_legacy_retry_after_122_rolls_back_once(checkout, legacy_failure, monkeypatch):
    def fail(args, *a, **kw):
        assert json.loads(legacy_failure.read_text())["retried_after_122"] is True
        checkout.runs.append(args)
        args.failed_reason = "settings_changed"
        return 1

    monkeypatch.setattr(tb, "run", fail)
    assert hermes_auto.follow(checkout.config, Runner()) is False
    assert len(checkout.runs) == 1
    assert json.loads(legacy_failure.read_text()) == {"keep": 42, "retried_after_122": True,
                                                     "failed_target": checkout.target, "failed_reason": "settings_changed"}
    assert hermes_auto.follow(checkout.config, Runner()) is False and len(checkout.runs) == 1
    hermes_auto.forget_failed()
    assert json.loads(legacy_failure.read_text()) == {"keep": 42, "retried_after_122": True}


@pytest.mark.parametrize("case", ["other-pin", "reason", "retried", "off"])
def test_legacy_retry_after_122_keeps_other_blocks(checkout, legacy_failure, monkeypatch, case):
    if case == "other-pin":
        monkeypatch.setattr(hermes_auto, "HERMES_0236", "a" * 40)
    elif case == "reason":
        legacy_failure.write_text(json.dumps({"failed_target": checkout.target, "failed_reason": "install"}))
    elif case == "retried":
        legacy_failure.write_text(json.dumps({"failed_target": checkout.target, "retried_after_122": True}))
    else:
        hermes_auto.choose(False)
    old = legacy_failure.read_bytes()
    hermes_auto.follow(checkout.config, Runner())
    assert legacy_failure.read_bytes() == old and not checkout.runs


def test_a_run_by_hand_forgets_the_failed_target(home, monkeypatch):
    hermes_auto.remember_failed("a" * 40)
    monkeypatch.setattr(tb, "_run", lambda *a, **k: 0)
    assert tb.run(SimpleNamespace(yes=True), None, [], [], Path("/r"), None, None) == 0
    assert hermes_auto.failed_target() == ""
    hermes_auto.remember_failed("a" * 40)
    assert tb.run(SimpleNamespace(yes=True, auto=True), None, [], [], Path("/r"), None, None) == 0
    assert hermes_auto.failed_target() == "a" * 40


def test_a_new_pin_is_tried_even_after_a_failed_one(checkout):
    hermes_auto.remember_failed("b" * 40)
    assert hermes_auto.follow(checkout.config, Runner()) is True


def test_on_the_pin_nothing_happens(checkout):
    git(checkout.folder, "checkout", "-q", checkout.target)
    assert hermes_auto.follow(checkout.config, Runner()) is None and not checkout.runs


def test_turned_off_nothing_happens(checkout):
    hermes_auto.choose(False)
    assert hermes_auto.follow(checkout.config, Runner()) is None and not checkout.runs


def test_a_dry_run_only_says(checkout, capsys):
    assert hermes_auto.follow(checkout.config, Runner(dry=True)) is None and not checkout.runs
    assert "Would update Hermes" in capsys.readouterr().out


@pytest.mark.parametrize("change, words", [
    ("fork", "isn't on the line of BipAgents' version"),
    ("local", "changes that aren't BipAgents' fixes"),
    ("ahead", "newer than BipAgents' version"),
])
def test_a_hermes_it_cannot_update_safely_is_left_with_one_note(checkout, capsys, change, words):
    if change == "fork":
        commit(checkout.folder, "simplex.py", "# their own commit\n")
    elif change == "local":
        (checkout.folder / "hermes_cli.py").write_text("VERSION = 'old'  # edited by hand\n")
    else:
        git(checkout.folder, "checkout", "-q", checkout.target)
        commit(checkout.folder, "newer.py", "x\n")
    before = git(checkout.folder, "rev-parse", "HEAD")
    assert hermes_auto.follow(checkout.config, Runner()) is False
    assert not checkout.runs
    notes = [line for line in capsys.readouterr().out.splitlines() if line.strip()]
    assert len(notes) == 1 and words in notes[0]
    if change != "ahead":
        assert "bipagents hermes-auto-update off" in notes[0]
    assert git(checkout.folder, "rev-parse", "HEAD") == before   # never touched
    if change == "local":
        assert "edited by hand" in (checkout.folder / "hermes_cli.py").read_text()


def test_a_gateway_run_by_hand_is_left_with_one_note(checkout, monkeypatch, capsys):
    """Review 08/12 (7): its unit file is there but stopped, the gateway started by hand: not a service."""
    monkeypatch.setattr(tb, "active_units", lambda units, runner: [])
    pgrep = lambda args, **kw: subprocess.CompletedProcess(args, 0, "4242\n", "")
    assert hermes_auto.gateway(run=pgrep) == "manual"
    monkeypatch.setattr(hermes_auto, "gateway", lambda: "manual")
    assert hermes_auto.follow(checkout.config, Runner()) is False and not checkout.runs
    assert "runs by hand" in capsys.readouterr().out


def test_the_gateway_is_a_service_only_when_its_unit_runs(home, monkeypatch):
    nothing = lambda args, **kw: subprocess.CompletedProcess(args, 1, "", "")
    monkeypatch.setattr(tb, "active_units", lambda units, runner: [])
    assert hermes_auto.gateway(run=nothing) == "stopped"
    monkeypatch.setattr(tb, "active_units", lambda units, runner: [("systemd", "bipagents-hermes")])
    assert hermes_auto.gateway(run=nothing) == "service"


# -- review 08/12 --------------------------------------------------------------------------------------------------

def own_record(home, **more):
    (home / ".config" / "bipagents" / "existing-hermes.json").write_text(
        json.dumps({"preexisting": True, "patched": [], **more}))


def test_a_persons_edit_in_a_file_a_fix_touches_is_never_stashed_at_night(checkout, monkeypatch, capsys):
    """(1, blocker) A tweak of the person's own to gateway/run.py, a file a BipAgents fix touches: the plan counts
    it as an older fix (« older »), which a manual --to-bipagents shows and asks about, then parks. Unattended, it is
    left with one note."""
    own_record(Path.home())
    (checkout.folder / "gateway").mkdir()
    commit(checkout.folder, "gateway/run.py", "x = 1\n")
    git(checkout.folder, "checkout", "-q", "-B", "line")   # the pin stays ahead of it
    target = commit(checkout.folder, "pinned.py", "pinned\n")
    git(checkout.folder, "checkout", "-q", "HEAD~1")
    (hermes_auto.PATCHES / "BASE").write_text(f"{target} v0.23.1\n")
    monkeypatch.setattr(hermes, "HERMES_COMMIT", target[:10])
    (checkout.folder / "gateway" / "run.py").write_text("x = 2  # my tweak\n")
    monkeypatch.setattr(tb, "EARLIER_FIX_FILES", frozenset({"gateway/run.py"}))
    assert hermes_auto.follow(checkout.config, Runner()) is False and not checkout.runs
    notes = [line for line in capsys.readouterr().out.splitlines() if line.strip()]
    assert len(notes) == 1 and "gateway/run.py" in notes[0]
    assert "my tweak" in (checkout.folder / "gateway" / "run.py").read_text()
    assert git(checkout.folder, "stash", "list") == ""


def test_an_update_going_on_is_never_raced(checkout, capsys):
    """(2) One update of Hermes at a time: the nightly one leaves Hermes when another holds the lock (and doesn't
    prune its backup)."""
    import fcntl
    import os
    folder = backup_folder(Path.home(), "20261208-043000", "moving")
    lock = Path.home() / tb.MOVES / tb.LOCK
    fd = os.open(lock, os.O_RDWR | os.O_CREAT)
    other = subprocess.Popen(["python3", "-c", f"import fcntl,os,time; fd=os.open({str(lock)!r}, os.O_RDWR); "
                              "fcntl.flock(fd, fcntl.LOCK_EX); print('held', flush=True); time.sleep(30)"],
                             stdout=subprocess.PIPE, text=True)
    try:
        assert other.stdout.readline().strip() == "held"
        assert hermes_auto.follow(checkout.config, Runner()) is False and not checkout.runs
        assert "Another update of Hermes is going on" in capsys.readouterr().out
        assert folder.exists()
        with pytest.raises(tb.Busy):
            with tb.move_lock():
                pass
    finally:
        other.kill()
        other.wait()
        os.close(fd)
    with tb.move_lock():
        with tb.move_lock():   # the same process again: no wait
            pass


def test_a_manual_update_and_an_undo_say_so_when_another_runs(home, monkeypatch, capsys):
    monkeypatch.setattr(tb, "move_lock", lambda home=None: (_ for _ in ()).throw(tb.Busy("x")))
    assert tb.run(SimpleNamespace(yes=True), None, [], [], Path("/r"), None, None) == 1
    assert tb.undo(SimpleNamespace(yes=True), [], None) == 1
    assert capsys.readouterr().out.count("Another update of Hermes is going on") == 2


def test_undo_turns_these_updates_off(home, monkeypatch, capsys):
    """(4) Undone by hand, Hermes would be updated again the next night: the setting goes off, with how to resume."""
    folder = backup_folder(home, "20261208-043000", "done", plan={"current": "a" * 40})
    monkeypatch.setattr(tb, "roll_back", lambda folder, runner, check: True)

    class Drain:
        def until_quiet(self, what):
            return "quiet"

        def done(self):
            pass
    assert tb.undo(SimpleNamespace(yes=True), [], None, drain_module=Drain()) == 0
    assert not hermes_auto.enabled()
    assert "bipagents hermes-auto-update on" in capsys.readouterr().out
    assert folder.exists()


def test_refused_fixes_are_respected(checkout, capsys):
    """(5) The person said no to BipAgents' fixes: the migration writes the setting off, the update leaves Hermes
    with one note; turned on by hand, it goes (all fixes, said so)."""
    own_record(Path.home(), declined=["0005-x.patch"])
    said = hermes_auto.migrate(Runner(), Path.home())
    assert not hermes_auto.enabled() and "said no" in said
    hermes_auto.choose(True)
    assert hermes_auto.follow(checkout.config, Runner()) is False and not checkout.runs
    assert "said no to BipAgents' fixes" in capsys.readouterr().out
    hermes_auto.main(["on"])
    assert "including those you said no to" in capsys.readouterr().out
    assert hermes_auto.follow(checkout.config, Runner()) is True and checkout.runs


def test_coexist_disables_auto_even_if_it_was_previously_on(home, capsys):
    cfg = home / ".config/bipagents/bridge.toml"
    cfg.parent.mkdir(parents=True, exist_ok=True)
    hermes_auto.choose(True)
    cfg.write_text("[hermes]\nrust_agent = true\ncoexist_hermes = true\n")
    assert not hermes_auto.enabled()
    assert hermes_auto.main([]) == 0
    assert hermes_auto.main(["on"]) == 0
    assert not capsys.readouterr().out
    assert json.loads((home / hermes_auto.SETTINGS).read_text())[hermes_auto.KEY] is False


def test_an_update_cut_half_way_is_put_back_first(checkout, monkeypatch, capsys):
    """(6) The machine shut down mid-update (journal at « moving »): the next update puts it back first, remembers
    the target as failed, and doesn't try it again by itself."""
    backup_folder(Path.home(), "20261208-043000", "moving", plan={"target": checkout.target})
    put_back = []
    monkeypatch.setattr(tb, "roll_back", lambda folder, runner, check: put_back.append(folder.name) or True)
    assert hermes_auto.follow(checkout.config, Runner()) is False
    assert put_back == ["20261208-043000"] and not checkout.runs
    assert hermes_auto.failed_target() == checkout.target
    assert json.loads((Path.home() / hermes_auto.SETTINGS).read_text())["failed_reason"] == "interrupted"
    assert "cut half-way" in capsys.readouterr().out


def test_an_update_cut_even_when_head_reached_the_target_is_put_back(checkout, monkeypatch):
    git(checkout.folder, "checkout", "-q", checkout.target)   # the installer had already moved the code
    backup_folder(Path.home(), "20261208-043000", "started", plan={"target": checkout.target})
    put_back = []
    monkeypatch.setattr(tb, "roll_back", lambda folder, runner, check: put_back.append(folder.name) or True)
    hermes_auto.follow(checkout.config, Runner())
    assert put_back == ["20261208-043000"]


def test_sigterm_rolls_the_update_back(tmp_path, monkeypatch):
    """(6) systemd stopping the nightly update sends SIGTERM: handled as Ctrl-C (the roll back runs)."""
    import os
    import signal
    with pytest.raises(tb.Stopped):
        with tb.terminate_rolls_back():
            os.kill(os.getpid(), signal.SIGTERM)
    assert signal.getsignal(signal.SIGTERM) in (signal.SIG_DFL, signal.default_int_handler) or callable(
        signal.getsignal(signal.SIGTERM))


def test_a_stopped_update_rolls_back(home, monkeypatch):
    import os
    import signal
    import test_to_bipagents as ttb
    def stopped(p, runner):
        os.kill(os.getpid(), signal.SIGTERM)
    code, p, remembered, drain, hh, checkout, old = ttb.run_move(home, monkeypatch, move=stopped)
    assert code == 1 and tb.read_journal(Path(p.backup))["step"] == "rolled-back"


def test_hermes_installer_has_a_time_limit(tmp_path, monkeypatch):
    checkout = tmp_path / "c"
    checkout.mkdir()
    git(checkout, "init", "-q")
    commit(checkout, "a", "a\n")
    (tmp_path / "b").mkdir()
    p = SimpleNamespace(checkout=str(checkout), applied=[], older=[], target="t" * 40, backup=str(tmp_path / "b"),
                        hermes_home=str(tmp_path))
    monkeypatch.setattr(tb, "git", lambda c, *a: subprocess.CompletedProcess(a, 0, "#!/bin/sh\nsleep 5\n", ""))
    monkeypatch.setattr(tb, "changed_files", lambda checkout: [])
    monkeypatch.setattr(tb, "INSTALL_TIMEOUT", 1)
    import time
    started = time.monotonic()
    monkeypatch.setattr(tb, "git", lambda c, *a: subprocess.CompletedProcess(
        a, 0, f"#!/bin/sh\n(sleep 3; touch {tmp_path}/late) &\nsleep 5\n", ""))
    with pytest.raises(tb.MoveFailed, match="more than"):
        tb.move_code(p, Runner())
    assert time.monotonic() - started < 3
    time.sleep(3.5)
    assert not (tmp_path / "late").exists()   # what it started stopped with it


def test_a_cut_backup_leaves_no_folder(home, monkeypatch):
    import test_to_bipagents as ttb
    def no_space(*a, **k):
        Path(a[0].backup).mkdir(parents=True)
        (Path(a[0].backup) / "partial").write_text("x")
        raise OSError("No space left on device")
    monkeypatch.setattr(tb, "back_up", no_space)
    code, p, *_ = ttb.run_move(home, monkeypatch)
    assert code == 1 and not Path(p.backup).exists()


def test_the_disk_check_counts_the_data_backup(tmp_path):
    hh = tmp_path / ".hermes"
    (hh / "hermes-agent").mkdir(parents=True)
    (hh / "hermes-agent" / "code.py").write_bytes(b"c" * 5000)
    (hh / "state.db").write_bytes(b"d" * 3000)
    assert tb.data_size([hh]) == 3000


def test_to_bipagents_takes_the_plan_made_instead_of_making_it_again(monkeypatch):
    monkeypatch.setattr(tb, "plan", lambda *a, **k: pytest.fail("plan made again"))
    made = SimpleNamespace(relation="same", target="t" * 40, fixes=[])
    assert tb.run(SimpleNamespace(yes=True), None, [], [], Path("/r"), None, None, plan_made=made) == 0


# -- `bipagents update` ------------------------------------------------------------------------------------------------

@pytest.fixture
def updating(home, tmp_path, monkeypatch):
    """`bipagents update` with a BipAgents-installed Hermes; what it would do around Hermes recorded."""
    from bipinstall import rustbridge, search as local_search, shared_hermes, upgrade
    config = home / ".config" / "bipagents" / "bridge.toml"
    config.write_text('bridge_key = "k"\nport = 8643\n')
    (home / ".local" / "bin").mkdir(parents=True)
    (home / ".local" / "bin" / "hermes").write_text("#!/bin/sh\n")
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path / "run"))
    monkeypatch.setenv("BRIDGE_CONFIG", str(config))
    monkeypatch.setenv("BIPAGENTS_BEFORE", "c" * 40)
    monkeypatch.delenv("BIPAGENTS_PULL_FAILED", raising=False)

    def fake_git(*args):
        out = "hermes/patches/0031-x.patch\n" if args[0] == "diff" else ("abc Fix\n" if args[0] == "log" else "")
        return subprocess.CompletedProcess(args, 0, out, "")
    monkeypatch.setattr(upgrade, "git", fake_git)
    monkeypatch.setattr(upgrade, "head", lambda: "d" * 40)
    monkeypatch.setattr(upgrade, "pocket_restart", lambda: None)
    monkeypatch.setattr(local_search, "follow_pinned_searxng_result", lambda *a, **k: {"status": "unchanged"})
    monkeypatch.setattr(upgrade, "own_hermes", lambda: True)
    monkeypatch.setattr(upgrade, "runs_bipagents", lambda account: True)
    monkeypatch.setattr(shared_hermes, "root", lambda: None)
    monkeypatch.setattr(upgrade, "install_command", lambda runner, home=None: None)
    monkeypatch.setattr(rustbridge, "missed", lambda *a, **k: False)
    monkeypatch.setattr(hermes, "Runner", Runner)
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    others = [mid for mid, _ in migrations.MIGRATIONS if mid != migrations.HERMES_AUTO_UPDATE]
    (tmp_path / "migrations.json").write_text(json.dumps({"done": others}))   # an install made before 08/12
    seen = SimpleNamespace(follow=[], fixes=[])
    monkeypatch.setattr(hermes_auto, "follow", lambda config, runner: seen.follow.append(config) or True)
    monkeypatch.setattr(update, "main", lambda argv: seen.fixes.append(argv) or 0)
    return SimpleNamespace(upgrade=upgrade, seen=seen, config=config, home=home)


def test_the_nightly_update_turns_it_on_then_updates_hermes_instead_of_fixes_only(updating, capsys):
    assert updating.upgrade.main(["--auto"]) == 0
    assert hermes_auto.enabled() and hermes_auto.is_set()
    assert "bipagents hermes-auto-update off" in capsys.readouterr().out
    assert updating.seen.follow == [updating.config]
    assert updating.seen.fixes == []   # the update put every fix on


def test_a_skipped_or_rolled_back_update_still_gets_the_new_fixes(updating, monkeypatch):
    monkeypatch.setattr(hermes_auto, "follow", lambda config, runner: False)
    assert updating.upgrade.main(["--auto"]) == 0
    assert updating.seen.fixes and updating.seen.fixes[0][0] == "--fixes-only"


def test_turned_off_the_update_keeps_fixes_only(updating):
    hermes_auto.choose(False)
    assert updating.upgrade.main(["--auto"]) == 0
    assert updating.seen.follow == [] and updating.seen.fixes[0][0] == "--fixes-only"


def test_a_place_of_the_offer_is_not_updated_this_way(updating):
    (updating.home / ".config" / "bipagents" / "setup.json").write_text("{}")
    from bipinstall import __main__ as cli
    import pytest as _pytest
    mp = _pytest.MonkeyPatch()
    mp.setattr(cli, "tidy", lambda runner: None)
    try:
        assert updating.upgrade.main(["--auto"]) == 0
    finally:
        mp.undo()
    assert updating.seen.follow == []


def test_rust_updates_retry_the_default_image_without_touching_hermes(updating, monkeypatch):
    from bipinstall import rust_sandbox
    updating.config.write_text('bridge_key = "k"\n[hermes]\nrust_agent = true\ncoexist_hermes = true\n')
    calls = []
    monkeypatch.setattr(rust_sandbox, "prepare", lambda runner, home, engine, **kw: calls.append(home))
    assert updating.upgrade.main(["--check"]) == 0
    assert not calls
    assert updating.upgrade.main(["--auto"]) == 0
    assert calls == [updating.home]
    assert not updating.seen.follow and not updating.seen.fixes
