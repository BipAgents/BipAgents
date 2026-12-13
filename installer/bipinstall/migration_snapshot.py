"""Rehearse the database part of an offline migration, never activate it.

The caller supplies a frozen managed home and a trusted, protected scratch
directory outside it. This stage neither stops writers nor establishes
ownership. No live SQLite connection is ever opened against the source.
"""
from __future__ import annotations

import hashlib
import os
import sqlite3
import stat
from contextlib import ExitStack, closing, contextmanager
from dataclasses import dataclass, field
from pathlib import Path

from . import migration_copy_scope as scope
from . import migration_inventory as inv


class SnapshotError(Exception):
    """Opaque reason, never a path or a database value."""


@dataclass(frozen=True)
class Snapshot:
    root: Path = field(repr=False)
    inventory: inv.Inventory


def _sidecar(path, suffix):
    return path.with_name(path.name + suffix)


def _plan(tree, roots):
    # Pin all sources, including absent files, before copying the first byte.
    paths = [(inv._DATA / "bridge.db", False)]
    paths.extend((path, agent is None) for path, _, agent in inv._stores(roots))
    result = []
    for path, optional in paths:
        main = tree.info(path)
        wal = tree.info(_sidecar(path, "-wal"))
        shm = tree.info(_sidecar(path, "-shm"))
        inv._check(not tree.info(_sidecar(path, "-journal")), "journal")
        inv._check(not shm or (wal and stat.S_ISREG(shm.st_mode)), "journal")
        if not main and optional and not wal:
            continue
        inv._check(main and stat.S_ISREG(main.st_mode), "missing-file")
        inv._check(not wal or stat.S_ISREG(wal.st_mode), "journal")
        result.append((path, bool(wal and wal.st_size)))
    return result


def _write(path, data):
    scope.check()
    with os.fdopen(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "wb") as stream:
        stream.write(data)


def _copy(tree, path, target, has_wal):
    scope.check()
    target.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    _write(target, tree.read(path, inv._MAX_DB))
    if not has_wal:
        return
    wal = tree.read(_sidecar(path, "-wal"), inv._MAX_DB)
    size = len(wal)
    _write(_sidecar(target, "-wal"), wal)
    del wal
    # SQLite reconstructs its own index. Never transfer -shm locks. SQLite
    # normally ignores a torn or stale tail. Refuse it instead of silently
    # accepting a consistent but older image. Only the scratch copy changes.
    scope.check()
    with closing(sqlite3.connect(target.as_uri() + "?mode=rw", uri=True, timeout=0)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("PRAGMA temp_store=MEMORY")
        page = db.execute("PRAGMA page_size").fetchone()[0]
        pages = db.execute("PRAGMA page_count").fetchone()[0]
        inv._check(0 < pages * page <= inv._MAX_DB, "database-size")
        busy, frames, done = db.execute("PRAGMA wal_checkpoint(PASSIVE)").fetchone()
        inv._check(not busy and frames == done and frames > 0
                   and size == 32 + frames * (24 + page), "journal")
        inv._check(db.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone() == (0, 0, 0), "journal")


def _profile_plan(tree, roots):
    # Include the gateway even if its own optional state.db does not exist.
    # No bridge credentials, vault, environment, executable skills or prompt caches.
    def walk(folder):
        for name in sorted(tree.children(folder)):
            path = folder / name
            info = tree.info(path)
            inv._check(info, "changed")
            if stat.S_ISDIR(info.st_mode):
                yield from walk(path)
            else:
                yield path

    for store, _, _ in inv._stores(roots):
        folder = store.parent
        for name in ("config.yaml", "SOUL.md"):
            path = folder / name
            info = tree.info(path)
            if info:
                inv._check(stat.S_ISREG(info.st_mode), "profile-config")
                yield path
        for name in ("memories", "knowledge", "uploads"):
            yield from walk(folder / name)


def _digest(stream, size, output=None):
    digest = hashlib.sha256()
    remaining = size
    while remaining:
        chunk = stream.read(min(remaining, 1024 * 1024))
        inv._check(chunk, "changed")
        if output is not None:
            output.write(chunk)
        digest.update(chunk)
        remaining -= len(chunk)
    inv._check(not stream.read(1), "changed")
    return digest.digest()


def _copy_profile_file(tree, path, target):
    scope.check()
    target.parent.mkdir(parents=True, mode=0o700, exist_ok=True)
    with tree.open_regular(path) as (source, info):
        mode = info.st_mode & 0o600
        inv._check(mode & 0o400, "file-mode")
        scope.check()
        with os.fdopen(os.open(target, os.O_CREAT | os.O_EXCL | os.O_WRONLY, mode), "wb") as out:
            digest = _digest(source, info.st_size, out)
        return mode, info.st_size, digest


def _prepare(home, scratch, stack, include_profile_files):
    inv._check(scratch.is_absolute() and scratch.resolve(strict=True) == scratch
               and not scratch.is_relative_to(home), "staging")
    parent = scratch.stat()
    inv._check(stat.S_ISDIR(parent.st_mode) and parent.st_uid == os.geteuid()
               and not parent.st_mode & 0o077, "staging")
    tree = inv._Tree(home, stack)
    doc = inv._managed_config(tree)
    inv._check(doc is not None, "personal-hermes")
    roots = inv._layout(tree, doc)
    plan = _plan(tree, roots)
    files = list(_profile_plan(tree, roots)) if include_profile_files else []
    root = Path(stack.enter_context(scope.temporary(scratch, snapshot=True)))
    for path, has_wal in plan:
        _copy(tree, path, root / path, has_wal)
    copies = {path: _copy_profile_file(tree, path, root / path) for path in files}
    # Reopen the standalone images through the original cold reader. This
    # independently checks integrity, ownership and inter-database references.
    restored = inv._Tree(root, stack)
    sources = inv._observe(restored, doc, roots)
    for path, (mode, size, digest) in copies.items():
        with restored.open_regular(path) as (stream, info):
            inv._check(stat.S_IMODE(info.st_mode) == mode and info.st_size == size
                       and _digest(stream, size) == digest, "file-verification")
    restored.recheck()
    tree.recheck()
    return Snapshot(root, inv.Inventory("managed", None, sources))


@contextmanager
def snapshot_databases(home: Path, scratch: Path, *, include_profile_files: bool = False):
    """Expose disposable standalone databases only after the entire set passes."""
    with ExitStack() as stack:
        try:
            snapshot = _prepare(home, scratch, stack, include_profile_files)
        except inv._Refusal as exc:
            raise SnapshotError(exc.args[0]) from None
        except sqlite3.Error:
            raise SnapshotError("database") from None
        except (OSError, ValueError, OverflowError, RecursionError, MemoryError):
            raise SnapshotError("unreadable") from None
        yield snapshot
