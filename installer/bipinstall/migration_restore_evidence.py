"""Offline restore evidence. Only a trusted external manager can commit a grant.

The supervisor supplies the account, generation and exclusive physical paths.
Never discover the authority or enroll an account from the restored tree.
"""
from __future__ import annotations

import hashlib
import json
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass, replace
from pathlib import Path
from typing import Protocol

from . import migration_inventory as inv
from . import migration_restore as restore
from . import migration_pause as pause
from .migration_snapshot import Snapshot


@dataclass(frozen=True, repr=False)
class Grant:
    """Independent, current authorization. Both optional fields absent means pending."""
    account: str
    generation: int
    home_id: tuple[int, int]
    destination: Path
    evidence: bytes | None = None
    digest: bytes | None = None


class Reader(Protocol):
    def current(self, account: str) -> Grant | None:
        """Read fresh. Return None on forget, revocation or absence. Protect digest."""
        ...


class Issuer(Reader, Protocol):
    def complete(self, pending: Grant, evidence: bytes, digest: bytes) -> bool:
        """Atomically persist both fields only if pending is still exactly current."""
        ...


@contextmanager
def _opaque():
    try:
        yield
    except Exception:
        # Even a manager exception may carry sensitive data.
        raise restore.RestoreError("restore-evidence") from None


def _require(condition):
    if not condition:
        raise restore.RestoreError("restore-evidence")


def _check_scope(authority, account, generation, destination):
    _require(type(account) is str and account.strip() and type(generation) is int and generation > 0)
    grant = authority.current(account)
    _require(isinstance(grant, Grant) and grant.account == account
             and type(grant.generation) is int and grant.generation == generation
             and grant.destination == destination)
    return grant


def _current(authority, account, generation, destination):
    grant = _check_scope(authority, account, generation, destination)
    # A specialized grant (such as spare preservation) is not a restore right.
    _require(type(grant) is Grant)
    return grant


def _json(value):
    return json.dumps(value, separators=(",", ":"), allow_nan=False).encode("ascii")


def _digest(grant, evidence):
    # The protected digest, not a checksum found beside the data, is the anchor.
    scope = ["bipagents/restore/1", grant.account, grant.generation, grant.home_id, str(grant.destination)]
    return hashlib.sha256(_json(scope) + evidence).digest()


def _encode(ref, identity):
    _require(ref.inventory.origin == "managed" and ref.inventory.issue is None
             and not ref.inventory.activation_allowed)
    return _json([
        identity,
        [[s.kind, s.size, s.sha256, s.schema, s.counts] for s in ref.inventory.sources],
        [[str(path), names] for path, names in ref.roots],
        [str(path) for path in ref.databases],
        [[str(path), mode, size, digest.hex()] for path, mode, size, digest in ref.profiles],
        ref.home_id, ref.snapshot_stamp,
        [[str(path), stamp] for path, stamp in ref.entries],
    ])


def _relative(name):
    path = Path(name)
    _require(path.parts and not path.anchor and ".." not in path.parts and "\0" not in name)
    return path


def _decode(grant):
    data = grant.evidence
    _require(type(data) is bytes and type(grant.digest) is bytes and _digest(grant, data) == grant.digest)
    identity, sources, roots, databases, profiles, home, snapshot, entries = json.loads(data)
    _require(tuple(home) == grant.home_id)
    inventory = inv.Inventory("managed", None, tuple(
        inv.Source(kind, size, sha, schema, tuple((name, n) for name, n in counts))
        for kind, size, sha, schema, counts in sources))
    ref = restore.Reference(
        inventory, tuple((_relative(p), tuple(names)) for p, names in roots),
        tuple(_relative(p) for p in databases),
        tuple((_relative(p), mode, size, bytes.fromhex(sha)) for p, mode, size, sha in profiles),
        tuple(home), tuple(snapshot), tuple((_relative(p), tuple(stamp)) for p, stamp in entries))
    _require(_encode(ref, identity) == data)
    return ref, identity


@contextmanager
def _inspect(destination, ref):
    # Pin the published objects across the public cold check. Even a byte-for-byte
    # replacement at the same path must not inherit the original authorization.
    with ExitStack() as stack:
        tree = inv._Tree(destination, stack)
        root = inv._stamp(tree.owner)
        stamps = [inv._stamp(tree.info(path)) for path, _ in ref.entries]
        inventory = restore.verify_restoration(destination, ref)

        def unchanged():
            tree.recheck()
            _require(inv._stamp(destination.lstat()) == root)

        unchanged()
        yield inventory, hashlib.sha256(_json([root, stamps])).hexdigest()
        unchanged()  # Keep the pins through the last call to the manager.


def restore_with_evidence(snapshot: Snapshot, reference: restore.Reference, destination: Path,
                          *, account: str, generation: int, authority: Issuer) -> inv.Inventory:
    """Use only the pair from prepare_restore. No adoption of an existing copy."""
    with _opaque():
        grant = _current(authority, account, generation, destination)
        _require(grant.home_id == reference.home_id and grant.evidence is None and grant.digest is None)
        restore.restore_profiles(snapshot, reference, destination)
        with _inspect(destination, reference) as (inventory, identity):
            evidence = _encode(reference, identity)
            digest = _digest(grant, evidence)
            _require(authority.complete(grant, evidence, digest) is True)
            committed = _current(authority, account, generation, destination)
            _require(committed == replace(grant, evidence=evidence, digest=digest))
            return inventory


def reverify_restoration(destination: Path, *, account: str, generation: int,
                         authority: Reader) -> inv.Inventory:
    """Read only. No fallback to a local manifest, prior generation or reissuance."""
    with _opaque():
        grant = _current(authority, account, generation, destination)
        reference, expected = _decode(grant)
        with _inspect(destination, reference) as (inventory, identity):
            _require(identity == expected and _current(authority, account, generation, destination) == grant)
            return inventory


def rehearse_with_evidence(home: Path, scratch: Path, manager: pause.SimulatedManager,
                           destination: Path, *, account: str, generation: int,
                           authority: Issuer) -> inv.Inventory:
    """Check independent authority before touching services, then at transfer and cold read."""
    with _opaque():
        pending = _current(authority, account, generation, destination)
        source = home.lstat()
        _require(pending.home_id == (source.st_dev, source.st_ino)
                 and pending.evidence is None and pending.digest is None)
    with pause._capture_for_restore(home, scratch, manager, destination) as (snapshot, ref):
        restore_with_evidence(snapshot, ref, destination, account=account, generation=generation,
                              authority=authority)
    return reverify_restoration(destination, account=account, generation=generation, authority=authority)
