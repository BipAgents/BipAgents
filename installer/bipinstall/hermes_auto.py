"""Hermes follows BipAgents (Alex 08/12): at each `bipagents update`, the nightly `--auto` one included, Hermes is
moved to the version BipAgents pins (hermes/patches/BASE), never to Hermes' latest, when it isn't there yet.

The setting is `hermes_auto_update` in ~/.config/bipagents/updates.json, on by default: the installer asks once (yes
by default), installs made before get it on with a one-line notice (migrations.py), and
`bipagents hermes-auto-update on|off` changes it later.

The move is to_bipagents.py's, for a Hermes that came with BipAgents as for the person's own: a backup first, the
turns going on waited for, Hermes' own installer at the pinned commit, every BipAgents fix, the settings, agents,
conversations and vault checked, and everything put back by itself when anything fails. A Hermes that can't be moved
safely (a fork, commits or code changes of the person's own, a gateway run by hand, too little disk) is never
touched: one note says why and how to fix it.

Not here: the offer's places (one Hermes shared by the server's places moves them, shared_hermes.follow).
"""
from __future__ import annotations

import json
import subprocess
from pathlib import Path
from types import SimpleNamespace
from typing import Callable, List, Optional

from . import hermes, ui

SETTINGS = Path(".config") / "bipagents" / "updates.json"
KEY = "hermes_auto_update"
HERMES_0236 = "a6d60eda2aa6d0bf59189a79647ca8e35600a141"
PATCHES = Path(__file__).resolve().parents[2] / "hermes" / "patches"
OFF_HINT = "bipagents hermes-auto-update off"
ON_HINT = "bipagents hermes-auto-update on"


def say(text: str = "") -> None:
    print(text, flush=True)


# -- the setting -------------------------------------------------------------------------------------------------------

def _read(home: Path) -> dict:
    try:
        data = json.loads((home / SETTINGS).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    return data if isinstance(data, dict) else {}


def is_set(home: Optional[Path] = None) -> bool:
    """Whether the person (or the installer, or the migration) chose already."""
    return isinstance(_read(home or Path.home()).get(KEY), bool)


def enabled(home: Optional[Path] = None) -> bool:
    """On unless turned off (no choice written yet: on, BipAgents' default)."""
    from . import migrations
    if migrations._is_coexist_mode(home or Path.home()):
        return False
    value = _read(home or Path.home()).get(KEY)
    return value if isinstance(value, bool) else True


def choose(on: bool, runner: Optional[hermes.Runner] = None, home: Optional[Path] = None) -> None:
    path = (home or Path.home()) / SETTINGS
    if runner is not None:
        runner.log.append(f"write {path}")
        if runner.dry:
            return
    data = _read(home or Path.home())
    data[KEY] = bool(on)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


QUESTION = "Keep Hermes up to date with BipAgents, by itself (its tested version, backed up first)? (y/n)"


def ask_at_install(ask: Callable[[str, str], str], yes: Callable[[str], bool], interactive: bool) -> bool:
    """The installer's one question; with no one to ask (answers piped, a script): yes."""
    if not interactive:
        return True
    return yes(ask(QUESTION, "y"))


def migrate(runner: hermes.Runner, home: Path) -> str:
    """Installs made before 08/12: on (Alex's choice), unless someone already chose."""
    if is_set(home):
        return f"Automatic Hermes updates with BipAgents: {'on' if enabled(home) else 'off'}, as chosen"
    if refused_fixes():
        choose(False, runner, home)
        return ("Hermes isn't updated by itself with BipAgents: you said no to BipAgents' fixes on it (to have it "
                f"anyway: {ON_HINT})")
    choose(True, runner, home)
    return f"Automatic Hermes updates with BipAgents are now on (to turn them off: {OFF_HINT})"


def main(argv: List[str]) -> int:
    """`bipagents hermes-auto-update [on|off]`."""
    import argparse
    from . import migrations
    if migrations._is_coexist_mode(Path.home()):
        if _read(Path.home()).get(KEY) is not False:
            choose(False)
        return 0
    parser = argparse.ArgumentParser(prog="bipagents hermes-auto-update",
                                     description="Whether BipAgents' updates also update Hermes to the version BipAgents is "
                                                 "tested on (on by default)")
    parser.add_argument("state", nargs="?", choices=("on", "off"))
    args = parser.parse_args(argv)
    if args.state:
        choose(args.state == "on")
        if args.state == "on" and _record().get("declined"):
            data = _read(Path.home())
            data["fixes_accepted"] = True   # updating puts every BipAgents fix on: chosen now
            (Path.home() / SETTINGS).write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
            say(ui.note("Updating your Hermes puts all of BipAgents' fixes on it, including those you said no to."))
    if enabled():
        say(ui.done("Hermes is updated with BipAgents, to its tested version (backed up "
                    f"first, put back by itself if anything fails). To stop it: {OFF_HINT}"))
    else:
        say(ui.note(f"Hermes stays as it is at BipAgents' updates. To update it with BipAgents again: {ON_HINT}"))
    return 0


# -- the move ----------------------------------------------------------------------------------------------------------

def _git(checkout: Path, *args: str) -> str:
    done = subprocess.run(["git", "-C", str(checkout), *args], capture_output=True, text=True)
    return done.stdout.strip() if done.returncode == 0 else ""


def pinned(checkout: Path) -> str:
    from .to_bipagents import full_target
    return full_target(checkout, hermes.HERMES_COMMIT, PATCHES / "BASE")


def behind_pin() -> Optional[str]:
    """The pinned commit when the Hermes here isn't on it (None: on it, or no Hermes checkout to look at)."""
    checkout = hermes.hermes_checkout()
    current = _git(checkout, "rev-parse", "HEAD")
    if not current:
        return None
    target = pinned(checkout)
    return None if current == target else target


def gateway(run=subprocess.run) -> str:
    """How the hub's gateway runs now: a service that is active (Hermes' own, or the installer's), by hand (a
    process with no active service: its unit may be there, stopped), or not at all."""
    import os
    from .to_bipagents import active_units, gateway_services
    if active_units(gateway_services(), hermes.Runner()):
        return "service"
    found = run(["pgrep", "-u", str(os.getuid()), "-f", "hermes.*gateway run"], capture_output=True, text=True)
    return "manual" if (found.stdout or "").strip() else "stopped"


def _record() -> dict:
    from .existing import RECORD
    try:
        data = json.loads((Path.home() / ".config" / "bipagents" / RECORD).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    return data if isinstance(data, dict) and data.get("preexisting") else {}


def own_hermes_of_the_person() -> bool:
    """A Hermes the person had before BipAgents (existing-hermes.json)."""
    return bool(_record())


def refused_fixes() -> bool:
    """The person said no to BipAgents' fixes on their own Hermes (and didn't turn these updates on since)."""
    return bool(_record().get("declined")) and not _read(Path.home()).get("fixes_accepted")


def failed_target() -> str:
    return str(_read(Path.home()).get("failed_target") or "")


def _save_failure_state(data: dict) -> None:
    # Called under move_lock. A shutdown must not leave the settings file half-written.
    path = Path.home() / SETTINGS
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    tmp.replace(path)


def remember_failed(target: str, reason: str = "update") -> None:
    data = _read(Path.home())
    data["failed_target"] = target
    data["failed_reason"] = reason
    _save_failure_state(data)


def forget_failed() -> None:
    data = _read(Path.home())
    if data.pop("failed_target", None) is not None:
        data.pop("failed_reason", None)
        _save_failure_state(data)


def skip(reason: str, say: Callable[[str], None]) -> bool:
    say(ui.note(reason))
    return False


def follow(config: Path, runner: hermes.Runner, say: Callable[[str], None] = say) -> Optional[bool]:
    """Hermes updated to BipAgents' pinned version when the setting is on and it isn't there. True: updated; False:
    not updated (one note said why, or the update rolled back by itself); None: nothing to do. One update at a time
    (to_bipagents.move_lock); an update cut half-way before (a shutdown) is put back first."""
    if not enabled():
        return None
    from . import to_bipagents
    try:
        with to_bipagents.move_lock():
            return _follow(config, runner, say)
    except to_bipagents.Busy:
        return skip("Another update of Hermes is going on: this one leaves Hermes as it is.", say)


def _follow(config: Path, runner: hermes.Runner, say: Callable[[str], None]) -> Optional[bool]:
    from . import to_bipagents
    from . import update as hermes_update
    if not runner.dry:
        cut = to_bipagents.finish_cut(hermes_update.agents_of(config), hermes_update.check_agents, say)
        if cut:
            remember_failed(cut, "interrupted")
        drop_older_backups()
    target = behind_pin()
    if target is None:
        return None
    try_now = "To try now: bipagents hermes-update --to-bipagents."
    if refused_fixes():
        return skip("Hermes isn't updated by itself: you said no to BipAgents' fixes on it (updating puts them all "
                    f"on). To have it anyway: {ON_HINT}", say)
    # 1.2.1 stored no reason, including when a YAML reformat alone triggered rollback.
    # Give this pin one more try with the value check, never a new failure or another pin.
    state = _read(Path.home())
    blocked = state.get("failed_target") == target
    retry = blocked and target == HERMES_0236 and not state.get("failed_reason") and not state.get("retried_after_122")
    if blocked and not retry:
        return skip(f"The last update of Hermes to {target[:10]} didn't go through (put back by itself): not tried "
                    f"again by itself until BipAgents' next Hermes version. {try_now}", say)
    mine = hermes_update.applied_now()
    p = to_bipagents.plan(config, PATCHES, mine, gateway())
    if p.relation == "same":
        return None
    if p.relation == "ahead":
        return skip(f"Your Hermes ({p.current[:9]}) is newer than BipAgents' version ({p.target[:10]}): kept.", say)
    if p.blockers:
        return skip(f"Hermes not updated to BipAgents' version ({p.target[:10]}): " + " ".join(p.blockers)
                    + f" (Or stop these updates: {OFF_HINT}.)", say)
    if p.older and own_hermes_of_the_person():
        shown = ", ".join(p.older[:5]) + (" …" if len(p.older) > 5 else "")
        return skip(f"Hermes not updated to BipAgents' version ({p.target[:10]}): its code has changes in files "
                    f"BipAgents' fixes touch ({shown}), maybe your own. {try_now} It shows them and asks.", say)
    if runner.dry:
        say(ui.note(f"Would update Hermes {p.current[:9]} → {p.target[:10]} (bipagents hermes-update --to-bipagents)."))
        return None
    say(ui.bip("busy", f"Updating Hermes with BipAgents: {p.current[:9]} → {p.target[:10]}."))
    if retry:
        # Keep the block until success, even if killed before the move journal exists.
        state["retried_after_122"] = True
        _save_failure_state(state)
    args = SimpleNamespace(yes=True, auto=True, failed_reason="update")
    code = to_bipagents.run(args, config, hermes_update.agents_of(config), mine,
                            PATCHES, hermes_update.check_agents, hermes_update.remember_patches, plan_made=p)
    if code != 0:
        remember_failed(p.target, args.failed_reason)
        return False
    if retry:
        forget_failed()
    freed = drop_older_backups()
    if freed:
        say(ui.note(f"Backups of earlier Hermes updates removed ({freed / 1024 ** 3:.1f} GB): the new one is kept."))
    return True


def drop_older_backups(home: Optional[Path] = None) -> int:
    """Updates by themselves each night would pile up a copy of Hermes per version: only the last finished update's
    backup stays (what `--undo-move` uses), with those of updates rolled back or backups cut before anything changed
    removed. Kept: an update cut half-way (its way back), and one whose roll back couldn't put everything back. Call
    it holding move_lock. Returns the bytes freed."""
    import shutil
    from . import to_bipagents
    root = (home or Path.home()) / to_bipagents.MOVES
    if not root.is_dir():
        return 0
    journals = {}
    for folder in sorted(root.iterdir()):
        if folder.is_dir() and (folder / to_bipagents.JOURNAL).exists():
            try:
                journals[folder] = to_bipagents.read_journal(folder)
            except (OSError, ValueError):
                journals[folder] = {}
    done = [f for f, j in journals.items() if j.get("step") == "done"]
    keep = done[-1] if done else None
    freed = 0
    for folder, journal in journals.items():
        step = journal.get("step")
        if folder == keep or step in to_bipagents.UNFINISHED or journal.get("rollback_failed"):
            continue
        if step not in ("done", "rolled-back", "backup", "backed-up"):
            continue
        freed += to_bipagents.size_of([folder])
        shutil.rmtree(folder, ignore_errors=True)
    return freed
