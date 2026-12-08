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
        return f"Hermes updated with BipAgents: {'on' if enabled(home) else 'off'}, as chosen"
    choose(True, runner, home)
    return f"Hermes is now updated with BipAgents, to its tested version (to turn it off: {OFF_HINT})"


def main(argv: List[str]) -> int:
    """`bipagents hermes-auto-update [on|off]`."""
    import argparse
    parser = argparse.ArgumentParser(prog="bipagents hermes-auto-update",
                                     description="Whether BipAgents' updates also update Hermes to the version BipAgents is "
                                                 "tested on (on by default)")
    parser.add_argument("state", nargs="?", choices=("on", "off"))
    args = parser.parse_args(argv)
    if args.state:
        choose(args.state == "on")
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


def gateway(home: Optional[Path] = None) -> str:
    """How the hub's gateway runs: a service (Hermes' own, or the installer's bipagents-hermes), by hand, or not."""
    from .existing import gateway_state
    home = home or Path.home()
    ours = [home / ".config" / "systemd" / "user" / "bipagents-hermes.service",
            home / "Library" / "LaunchAgents" / "io.github.bipagents.hermes.plist"]
    return "service" if any(p.exists() for p in ours) else gateway_state()


def follow(config: Path, runner: hermes.Runner, say: Callable[[str], None] = say) -> Optional[bool]:
    """Hermes moved to BipAgents' pinned version when the setting is on and it isn't there. True: moved; False: not
    moved (one note said why, or the move rolled back by itself); None: nothing to do."""
    if not enabled():
        return None
    target = behind_pin()
    if target is None:
        return None
    from . import to_bipagents
    from . import update as hermes_update
    mine = hermes_update.applied_now()
    p = to_bipagents.plan(config, PATCHES, mine, gateway())
    if p.relation == "same":
        return None
    if p.relation == "ahead":
        say(ui.note(f"Your Hermes ({p.current[:9]}) is newer than BipAgents' version ({p.target[:10]}): kept."))
        return False
    if p.blockers:
        say(ui.note(f"Hermes not updated to BipAgents' version ({p.target[:10]}): " + " ".join(p.blockers)
                    + f" (Or stop these updates: {OFF_HINT}.)"))
        return False
    if runner.dry:
        say(ui.note(f"Would update Hermes {p.current[:9]} → {p.target[:10]} (bipagents hermes-update --to-bipagents)."))
        return None
    say(ui.bip("busy", f"Updating Hermes with BipAgents: {p.current[:9]} → {p.target[:10]}."))
    code = to_bipagents.run(SimpleNamespace(yes=True), config, hermes_update.agents_of(config), mine, PATCHES,
                            hermes_update.check_agents, hermes_update.remember_patches, plan_made=p)
    if code == 0:
        freed = drop_older_backups()
        if freed:
            say(ui.note(f"Backups of earlier Hermes updates removed ({freed / 1024 ** 3:.1f} GB): the new one is kept."))
    return code == 0


def drop_older_backups(home: Optional[Path] = None) -> int:
    """Updates by themselves each night would pile up a copy of Hermes per version: only the last update's backup
    stays (what `--undo-move` uses). Returns the bytes freed."""
    import shutil
    from . import to_bipagents
    last = to_bipagents.last_move(home)
    root = (home or Path.home()) / to_bipagents.MOVES
    if last is None or not root.is_dir():
        return 0
    freed = 0
    for folder in root.iterdir():
        if folder != last and folder.is_dir() and (folder / to_bipagents.JOURNAL).exists():
            freed += to_bipagents.size_of([folder])
            shutil.rmtree(folder, ignore_errors=True)
    return freed
