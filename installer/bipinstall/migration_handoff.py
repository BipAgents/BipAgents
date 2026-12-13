"""Last read-only check on synthetic managed homes before space preparation.

A verified backup may predate a write made as soon as the producers resumed.
Never hand out a reusable permission, move data, create space/ or call enable.
The harness supplies exclusive, protected storage and a simulated supervisor.
"""
from __future__ import annotations

from contextlib import ExitStack
from typing import Callable

from . import migration_catchup as catchup
from . import migration_copy_scope as scope
from . import migration_inventory as inv
from . import migration_pause as pause
from . import migration_restore as restore
from . import migration_restore_evidence as proof
from . import migration_snapshot as snap


def _current(trial, receipt):
    with proof._opaque():
        proof._require(isinstance(trial, catchup.VerifiedRehearsal) and receipt is trial.current)
        grant = trial._grant(receipt.destination)
        reference, identity = proof._decode(grant)
        proof._require(receipt.reference == reference)
        return grant, identity


def rehearse(trial: catchup.VerifiedRehearsal, receipt: catchup.Copy,
             read_only: Callable[[], None]) -> None:
    """Observe the boundary within one uninterrupted hold. No activation result."""
    grant, identity = _current(trial, receipt)
    home, scratch = trial._home, trial._scratch
    stale = False
    with restore._errors(), pause._coordinator(home, scratch, trial._manager, recover=False) as hold:
        with ExitStack() as checks:
            source = inv._Tree(home, checks)
            inv._check(catchup._account(source) == trial._binding, "different-account")
            list(snap._profile_plan(source, dict(receipt.reference.roots)))
            with proof._opaque():
                _, observed = checks.enter_context(proof._inspect(receipt.destination, receipt.reference))
                proof._require(identity == observed)

            fresh = None

            def recheck():
                inv._check(_current(trial, receipt) == (grant, identity), "changed-grant")
                inv._check(inv._stamp(home.lstat()) == inv._stamp(source.owner), "different-account")
                source.recheck()
                hold.check()
                # Private captures survive preparation. Pin their full manifest
                # as well as the approved roots, including at callback entry.
                if fresh is not None and scope.identity() is not None:
                    with ExitStack() as pins:
                        restore._snapshot_tree(snapshot, fresh, pins).recheck()
                scope.check()

            recheck()
            with restore.prepare_restore(home, scratch) as (snapshot, fresh):
                stale = catchup._changed(receipt.reference, fresh)
            recheck()
            if not stale:
                # The destination may have been replaced during the fresh snapshot.
                with proof._opaque(), proof._inspect(receipt.destination, receipt.reference) as (_, latest):
                    proof._require(latest == identity)
                recheck()
                read_only()
                recheck()
    # A stable but outdated copy is a normal retry. Uncertainty inside the
    # critical section instead leaves the journal for explicit recovery.
    scope.finish_observation()
    if stale:
        raise restore.RestoreError("catchup-required")
