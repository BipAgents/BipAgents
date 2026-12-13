"""One simulated pause for two private, synthetic, cold copies.

No filtered installer home, migration inventory or reusable restore receipt.
Only the conjunction of two current, role-specific confirmations is readable.
"""
from __future__ import annotations

import hashlib
import os
from contextlib import ExitStack
from dataclasses import dataclass, replace
from pathlib import Path
from typing import cast

from . import migration_inventory as inv
from . import migration_pause as pause
from . import migration_restore as restore
from . import migration_restore_evidence as proof
from . import migration_snapshot as snap
from . import migration_spare_preservation as keep

_TAG = b"paired-preservation/1\0"


def _profiles(tree, roots):
    # _selection already refused every SQLite journal, even empty sidecars.
    paths = {path for path, _ in snap._plan(tree, roots)}
    paths.update(snap._profile_plan(tree, roots))
    paths |= {p for path in paths for p in path.parents if p != Path()}
    return [(path, inv._stamp(tree.info(path))) for path in sorted(paths)]


def _seal(token, grants, parents, copies):
    # Bind the pause nonce and scope, ordered roles, physical supports and
    # both complete trees. No path or per-file digest in the stored value.
    digest = hashlib.sha256(_TAG + token)
    for grant, parent, copy in zip(grants, parents, copies, strict=True):
        digest.update(proof._json(inv._stamp(parent.owner)[:2]))
        digest.update(proof._digest(grant, copy))
    return _TAG + token + digest.digest()


@dataclass(frozen=True, repr=False)
class Pair:
    """Explicit supervisor inputs only. No persisted state on the caller."""
    account: str
    generation: int
    profiles: Path
    reserves: Path
    owner: proof.Reader
    lab: proof.Reader

    def _grants(self):
        inv._check(self.owner is not self.lab, "authorization")
        ordinary = proof._current(self.owner, self.account, self.generation, self.profiles)
        special = keep._grant(self.lab, self.account, self.generation, self.reserves)
        inv._check(ordinary.home_id == special.home_id, "origin")
        return ordinary, special

    def _parents(self, grants, stack):
        profiles = inv._Tree(self.profiles.parent, stack)
        restore._private(profiles)
        reserves = keep._parent(grants[1], stack)
        restore._separate(profiles.home, grants[0].home_id, grants[1].parent_id)
        restore._separate(reserves.home, inv._stamp(profiles.owner)[:2])
        return profiles, reserves

    def preserve(self, home: Path, scratch: Path, manager: pause.SimulatedManager) -> keep.Preservation:
        """Both readers must be issuers here. Never retry into an occupied support."""
        with keep._errors(), ExitStack() as stack:
            issuers = cast(tuple[proof.Issuer, proof.Issuer], (self.owner, self.lab))
            inv._check(all(callable(getattr(a, "complete", None)) for a in issuers), "authorization")
            pending = self._grants()
            inv._check(all(g.evidence is None and g.digest is None for g in pending), "already-confirmed")
            inv._check(self.profiles.name not in ("", "..", ".incomplete"), "destination")
            parents = self._parents(pending, stack)
            origin, work = inv._Tree(home, stack), inv._Tree(scratch, stack)
            restore._private(origin)
            restore._private(work)
            inv._check(inv._stamp(origin.owner)[:2] == pending[0].home_id, "origin")
            for parent in parents:
                restore._separate(parent.home, inv._stamp(work.owner)[:2])
                inv._check(not os.listdir(parent.directory(Path())), "destination-occupied")

            with pause._coordinator(home, scratch, manager, recover=False, paired=True) as hold:
                def check():
                    inv._check(self._grants() == pending, "authorization")
                    hold.check()

                check()
                source = inv._Tree(home, stack)
                inv._check(os.path.samestat(origin.owner, source.owner), "origin")
                # Pin both sets on the same descriptors before the first transfer.
                reserves, roots = keep._selection(source)
                plans = _profiles(source, roots), reserves
                expected = [keep._content(source, plan, source=True) for plan in plans]
                published = []
                copies = []
                for grant, parent, plan, content in zip(pending, parents, plans, expected, strict=True):
                    check()
                    keep._stable(source)
                    keep._stable(parent)
                    tree, copy = keep._publish_copy(source, parent, grant.destination, plan, content,
                                                    check, stack)
                    published.append(tree)
                    copies.append(copy)
                token = hashlib.sha256(bytes.fromhex(hold.token)).digest()
                seal = _seal(token, pending, parents, copies)
                check()
                for tree in (*published, source):
                    keep._stable(tree)

            # Resume and release must have succeeded. Neither half alone has
            # meaning, including after process death between the two CAS calls.
            self._verify(pending, seal, issuers=issuers)
            return keep.Preservation()

    def _verify(self, grants, seal, *, issuers=()):
        with ExitStack() as stack:
            parents = self._parents(grants, stack)
            trees = [inv._Tree(g.destination, stack) for g in grants]
            copies = [keep._evidence(tree, *keep._inspect(tree)) for tree in trees]
            token = seal[len(_TAG):len(_TAG) + 32]
            inv._check(len(token) == 32 and _seal(token, grants, parents, copies) == seal, "copy-integrity")
            expected = list(grants)

            def check():
                inv._check(self._grants() == tuple(expected), "authorization")
                for tree in (*trees, *parents):
                    keep._stable(tree)

            check()
            for i, authority in enumerate(issuers):
                grant = grants[i]
                digest = proof._digest(grant, seal)
                inv._check(authority.complete(grant, seal, digest) is True, "authorization")
                expected[i] = replace(grant, evidence=seal, digest=digest)
                check()

    def reverify(self) -> keep.Preservation:
        """Cold read. Never complete a missing half or infer a pause from matching generations."""
        with keep._errors():
            grants = self._grants()
            seal = grants[0].evidence
            inv._check(type(seal) is bytes and seal.startswith(_TAG) and all(
                type(g.evidence) is bytes and g.evidence == seal and type(g.digest) is bytes
                and proof._digest(g, seal) == g.digest for g in grants), "unconfirmed")
            self._verify(grants, seal)
            return keep.Preservation()


def recover_pause(home: Path, scratch: Path, manager: pause.SimulatedManager):
    """Unwind only the recorded services. No supervisor, transfer or confirmation."""
    with pause._coordinator(home, scratch, manager, recover=True, paired=True):
        pass
