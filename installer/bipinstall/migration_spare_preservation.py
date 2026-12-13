"""Conserve ambiguous hub profiles from an already frozen synthetic 1.2 home.

Only an independent lab supervisor may attest the fixture, exclusive private
storage and current generation. The copy contains sensitive opaque bytes.
Never install it, follow a route from it or use this as an exclusion decision.
"""
from __future__ import annotations

import hashlib
import os
import re
import stat
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass, field, replace
from pathlib import Path

from . import migration_copy_scope as scope
from . import migration_inventory as inv
from . import migration_restore as restore
from . import migration_restore_evidence as proof
from . import migration_spares as spares


@dataclass(frozen=True, repr=False, kw_only=True)
class LabGrant(proof.Grant):
    """External attestation. No enrollment, discovery or fallback in this module."""
    parent_id: tuple[int, int]
    synthetic_frozen: bool
    protected_storage: bool


@dataclass(frozen=True)
class Preservation:
    activation_allowed: bool = field(default=False, init=False)


class PreservationError(Exception):
    """Only fixed reason codes may leave the lab."""


@contextmanager
def _errors():
    try:
        yield
    except inv._Refusal as exc:
        raise PreservationError(exc.args[0]) from None
    except Exception:
        raise PreservationError("preservation-failed") from None


def _grant(authority, account, generation, destination):
    try:
        with proof._opaque():
            grant = proof._check_scope(authority, account, generation, destination)
    except restore.RestoreError:
        raise inv._Refusal("authorization") from None
    inv._check(type(grant) is LabGrant and grant.synthetic_frozen is True, "fixture-proof")
    inv._check(grant.protected_storage is True, "support")
    inv._check(isinstance(destination, Path) and re.fullmatch(r"[a-z][a-z0-9_-]{0,63}", destination.name),
               "destination")
    return grant


def _parent(grant, stack):
    parent = inv._Tree(grant.destination.parent, stack)
    restore._private(parent)
    inv._check(inv._stamp(parent.owner)[:2] == grant.parent_id, "support")
    restore._separate(parent.home, grant.home_id)
    return parent


def _stable(tree):
    tree.recheck()
    with ExitStack() as stack:
        current = inv._Tree(tree.home, stack)
        inv._check(inv._stamp(current.owner) == inv._stamp(tree.owner), "changed")


def _candidates(tree):
    doc = spares._preflight(tree)
    pooled, external = spares._pool(tree, doc)
    inv._check(not external and not tree.info(inv._DATA / "browsers"), "external-resources")
    if pooled:
        place = doc.get("place", {})
        inv._check(isinstance(place, dict), "pool-policy")
        wanted = place.get("spare_agents", 3 if doc.get("cloud") else 0)
        inv._check(type(wanted) is int and len(pooled) <= wanted <= 10, "pool-policy")

    # A missing row is consistent with a take before publication. Include
    # every unassigned directory, even if its name looks nothing like a spare.
    agents = doc["agents"]
    declared = {name for name, agent in agents.items() if "space" not in agent}
    names = tree.children(spares._PROFILES) - declared
    inv._check(all(re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,63}", name)
                   and name != "default" and name not in agents for name in names), "identity")
    inv._check(pooled <= names, "stale-pool")
    roots = spares._roots(tree, doc, names)
    inv._check(names, "no-candidates")
    return names, roots, doc


def _selection(tree):
    names, roots, doc = _candidates(tree)
    spares._pin_databases(tree, roots, names)
    entries = _entries(tree, names)
    # Check populated histories against their folder, without ever allowing
    # an undeclared name in the bridge. A new profile may lack state.db.
    histories = {name for name in names if tree.info(spares._PROFILES / name / "state.db")}
    stores = roots | {inv._HUB: roots[inv._HUB] | histories}
    spares._databases(tree, stores, doc["agents"], set())
    return entries, roots


def _entries(tree, names):
    # Explicit parents for _transfer. Never copy the bridge configuration,
    # other accounts, declared profiles or executables outside the candidates.
    paths = [inv._HUB, spares._PROFILES]
    if tree.info(spares._POOL):
        paths.extend([inv._CONFIG.parent, inv._CONFIG, spares._POOL])
    for name in sorted(names):
        folder = spares._PROFILES / name
        paths.append(folder)
        paths.extend(path for path, _ in restore._entries(tree, folder))
    return [(path, inv._stamp(tree.info(path))) for path in paths]


def _content(tree, entries, *, source=False):
    # Compare every name, empty directory, private mode, size and byte stream.
    records = []
    for path, stamp in sorted(entries):
        info = tree.info(path)
        inv._check(info and inv._stamp(info) == stamp, "changed")
        mode = stat.S_IMODE(info.st_mode)
        if stat.S_ISDIR(info.st_mode):
            inv._check(mode & 0o7700 == 0o700 and (source or mode == 0o700), "directory-mode")
            records.append([str(path), "dir"])
        else:
            inv._check(mode & 0o400 and not mode & 0o7111 and (source or mode in (0o400, 0o600)),
                       "file-mode")
            inv._check(not path.name.casefold().endswith(("-wal", "-shm", "-journal")), "journal")
            if path.name.casefold() == ".env":
                inv._check(not mode & 0o077, "file-mode")
            _, private, size, digest = restore._profile(tree, path)
            records.append([str(path), private, size, digest.hex()])
    return hashlib.sha256(proof._json(records)).digest()


def _inspect(tree):
    restore._private(tree)
    entries = list(restore._entries(tree))
    content = _content(tree, entries)
    _stable(tree)
    return content, entries


def _evidence(tree, content, entries):
    # Only a domain tag and aggregate digest go to the protected supervisor.
    # No manifest to parse, no path or secret from a receipt to open.
    identity = [inv._stamp(tree.owner), [stamp for _, stamp in entries]]
    return b"spare-preservation/1\0" + hashlib.sha256(content + proof._json(identity)).digest()


def _publish_copy(source, parent, destination, entries, expected, check, stack):
    fd = parent.directory(Path())
    # The staging name cannot be a valid final name. No cleanup, reuse
    # or adoption after a failure, even if the rename already succeeded.
    stage = parent.home / ".incomplete"
    scope.check()
    os.mkdir(stage.name, 0o700, dir_fd=fd)
    scope.allocated(stage)
    holder = inv._Tree(parent.home, stack)
    restore._private(holder)
    restore._separate(holder.home, inv._stamp(source.owner)[:2])
    inv._check(os.path.samestat(holder.owner, parent.owner), "support")
    restore._transfer(source, stage, entries)
    staged = inv._Tree(stage, stack)
    content, objects = _inspect(staged)
    inv._check(content == expected, "copy-integrity")
    check()
    _stable(source)
    _stable(holder)
    restore._publish(fd, holder, staged, destination.name)

    published = inv._Tree(destination, stack)
    actual, final = _inspect(published)
    inv._check(os.path.samestat(published.owner, staged.owner) and final == objects
               and actual == expected, "copy-integrity")
    return published, _evidence(published, actual, final)


def preserve_spares(home: Path, destination: Path, *, account: str, generation: int,
                    authority: proof.Issuer) -> Preservation:
    """One attempt per empty dedicated parent. Leave interrupted copies untouched."""
    with _errors(), ExitStack() as stack:
        pending = _grant(authority, account, generation, destination)
        inv._check(pending.evidence is None and pending.digest is None, "already-confirmed")
        source = inv._Tree(home, stack)
        restore._private(source)
        inv._check(inv._stamp(source.owner)[:2] == pending.home_id, "origin")
        parent = _parent(pending, stack)
        restore._separate(home, pending.parent_id)
        fd = parent.directory(Path())
        inv._check(not os.listdir(fd), "destination-occupied")
        entries, _ = _selection(source)
        expected = _content(source, entries, source=True)

        def check():
            inv._check(_grant(authority, account, generation, destination) == pending, "authorization")

        check()
        _stable(source)
        _stable(parent)

        published, evidence = _publish_copy(source, parent, destination, entries, expected, check, stack)
        digest = proof._digest(pending, evidence)
        support = _parent(pending, stack)
        _stable(source)
        with proof._opaque():
            proof._require(authority.complete(pending, evidence, digest) is True)
        inv._check(_grant(authority, account, generation, destination)
                   == replace(pending, evidence=evidence, digest=digest), "authorization")
        _stable(published)
        _stable(support)
        _stable(source)
        return Preservation()


def reverify_spares(destination: Path, *, account: str, generation: int,
                    authority: proof.Reader) -> Preservation:
    """Cold read using the external confirmation alone, without the original."""
    with _errors(), ExitStack() as stack:
        grant = _grant(authority, account, generation, destination)
        inv._check(type(grant.evidence) is bytes and type(grant.digest) is bytes
                   and grant.digest == proof._digest(grant, grant.evidence), "unconfirmed")
        parent = _parent(grant, stack)
        tree = inv._Tree(destination, stack)
        restore._separate(destination, grant.home_id)
        inv._check(_evidence(tree, *_inspect(tree)) == grant.evidence, "copy-integrity")
        inv._check(_grant(authority, account, generation, destination) == grant, "authorization")
        _stable(tree)
        _stable(parent)
        return Preservation()
