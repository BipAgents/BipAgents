"""Final comparison for the offline rehearsal, never an import or a switch.

One trusted process, one simulated manager, exclusive private directories.
A result describes a past pause only. Writers may advance before we return.
"""
from __future__ import annotations

import stat
from contextlib import ExitStack
from dataclasses import dataclass, replace
from pathlib import Path
from typing import Protocol

from . import migration_inventory as inv
from . import migration_pause as pause
from . import migration_restore as restore
from . import migration_restore_evidence as proof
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


class Supervisor(proof.Issuer, Protocol):
    """External owner of a single current grant, never part of the backup."""

    def suspend(self, current: proof.Grant, candidate: Path) -> bool:
        """Atomically consume current. Remember only its path and the approved candidate."""
        ...

    def select(self, pending: proof.Grant, selected: Path) -> bool:
        """Once, bind the pending generation to the freshly checked path of those two."""
        ...


class Rehearsal:
    """Keep the original and the latest verified copy outside the account."""

    def __init__(self, home: Path, scratch: Path, manager: pause.SimulatedManager,
                 destination: Path):
        self._home, self._scratch, self._manager = home, scratch, manager
        with restore._errors():
            self._binding = _binding(home)
            reference = self._initial(home, scratch, manager, destination)
            inv._check(reference.home_id == self._binding[0][:2]
                       and _binding(home) == self._binding, "different-account")
            self._first = self._current = _receipt(destination, reference)

    def _initial(self, home, scratch, manager, destination):
        return pause.rehearse_restoration(home, scratch, manager, destination)

    @property
    def current(self) -> Copy:
        return self._current

    def _suspend(self, expected, destination):
        return None

    def _confirm(self, expected, result, token, checked_identity):
        pass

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

            token = self._suspend(expected, destination)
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
                # Bind the result to the exact objects seen before release,
                # including nested files. A byte-identical replacement after
                # restart must never inherit the earlier verification.
                inv._check(inv._stamp(result.destination.lstat()) == result.stamp, "replaced-copy")
                with proof._inspect(result.destination, result.reference) as (_, checked_identity):
                    pass
                source.recheck()
                # Coordinator revalidates the pause before the first restart.
            self._confirm(expected, result, token, checked_identity)
            self._current = result
            return result


class VerifiedRehearsal(Rehearsal):
    """An interrupted rollover leaves no readable old grant. Fresh enrollment
    is required after an uncertain failure. No recovery by directory name.
    """

    def __init__(self, home, scratch, manager, destination, *, account: str, generation: int,
                 authority: Supervisor):
        self._account, self._generation, self._authority = account, generation, authority
        super().__init__(home, scratch, manager, destination)

    def _grant(self, destination):
        return proof._current(self._authority, self._account, self._generation, destination)

    def _initial(self, home, scratch, manager, destination):
        proof.rehearse_with_evidence(home, scratch, manager, destination, account=self._account,
                                     generation=self._generation, authority=self._authority)
        with proof._opaque():
            reference, _ = proof._decode(self._grant(destination))
            return reference

    def _suspend(self, expected, destination):
        # Keep the old confirmation only until the preflight succeeds. A stale
        # caller must never invalidate a newer copy. No service is stopped yet.
        with proof._opaque():
            grant = self._grant(expected.destination)
            ref, identity = proof._decode(grant)
            proof._require(ref == expected.reference)
            with proof._inspect(expected.destination, ref) as (_, observed):
                proof._require(identity == observed)
            proof._require(self._authority.suspend(grant, destination) is True)
            pending = replace(grant, generation=grant.generation + 1, destination=destination,
                              evidence=None, digest=None)
            proof._require(self._authority.current(self._account) == pending)

        return pending, identity

    def _confirm(self, expected, result, token, checked_identity):
        pending, identity = token
        with proof._opaque():
            selected = replace(pending, destination=result.destination)
            proof._require(self._authority.select(pending, result.destination) is True)
            proof._require(self._authority.current(self._account) == selected)
            with proof._inspect(result.destination, result.reference) as (_, stamp):
                proof._require(stamp == checked_identity)
                if result.destination == expected.destination:
                    proof._require(stamp == identity)
                evidence = proof._encode(result.reference, stamp)
                digest = proof._digest(selected, evidence)
                proof._require(self._authority.complete(selected, evidence, digest) is True)
                proof._require(self._authority.current(self._account) ==
                               replace(selected, evidence=evidence, digest=digest))
            self._generation = selected.generation
