"""Read-only installer checks for a synthetic private session. No bridge or CLI.

The simulated supervisor must supply both interfaces. Its atomic replies cover
the same account, complete unit set, exclusive barrier and transition counter
as observe/apply. Ordinary systemctl output cannot provide that guarantee.
"""
from __future__ import annotations

import os
from pathlib import Path
from subprocess import CompletedProcess
from typing import Protocol

from . import migration_pause as pause
from . import space, vault_keys


class Manager(pause.SimulatedManager, Protocol):
    def inspect(self, args: tuple[str, ...]) -> tuple[pause.View, CompletedProcess]:
        """Simulated show/list-units with its simultaneous, independent pause view."""
        ...


def _account(home: Path) -> None:
    pause._require(os.environ.get("HOME") == str(home) and space.home() == home
                   and not os.environ.get(vault_keys.SPACE_ENV)
                   and vault_keys.space_dir() == home / space.SPACE)


def _observe(home: Path, manager: Manager) -> None:
    # Called only inside Session.rehearse. Its coordinator checks the exact
    # journal-bound token and revision on both sides of this observation.
    _account(home)
    initial = manager.observe()
    uid, names, _ = pause._scope(home)
    pause._require(initial.home == home and type(initial.uid) is int and initial.uid == uid
                   and initial.complete is True and type(initial.revision) is int
                   and set(initial.units) == set(names))
    barriers = {unit.barrier for unit in initial.units.values()}
    pause._require(len(barriers) == 1 and None not in barriers
                   and not any(pause._running(n, initial.units[n]) for n in names))

    def read(args):
        pause._require(args[:2] == ["systemctl", "--user"] and args[2] in ("show", "list-units"))
        _account(home)
        view, reply = manager.inspect(tuple(args))
        _account(home)
        pause._require(view == initial and view.complete is True and type(view.uid) is int
                       and type(view.revision) is int)
        if args[2] == "list-units":
            # The installer unions loaded names with files on disk. In this
            # complete simulation a file must never mask an omitted unit.
            listed = sorted(line.split()[:4] for line in reply.stdout.splitlines() if line.strip())
            pause._require(listed == [[n, "loaded", initial.units[n].active, initial.units[n].sub] for n in names])
        return reply

    # Private inventory requires space/ to be absent, even if empty.
    units = list(names)
    space._verify_stopped(read, units, space._gated(units), home / ".config/bipagents/bridge.toml",
                          home / space.SPACE, {"enabled": False})
    _account(home)
