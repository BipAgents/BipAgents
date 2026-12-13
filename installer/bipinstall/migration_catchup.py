"""Final comparison for the offline rehearsal, never an import or a switch.

One trusted process, one simulated manager, exclusive private directories.
A result describes a past pause only. Writers may advance before we return.
"""
from __future__ import annotations

import stat
from contextlib import ExitStack
from dataclasses import dataclass, replace
from pathlib import Path

from . import migration_inventory as inv
from . import migration_pause as pause
from . import migration_restore as restore
from . import migration_snapshot as snap


@dataclass(frozen=True, repr=False, eq=False)
class Copy:
    """In-memory receipt. Identity, not value equality, distinguishes attempts."""
    destination: Path
    reference: restore.Reference
    stamp: tuple


def _account(tree):
    doc = inv._managed_config(tree)
    inv._check(doc is not None, "personal-hermes")
    # Keep installer evidence (including cloud vs home) separate from mutable
    # profile settings. Directory times can change when SQLite closes a WAL.
    evidence = tuple((path, stamp[:4] if stamp and stat.S_ISDIR(stamp[3]) else stamp)
                     for path, stamp in sorted(tree.seen.items()))
    roots = inv._layout(tree, doc)
    databases = snap._plan(tree, roots)
    # Accept in-place database transactions, not a replaced store or profile.
    stores = tuple((path, tree.seen[path][:3]) for path, _ in databases)
    folders = tuple((path.parent, tree.seen[path.parent][:3])
                    for path, _, _ in inv._stores(roots))
    return inv._stamp(tree.owner)[:4], evidence, folders, stores


def _binding(home):
    with ExitStack() as stack:
        tree = inv._Tree(home, stack)
        binding = _account(tree)
        tree.recheck()
        return binding


def _receipt(destination, reference):
    return Copy(destination, reference, inv._stamp(destination.lstat()))


def _verify(copy):
    inv._check(inv._stamp(copy.destination.lstat()) == copy.stamp, "replaced-copy")
    restore.verify_restoration(copy.destination, copy.reference)


def _changed(previous, fresh):
    # A different topology or database format needs investigation. Compare
    # autonomous post-WAL images and complete profile manifests, never the
    # disposable snapshot's inode, raw WAL size or just the row counts.
    inv._check(previous.home_id == fresh.home_id and previous.roots == fresh.roots
               and previous.databases == fresh.databases
               and [(s.kind, s.schema) for s in previous.inventory.sources]
               == [(s.kind, s.schema) for s in fresh.inventory.sources], "different-layout")
    return previous.inventory != fresh.inventory or previous.profiles != fresh.profiles


class Rehearsal:
    """Keep the original and the latest verified copy outside the account."""

    def __init__(self, home: Path, scratch: Path, manager: pause.SimulatedManager,
                 destination: Path):
        self._home, self._scratch, self._manager = home, scratch, manager
        with restore._errors():
            self._binding = _binding(home)
            reference = pause.rehearse_restoration(home, scratch, manager, destination)
            inv._check(reference.home_id == self._binding[0][:2]
                       and _binding(home) == self._binding, "different-account")
            self._first = self._current = _receipt(destination, reference)

    @property
    def current(self) -> Copy:
        return self._current

    def rehearse_catchup(self, expected: Copy, destination: Path) -> Copy:
        """Supply a fresh name even when it may go unused. Never resume a transfer.

        Errors under the hold require explicit recover_pause when possible.
        After recovery retry with the last receipt and a new destination.
        """
        home, scratch = self._home, self._scratch
        with restore._errors(), ExitStack() as checks:
            inv._check(expected is self._current, "stale-attempt")
            inv._check(_binding(home) == self._binding, "different-account")
            restore._private(inv._Tree(scratch, checks))
            parent = inv._Tree(destination.parent, checks)
            restore._private(parent)
            inv._check(destination.name and destination.name != "..", "destination")
            restore._separate(destination.parent, expected.reference.home_id,
                              inv._stamp(scratch.lstat())[:2], self._first.stamp[:2], expected.stamp[:2])
            inv._check(parent.info(Path(destination.name)) is None, "destination-exists")

            with pause._coordinator(home, scratch, self._manager, recover=False) as hold:
                inv._check(expected is self._current, "stale-attempt")
                source = inv._Tree(home, checks)
                inv._check(_account(source) == self._binding, "different-account")
                # Extend source checks past snapshot disposal and cold readback.
                list(snap._profile_plan(source, dict(expected.reference.roots)))
                if expected.destination != self._first.destination:
                    _verify(self._first)
                with restore.prepare_restore(home, scratch) as (snapshot, fresh):
                    changed = _changed(expected.reference, fresh)
                    if changed:
                        _verify(expected)
                        source.recheck()
                        hold.check()
                        restore.restore_profiles(snapshot, fresh, destination)
                if changed:
                    result = _receipt(destination, fresh)
                    _verify(expected)
                else:
                    # Rotate the receipt even for a no-op, invalidating stale callers.
                    result = replace(expected)
                _verify(result)
                source.recheck()
                # Coordinator revalidates the pause before the first restart.
            self._current = result
            return result
