"""Offline restore rehearsal for a frozen, managed installer home.

Keep the reference in trusted memory, separate from the disposable snapshot.
The caller supplies protected, exclusive scratch and destination parents. No
external ownership claim, service operation or activation decision is made.
"""
from __future__ import annotations

import ctypes
import operator
import os
import shutil
import sqlite3
import stat
import sys
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
from pathlib import Path

from . import migration_copy_scope as scope
from . import migration_inventory as inv
from . import migration_snapshot as ms


class RestoreError(Exception):
    """Opaque failure code. Do not report paths, hashes or SQLite values."""


@dataclass(frozen=True, repr=False)
class Reference:
    """Trusted in-process evidence only. Never load from the directory under test."""
    inventory: inv.Inventory
    roots: tuple[tuple[Path, tuple[str, ...]], ...]
    databases: tuple[Path, ...]
    profiles: tuple[tuple[Path, int, int, bytes], ...]
    home_id: tuple[int, int]
    snapshot_stamp: tuple
    entries: tuple[tuple[Path, tuple], ...]


@contextmanager
def _errors():
    try:
        yield
    except (inv._Refusal, ms.SnapshotError) as exc:
        raise RestoreError(exc.args[0]) from None
    except sqlite3.Error:
        raise RestoreError("database") from None
    except (OSError, ValueError, OverflowError, RecursionError, MemoryError):
        raise RestoreError("unreadable") from None


def _private(tree):
    current = os.fstat(tree.directory(Path()))
    inv._check(current.st_uid == os.geteuid() and stat.S_IMODE(current.st_mode) == 0o700
               and os.path.samestat(current, tree.home.lstat()), "private-directory")


def _separate(path, *excluded):
    # Compare filesystem identities too, including on case-insensitive volumes.
    for folder in (path, *path.parents):
        info = folder.lstat()
        inv._check((info.st_dev, info.st_ino) not in excluded, "overlap")


def _entries(tree, folder=Path(), *, child=operator.truediv):
    # Enumerate even empty directories and unexpected sidecars. Do not follow links.
    for name in sorted(os.listdir(tree.directory(folder))):
        path = child(folder, name)
        info = tree.info(path)
        inv._check(info, "changed")
        yield path, inv._stamp(info)
        if stat.S_ISDIR(info.st_mode):
            yield from _entries(tree, path, child=child)


def _profile(tree, path):
    with tree.open_regular(path) as (stream, info):
        return path, info.st_mode & 0o600, info.st_size, ms._digest(stream, info.st_size)


def _verify(tree, ref, *, snapshot=False):
    _private(tree)
    expected = {p: 0o600 for p in ref.databases}
    expected.update((path, mode) for path, mode, _, _ in ref.profiles)
    directories = {parent for path in expected for parent in path.parents if parent != Path()}
    for path, _ in _entries(tree):
        info = tree.info(path)
        mode = stat.S_IMODE(info.st_mode)
        if stat.S_ISDIR(info.st_mode):
            inv._check(path in directories, "unexpected-directory")
            directories.remove(path)
            # mkdir(parents=True) in the snapshot may leave intermediate dirs
            # 0755 under a 0700 root. Every restored directory must be 0700.
            inv._check((mode & ~0o055 if snapshot else mode) == 0o700, "directory-mode")
        else:
            inv._check(mode == expected.pop(path, None) and mode in (0o400, 0o600), "file-mode")
    inv._check(not expected and not directories, "incomplete")
    for record in ref.profiles:
        inv._check(_profile(tree, record[0]) == record, "profile-integrity")
    agents = {name for _, names in ref.roots for name in names}
    sources = inv._observe(tree, {"agents": agents}, dict(ref.roots))
    inventory = inv.Inventory("managed", None, sources)
    inv._check(inventory == ref.inventory, "database-integrity")
    tree.recheck()
    return inventory


@contextmanager
def prepare_restore(home: Path, scratch: Path):
    """Yield (snapshot, reference) only after checking the full, frozen input."""
    with ExitStack() as stack:
        with _errors():
            source = inv._Tree(home, stack)
            home_id = source.owner.st_dev, source.owner.st_ino
            _private(inv._Tree(scratch, stack))
            _separate(scratch, home_id)
            doc = inv._managed_config(source)
            inv._check(doc is not None, "personal-hermes")
            roots = inv._layout(source, doc)
            # Bind every optional file and its contents before snapshot creation.
            # Databases need the post-WAL evidence from snapshot_databases.
            databases = tuple(path for path, _ in ms._plan(source, roots))
            profiles = tuple(_profile(source, path) for path in ms._profile_plan(source, roots))
            snap = stack.enter_context(ms.snapshot_databases(home, scratch, include_profile_files=True))
            layout = tuple((root, tuple(sorted(names))) for root, names in roots.items())
            with ExitStack() as checks:
                tree = inv._Tree(snap.root, checks)
                _private(tree)
                ref = Reference(snap.inventory, layout, databases, profiles, home_id,
                                inv._stamp(tree.owner), tuple(_entries(tree)))
                _verify(tree, ref, snapshot=True)
            source.recheck()
        yield snap, ref


def verify_restoration(destination: Path, reference: Reference) -> inv.Inventory:
    """Verify from scratch, even after both the snapshot and original are gone."""
    with _errors(), ExitStack() as stack:
        _private(inv._Tree(destination.parent, stack))
        tree = inv._Tree(destination, stack)
        _separate(destination, reference.home_id, reference.snapshot_stamp[:2])
        return _verify(tree, reference)


def _transfer(source, stage, entries):
    # All names came from re-enumerating the pinned snapshot. Create each
    # component exclusively relative to a pinned directory, including parents.
    with ExitStack() as stack:
        target = inv._Tree(stage, stack)
        _private(target)
        for path, _ in entries:
            scope.check()
            parent = target.directory(path.parent)
            if stat.S_ISDIR(source.info(path).st_mode):
                os.mkdir(path.name, 0o700, dir_fd=parent)
                target.directory(path)
                continue
            with source.open_regular(path) as (stream, info):
                flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
                fd = os.open(path.name, flags, info.st_mode & 0o600, dir_fd=parent)
                with os.fdopen(fd, "wb") as out:
                    shutil.copyfileobj(stream, out, length=1024 * 1024)


def _publish(parent_fd, holder, staged, name):
    # Keep the verified descriptors alive up to publication. Check the name
    # inside the private temporary directory still denotes the verified tree.
    scope.check()
    staged.recheck()
    holder.recheck()
    stage_fd = holder.directory(Path())
    stage_name = staged.home.name
    info = os.stat(stage_name, dir_fd=stage_fd, follow_symlinks=False)
    inv._check(inv._stamp(info) == inv._stamp(staged.owner), "changed")
    # Plain rename can silently replace an empty directory created by a
    # competing writer. Require a single no-replace operation or fail closed.
    libc = ctypes.CDLL(None)
    if sys.platform == "darwin":
        rename = getattr(libc, "renameatx_np", None)
        flag = 0x4  # RENAME_EXCL
    elif sys.platform == "linux":
        rename = getattr(libc, "renameat2", None)
        flag = 1  # RENAME_NOREPLACE
    else:
        rename = None
    inv._check(rename is not None, "exclusive-rename")
    rename.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint]
    if rename(stage_fd, os.fsencode(stage_name), parent_fd, os.fsencode(name), flag):
        raise RestoreError("exclusive-rename")


def _snapshot_tree(snapshot, reference, stack):
    source = inv._Tree(snapshot.root, stack)
    _private(source)
    inv._check(inv._stamp(source.owner) == reference.snapshot_stamp, "snapshot-identity")
    entries = tuple(_entries(source))
    inv._check(entries == reference.entries, "changed")
    return source


def restore_profiles(snapshot: ms.Snapshot, reference: Reference, destination: Path) -> inv.Inventory:
    """Publish a new independent directory only after a complete cold verification."""
    with _errors(), ExitStack() as stack:
        inv._check(snapshot.inventory == reference.inventory and snapshot.inventory.origin == "managed"
                   and snapshot.inventory.issue is None and not snapshot.inventory.activation_allowed, "origin")
        source = _snapshot_tree(snapshot, reference, stack)
        inv._check(destination.name and destination.name != "..", "destination")
        parent = inv._Tree(destination.parent, stack)
        _private(parent)
        _separate(destination.parent, reference.home_id, reference.snapshot_stamp[:2])
        inv._check(parent.info(Path(destination.name)) is None, "destination-exists")
        with scope.temporary(destination.parent) as tmp:
            stage = Path(tmp) / "tree"
            stage.mkdir(mode=0o700)
            scope.allocated(stage)
            holder = inv._Tree(Path(tmp), stack)
            _private(holder)
            _transfer(source, stage, reference.entries)
            staged = inv._Tree(stage, stack)
            inventory = _verify(staged, reference)
            source.recheck()
            _private(parent)
            _publish(parent.directory(Path()), holder, staged, destination.name)
        return inventory
