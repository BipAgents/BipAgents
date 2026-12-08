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
    (home / "bridge.toml").write_text('[agents.vie]\ndisplay_name = "Vie"\nhermes_url = "http://127.0.0.1:8642"\n')
    return SimpleNamespace(folder=folder, old=old, target=target, runs=runs, config=home / "bridge.toml")


def test_behind_the_pin_it_is_updated_through_to_bipagents(checkout, capsys):
    assert hermes_auto.follow(checkout.config, Runner()) is True
    (args, kwargs), = checkout.runs
    assert args[0].yes is True and args[1] == checkout.config and [a["id"] for a in args[2]] == ["vie"]
    assert kwargs["plan_made"].target == checkout.target and kwargs["plan_made"].relation == "behind"
    assert kwargs["plan_made"].gateway == "service"   # the installer's bipagents-hermes, not a gateway run by hand
    out = capsys.readouterr().out
    assert "Updating Hermes" in out and "move" not in out.lower()


def test_after_an_update_only_its_backup_stays(home):
    moves = home / tb.MOVES
    for stamp in ("20261101-043000", "20261208-043000"):
        (moves / stamp).mkdir(parents=True)
        (moves / stamp / tb.JOURNAL).write_text("{}")
        (moves / stamp / "hermes-data.tar.gz").write_bytes(b"x" * 1000)
    (moves / "notes").mkdir()   # not a backup: left
    assert hermes_auto.drop_older_backups() >= 1000
    assert sorted(p.name for p in moves.iterdir()) == ["20261208-043000", "notes"]


def test_a_failed_update_says_not_updated(checkout, monkeypatch):
    monkeypatch.setattr(tb, "run", lambda *a, **k: 1)   # rolled back by itself
    assert hermes_auto.follow(checkout.config, Runner()) is False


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
    (Path.home() / ".config" / "systemd" / "user" / "bipagents-hermes.service").unlink()
    from bipinstall import existing
    monkeypatch.setattr(existing, "gateway_state", lambda run=None: "manual")
    assert hermes_auto.follow(checkout.config, Runner()) is False and not checkout.runs
    assert "runs by hand" in capsys.readouterr().out


def test_to_bipagents_takes_the_plan_made_instead_of_making_it_again(monkeypatch):
    monkeypatch.setattr(tb, "plan", lambda *a, **k: pytest.fail("plan made again"))
    made = SimpleNamespace(relation="same", target="t" * 40, fixes=[])
    assert tb.run(SimpleNamespace(yes=True), None, [], [], Path("/r"), None, None, plan_made=made) == 0


# -- `bipagents update` ------------------------------------------------------------------------------------------------

@pytest.fixture
def updating(home, tmp_path, monkeypatch):
    """`bipagents update` with a BipAgents-installed Hermes; what it would do around Hermes recorded."""
    from bipinstall import rustbridge, shared_hermes, upgrade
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
