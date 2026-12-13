"""Opt-in synthetic rehearsal. No CLI, storage discovery, encryption or activation.

The external witnesses authorize *exclusive subtrees*, including temporary
names, for the entire operation. Their durable heads are outside this journal.
Never infer protection or the absence of earlier copies from a local file.
"""
from __future__ import annotations

import hashlib
import json
import os
import stat
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass, replace
from functools import lru_cache
from pathlib import Path
from typing import Callable, Protocol

from . import migration_catchup as catchup
from . import migration_copy_scope as scope
from . import migration_handoff as handoff
from . import migration_inventory as inv
from . import migration_paired_preservation as paired
from . import migration_pause as pause
from . import migration_restore as restore
from . import migration_restore_evidence as proof
from . import migration_spare_preservation as keep


class Refused(Exception):
    """Opaque. Do not retry transfers or infer permission to release services."""


@contextmanager
def _errors():
    try:
        yield
    except Exception:
        raise Refused("private-copy-refused") from None


@dataclass(frozen=True, repr=False)
class Plan:
    account: str
    generation: int
    home: Path
    ledger: Path                 # pre-provisioned empty file, dedicated parent
    scratch: Path                # includes pause-v1 and .snapshot
    profiles: Path               # includes sibling .restore/tree or .incomplete
    reserves: Path | None = None  # paired conservation only, sibling .incomplete


@dataclass(frozen=True, repr=False)
class Review:
    head: bytes
    approved: dict[int, bytes]   # per-generation statement hashes, including old supports
    revoked: frozenset[int]      # revoked use of evidence, distinct from loss of protection


class Witness(Protocol):
    """Trusted independent provisioner. No enrollment API on the copy side."""

    def review(self, account: str) -> Review:
        """Fresh, complete and rollback-resistant. Never recreate a missing head."""
        ...

    def advance(self, account: str, expected: Review, head: bytes) -> bool:
        """Durable compare-and-swap of the entire review, including revocations."""
        ...


def _hash(data):
    return hashlib.sha256(data).digest()


def _id(info):
    return info.st_dev, info.st_ino


def _directory(path):
    with ExitStack() as stack:
        tree = inv._Tree(path, stack)
        restore._private(tree)
        return _id(tree.owner)


def _file(plan):
    with ExitStack() as stack:
        tree = inv._Tree(plan.ledger.parent, stack)
        restore._private(tree)
        info = tree.info(Path(plan.ledger.name))
        proof._require(info and stat.S_ISREG(info.st_mode) and stat.S_IMODE(info.st_mode) == 0o600
                       and os.listdir(tree.directory(Path())) == [plan.ledger.name])
        return _id(info)


def _roots(plan):
    return [plan.scratch, plan.profiles.parent] + (
        [plan.reserves.parent] if plan.reserves is not None else [])


def _stages(plan):
    if plan.reserves is None:
        return {plan.scratch / ".snapshot": None, plan.profiles.parent / ".restore/tree": plan.profiles}
    return {path.parent / ".incomplete": path for path in (plan.profiles, plan.reserves)}


def _paths(plan):
    return [str(plan.scratch / "pause-v1"),
            *(str(path) for pair in _stages(plan).items() for path in pair if path is not None)]


class _RelativeName(str):
    # listdir supplies single POSIX components. Retain the lexical parent
    # for the second descriptor-relative stat, without rebuilding a Path.
    __slots__ = ("parent", "name")

    def __new__(cls, parent, name):
        relative = f"{parent}/{name}" if isinstance(parent, cls) else str(parent / name)
        path = super().__new__(cls, relative)
        path.parent, path.name = parent, name
        return path


def _entry(name, stamp):
    return proof._json([name, stamp])


def _residue(plan, encode=_entry):
    # Seal even absent candidates and abandoned staging trees. Recheck all
    # closed generations, including ones whose receipts have been revoked.
    digest = hashlib.sha256()
    for path in _roots(plan):
        with ExitStack() as stack:
            tree = inv._Tree(path, stack)
            digest.update(proof._json(inv._stamp(tree.owner)))
            for path_name, stamp in restore._entries(tree, child=_RelativeName):
                name = str(path_name)
                digest.update(encode(name, stamp) if len(name) <= 512 else _entry(name, stamp))
            tree.recheck()
    return digest.hexdigest()


def _binding(plan, origin):
    proof._require(type(plan) is Plan and type(plan.account) is str and plan.account.strip()
                   and type(plan.generation) is int and plan.generation > 0
                   and all(p.name == "copy" for p in (plan.profiles, plan.reserves) if p is not None))
    roots = [plan.ledger.parent, *_roots(plan)]
    return [plan.account, plan.generation, str(plan.home), list(origin),
            str(plan.ledger), list(_file(plan)),
            [[str(path), list(_directory(path))] for path in roots], _paths(plan)]


def _statement(binding):
    return _hash(b"exclusive-synthetic-supports/1\0" + proof._json(binding))


def statement(plan: Plan) -> bytes:
    """Canonical scope for an independent fixture issuer. Not itself a grant."""
    with _errors():
        return _statement(_binding(plan, _directory(plan.home)))


def _plan(binding):
    account, generation, home, _, ledger, _, roots, _ = binding
    _, scratch, profiles, *reserves = [Path(p) for p, _ in roots]
    return Plan(account, generation, Path(home), Path(ledger), scratch, profiles / "copy",
                reserves[0] / "copy" if reserves else None)


def _read(plan):
    with ExitStack() as stack:
        tree = inv._Tree(plan.ledger.parent, stack)
        with tree.open_regular(Path(plan.ledger.name)) as (stream, _):
            return stream.read()


# Neither an interrupted rehearsal after recovery nor a completed final
# observation issues a grant. Both require a fresh capture on new supports.
_TERMINAL = ("recovered", "finished")


def _grant_record(grant):
    proof._require(proof._digest(grant, grant.evidence) == grant.digest)
    return [str(grant.destination), grant.evidence.hex(), grant.digest.hex()]


class _Journal:
    """One append-only account history. Only the last sealed generation is usable."""

    def __init__(self, route, plan, *, begin=False, recover=False, cold=False):
        self.plan, self.witnesses = plan, route._witnesses
        proof._require(type(plan) is Plan and type(plan.generation) is int and plan.generation > 0
                       and (plan.reserves is not None) == (len(self.witnesses) == 2))
        self.raw = _read(plan)
        self.reviews = tuple(w.review(plan.account) for w in self.witnesses)
        proof._require(all(type(r) is Review and r.head == _hash(self.raw) for r in self.reviews))
        events = [json.loads(line) for line in self.raw.splitlines()]
        self.history = [data for _, state, data in events if state == "pending"]
        self.last = events[-1] if events else None
        self.closed = {g: data[1] for g, state, data in events if state == "sealed" or state in _TERMINAL}
        # A session can span several rollovers, including a reused destination.
        # New approvals must never hide a previously revoked right in that chain.
        start = 1 + max((g for g, state, _ in events if state in _TERMINAL), default=0)
        self.required = range(start if plan.reserves is None else plan.generation, plan.generation + 1)
        self.record = None
        self.allocations = {}
        self.origin = tuple(self.history[0][3]) if self.history else _directory(plan.home)
        if not cold:
            proof._require(_directory(plan.home) == self.origin)
        if begin:
            proof._require(plan.generation == len(self.history) + 1
                           and (not self.last or self.last[1] == "sealed" or self.last[1] in _TERMINAL))
            self.history.append(_binding(plan, self.origin))
        else:
            allowed = ("paused", "allocated") if recover else ("sealed",)
            proof._require(self.last and self.last[0] == plan.generation and self.last[1] in allowed
                           and _plan(self.history[-1]) == plan)
        if recover:
            for g, state, data in events:
                if g == plan.generation and state == "paused":
                    self.record = data
                if g == plan.generation and state == "allocated":
                    self.allocations[Path(data[0])] = data[1]
            proof._require(self.record is not None)
        self.identity = _statement(self.history[-1])
        # Only memoize JSON bytes, keyed by the full name and all eight
        # freshly read fields. Keep synthetic names local to this journal.
        self._encode = lru_cache(maxsize=1024)(_entry)
        self.cold = cold
        self.check()
        if begin:
            proof._require(all(not os.listdir(path) for path in _roots(plan)))

    def check(self):
        plan = self.plan
        proof._require(all(w.review(plan.account) == review and review.revoked.isdisjoint(self.required)
                           for w, review in zip(self.witnesses, self.reviews, strict=True)))
        if not self.cold:
            proof._require(_directory(plan.home) == self.origin)
        roots = {plan.ledger.parent: _directory(plan.ledger.parent)}
        for generation, binding in enumerate(self.history, 1):
            old = _plan(binding)
            proof._require(old.generation == generation and old.account == plan.account
                           and old.home == plan.home and old.ledger == plan.ledger
                           and (old.reserves is None) == (plan.reserves is None)
                           and _binding(old, self.origin) == binding
                           and all(r.approved.get(generation) == _statement(binding) for r in self.reviews))
            # Even a partial tree must still be a safe subtree of its
            # attested root before writing or issuing recovery commands.
            residue = _residue(old, self._encode)
            if generation in self.closed:
                proof._require(residue == self.closed[generation])
            for path, identity in binding[6][1:]:
                proof._require(Path(path) not in roots)
                roots[Path(path)] = tuple(identity)
        # Reject aliases and overlap in both directions, including old or unused roots.
        proof._require(len(set(roots.values())) == len(roots) and self.origin not in roots.values())
        for path, identity in roots.items():
            restore._separate(path, self.origin, *(i for i in roots.values() if i != identity))
        if not self.cold:
            restore._separate(plan.home, *roots.values())
        if self.record is not None:
            proof._require(self._record_id() == self.record)
        for stage, identity in self.allocations.items():
            destination = _stages(plan)[stage]
            # An exclusive publication can have taken effect just before a
            # crash. Accept the exact same directory at one of its two names.
            names = [p for p in (stage, destination) if p is not None and p.exists()]
            proof._require(len(names) == 1 and list(_directory(names[0])) == identity)
        proof._require(_read(plan) == self.raw)

    def allocated(self, path):
        proof._require(path in _stages(self.plan) and path not in self.allocations)
        self.allocations[path] = list(_directory(path))
        self.append("allocated", [str(path), self.allocations[path]])

    def _record_id(self):
        with ExitStack() as stack:
            tree = inv._Tree(self.plan.scratch, stack)
            info = tree.info(Path(pause._RECORD))
            proof._require(info and stat.S_ISREG(info.st_mode))
            return list(_id(info))

    def bind_record(self):
        self.record = self._record_id()
        self.append("paused", self.record)

    def append(self, state, data):
        self.check()
        plan = self.plan
        event = proof._json([plan.generation, state, data]) + b"\n"
        with ExitStack() as stack:
            tree = inv._Tree(plan.ledger.parent, stack)
            fd = os.open(plan.ledger.name, os.O_APPEND | os.O_WRONLY | os.O_NOFOLLOW,
                         dir_fd=tree.directory(Path()))
            stack.callback(os.close, fd)
            info = os.fstat(fd)
            proof._require(_id(info) == tuple(self.history[-1][5]) and info.st_nlink == 1
                           and info.st_size == len(self.raw) and os.write(fd, event) == len(event))
            os.fsync(fd)
        self.raw += event
        head = _hash(self.raw)
        # A torn line, lost update or only one witness advancing is a hard stop.
        for witness, expected in zip(self.witnesses, self.reviews, strict=True):
            proof._require(witness.advance(plan.account, expected, head) is True)
        self.reviews = tuple(replace(review, head=head) for review in self.reviews)
        self.check()

    def start(self):
        self.append("pending", self.history[-1])

    def close(self, state):
        proof._require(state in _TERMINAL)
        self.append(state, [None, _residue(self.plan)])

    def seal(self, *issuers):
        records = []
        for issuer in issuers:
            grant = issuer.current(self.plan.account)
            proof._require(grant.generation == self.plan.generation)
            records.append(_grant_record(grant))
        self.append("sealed", [records, _residue(self.plan)])


class _Issuer:
    """Stage primitive CAS calls in memory. Only the journal seal makes them durable."""

    def __init__(self, journal, grant):
        self.journal, self.grant = journal, grant
        self.previous = None

    def current(self, account):
        # Never export a live private grant to a detached ordinary rehearsal.
        proof._require(self.journal.cold or scope.identity() == self.journal.identity)
        self.journal.check()
        proof._require(account == self.grant.account)
        return self.grant

    def suspend(self, current, candidate):
        plan = self.journal.plan
        proof._require(current == self.current(plan.account) and self.previous is None
                       and current.generation + 1 == plan.generation and candidate == plan.profiles)
        self.journal.start()  # durable revocation before stopping or writing
        self.previous = current.destination
        self.grant = replace(current, generation=plan.generation, destination=candidate,
                             evidence=None, digest=None)
        return True

    def select(self, pending, selected):
        proof._require(pending == self.current(pending.account) and self.previous is not None
                       and selected in (self.previous, pending.destination))
        self.previous = None
        self.grant = replace(pending, destination=selected)
        return True

    def complete(self, pending, evidence, digest):
        proof._require(pending == self.current(pending.account) and self.previous is None
                       and pending.evidence is pending.digest is None
                       and digest == proof._digest(pending, evidence))
        self.grant = replace(pending, evidence=evidence, digest=digest)
        return True


def _issuers(journal, *, sealed=False):
    plan = journal.plan
    grants = [proof.Grant(plan.account, plan.generation, journal.origin, plan.profiles)]
    if plan.reserves is not None:
        # Both independent witnesses attested the entire frozen synthetic pair.
        grants.append(keep.LabGrant(plan.account, plan.generation, journal.origin, plan.reserves,
                                     parent_id=_directory(plan.reserves.parent),
                                     synthetic_frozen=True, protected_storage=True))
    if sealed:
        grants = [replace(g, destination=Path(path), evidence=bytes.fromhex(data),
                          digest=bytes.fromhex(digest))
                  for g, (path, data, digest) in zip(grants, journal.last[2][0], strict=True)]
    return tuple(_Issuer(journal, grant) for grant in grants)


def _pair(plan, issuers):
    return paired.Pair(plan.account, plan.generation, plan.profiles, plan.reserves, *issuers)


class Route:
    """Explicit lab entry. Supply two independent witnesses for paired preservation."""

    def __init__(self, witness: Witness, reserve_witness: Witness | None = None):
        self._witnesses = (witness,) if reserve_witness is None else (witness, reserve_witness)
        if witness is reserve_witness:
            raise Refused("private-copy-refused")

    def capture(self, plan: Plan, manager: pause.SimulatedManager) -> Session:
        with _errors():
            proof._require(plan.reserves is None)
            journal = _Journal(self, plan, begin=True)
            proof._require(not journal.last or journal.last[1] in _TERMINAL)
            journal.start()
            owner, = _issuers(journal)
            with scope.protecting(journal):
                trial = catchup.VerifiedRehearsal(plan.home, plan.scratch, manager, plan.profiles,
                                                 account=plan.account, generation=plan.generation,
                                                 authority=owner)
                journal.seal(owner)
            return Session(self, trial, owner)

    def preserve(self, plan: Plan, manager: pause.SimulatedManager) -> keep.Preservation:
        with _errors():
            proof._require(plan.reserves is not None)
            journal = _Journal(self, plan, begin=True)
            journal.start()
            issuers = _issuers(journal)
            with scope.protecting(journal):
                result = _pair(plan, issuers).preserve(plan.home, plan.scratch, manager)
                journal.seal(*issuers)
            return result

    def reverify(self, plan: Plan):
        with _errors():
            journal = _Journal(self, plan, cold=True)
            issuers = _issuers(journal, sealed=True)
            if plan.reserves is not None:
                return _pair(plan, issuers).reverify()
            owner, = issuers
            return proof.reverify_restoration(owner.grant.destination, account=plan.account,
                                              generation=plan.generation, authority=owner)

    def recover_pause(self, plan: Plan, manager: pause.SimulatedManager):
        with _errors():
            journal = _Journal(self, plan, recover=True)
            recover = pause.recover_pause if plan.reserves is None else paired.recover_pause
            with scope.protecting(journal):
                recover(plan.home, plan.scratch, manager)
            journal.close("recovered")


class Session:
    """Only a live initial rehearsal can catch up. No reconstruction from a path."""

    def __init__(self, route, trial, owner):
        self._route, self._trial, self._owner = route, trial, owner

    def _next(self, plan, *, final=False):
        old = self._owner.journal
        proof._require(plan.reserves is None and plan.generation == old.plan.generation + 1
                       and plan.ledger == old.plan.ledger and plan.account == old.plan.account
                       and plan.home == old.plan.home)
        journal = _Journal(self._route, plan, begin=True)
        proof._require(journal.raw == old.raw and journal.last[1] == "sealed"
                       and self._trial._authority is self._owner
                       and self._owner.grant.generation == old.plan.generation
                       and journal.last[2][0] == [_grant_record(self._owner.grant)])
        if final:
            # Refuse an already prepared layout before consuming the old seal.
            proof._require(catchup._binding(plan.home) == self._trial._binding)
        self._owner.journal = journal
        self._trial._scratch = plan.scratch
        return journal

    def catchup(self, plan: Plan):
        with _errors():
            journal = self._next(plan)
            with scope.protecting(journal):
                self._trial.rehearse_catchup(self._trial.current, plan.profiles)
                journal.seal(self._owner)
            return self._route.reverify(plan)

    def rehearse(self, plan: Plan, read_only: Callable[[], None]) -> None:
        """Consume this session for one observation. Never publish or rotate a grant."""
        with _errors():
            proof._require(callable(read_only))
            journal = self._next(plan, final=True)
            with scope.protecting(journal):
                # The last sealed grant stays in memory during the comparison.
                # All cold readers are excluded from pending onwards.
                journal.start()

                def observe():
                    proof._require(scope.identity() == journal.identity and journal.record is not None
                                   and set(journal.allocations) == {plan.scratch / ".snapshot"}
                                   and set(os.listdir(plan.scratch)) == {pause._RECORD, ".snapshot"}
                                   and not os.listdir(plan.profiles.parent))
                    before = _residue(plan)
                    journal.check()
                    read_only()
                    proof._require(_residue(plan) == before)

                handoff.rehearse(self._trial, self._trial.current, observe)

    def rehearse_preparation(self, plan: Plan) -> None:
        """Consume one observation at the installer boundary. Never call enable."""
        from . import migration_preparation as preparation

        with _errors():
            manager = self._trial._manager
            proof._require(callable(getattr(manager, "inspect", None)))
            preparation._account(plan.home)
            self.rehearse(plan, lambda: preparation._observe(plan.home, manager))
