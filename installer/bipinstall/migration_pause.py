"""Offline rehearsal only. No launcher, real manager, writes to the account or switch.

The simulated manager owns an exclusive, persistent start barrier. Its revision
counts *every* change, including brief departures from the observed state.
Neither of these guarantees can be inferred from two systemctl polls.
"""
from __future__ import annotations

import fcntl
import hashlib
import os
import stat
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
from fnmatch import fnmatchcase
from pathlib import Path
from typing import Protocol

from . import migration_copy_scope as copy_scope
from . import migration_inventory as inv
from . import migration_snapshot as snap
from . import migration_restore as restore
from . import space

_HUBS = {"hermes-gateway.service", "bipagents-hermes.service"}
_JOBS = {"bipagents-backup.service", "bipagents-backup-check.service", "bipagents-backup-thin.service",
         "bipagents-refresh-browser.service", "bipagents-update.service"}
_RECORD = "pause-v1"


class PauseError(Exception):
    """Opaque failure. Never infer permission to start from an exception."""


@dataclass(frozen=True)
class Unit:
    managed: bool
    loaded: bool
    description: str
    active: str
    sub: str
    job: bool
    main_pid: int
    control_pid: int
    kill_mode: str
    barrier: str | None


@dataclass(frozen=True)
class View:
    home: Path
    uid: int
    revision: int
    complete: bool  # all installed + loaded producers, positively identified
    units: dict[str, Unit]


class SimulatedManager(Protocol):
    def observe(self) -> View:
        """Include variants, collisions and generated units, even if inactive."""
        ...

    def apply(self, action: str, names: tuple[str, ...], token: str, revision: int) -> bool:
        """Compare and swap. Refuse stale revisions and foreign barriers.

        hold/release cover the whole set. While held, only the holder can
        stop/start one named unit. Each success advances the revision once.
        """
        ...


def _require(ok):
    if not ok:
        raise PauseError("unverified-pause")


def _scope(home, *, paired=False):
    # The cold inventory would reject a legitimate WAL. Reuse its ownership
    # and routing checks before any manager mutation, without opening SQLite.
    with ExitStack() as stack:
        tree = inv._Tree(home, stack)
        if paired:
            # Preservation only. Include every ambiguous directory in the
            # pause identity, never authorize one as a declared producer.
            from . import migration_spare_preservation as keep
            restore._private(tree)
            _, roots, doc = keep._candidates(tree)
        else:
            doc = inv._managed_config(tree)
            _require(doc is not None)
            roots = inv._layout(tree, doc)
        projects = {f"bipagents-space-{p.name}.service" for p in roots if p != inv._HUB}
        browsers = {f"bipagents-browser-{name}.service" for name in doc["agents"]}
        allowed = {space.BRIDGE, *_HUBS, *projects, *browsers, *_JOBS, *space.TIMERS}
        found = set()
        folder = space.units_dir(home).relative_to(home)
        quadlets = Path(".config/containers/systemd")
        for directory in (folder, quadlets):
            if not tree.info(directory.parent):
                continue
            for name in tree.children(directory):
                if directory == quadlets:
                    if not fnmatchcase(name, "bipagents-browser-*.container"):
                        continue
                    unit = name.removesuffix(".container") + ".service"
                elif (name == space.BRIDGE or name in space.TIMERS
                      or any(fnmatchcase(name, pat) for pat in space.GATED)
                      or name.startswith(("hermes-gateway", "bipagents-")) and name.endswith(".timer")):
                    unit = name
                else:
                    continue
                info = tree.info(directory / name)
                _require(unit in allowed and unit != space.MOUNTER and unit not in found
                         and info and stat.S_ISREG(info.st_mode) and info.st_size)
                found.add(unit)
        _require(space.BRIDGE in found and len(found & _HUBS) == 1 and projects <= found)
        for timer in found.intersection(space.TIMERS):
            if timer == "bipagents-backup.timer":
                _require({"bipagents-backup.service", "bipagents-backup-check.service"} <= found)
            else:
                _require(timer.removesuffix(".timer") + ".service" in found)
        # Directory times can change as a gateway closes its journals. Bind
        # identity, permissions and full stamps of the ownership evidence.
        evidence = [(str(p), s[:4] if s and stat.S_ISDIR(s[3]) else s)
                    for p, s in sorted(tree.seen.items())]
        owner = tree.owner
        identity = (str(home), owner.st_dev, owner.st_ino, owner.st_uid, evidence)
        if paired:
            identity = ("paired-preservation/1", identity)
        # Check required database entries and journal types without reading
        # their contents. Closing a writer may legitimately change these.
        snap._plan(tree, roots)
        tree.recheck()
        return owner.st_uid, tuple(sorted(found)), hashlib.sha256(repr(identity).encode()).digest()


def _running(name, unit):
    _require(unit.managed is True and unit.loaded is True and unit.job is False
             and type(unit.main_pid) is int and type(unit.control_pid) is int and unit.control_pid == 0)
    if name.startswith("bipagents-space-"):
        agent = name.removeprefix("bipagents-space-").removesuffix(".service")
        _require(unit.description == f"BipAgents space of {agent} (Hermes gateway)")
    timer = name in space.TIMERS
    _require(timer or unit.kill_mode in ("mixed", "control-group"))
    if (unit.active, unit.sub) == ("inactive", "dead"):
        _require(unit.main_pid == 0)
        return False
    _require(name not in _JOBS and unit.active == "active"
             and (unit.sub == "waiting" and unit.main_pid == 0 if timer
                  else unit.sub == "running" and unit.main_pid > 0))
    return True


def _observe(manager, home, scope, barrier, *, paired):
    uid, names, _ = scope
    view = manager.observe()
    _require(view.complete is True and view.home == home and type(view.uid) is int and view.uid == uid
             and type(view.revision) is int and view.revision >= 0 and set(view.units) == set(names))
    active = set()
    for name in names:
        unit = view.units[name]
        _require(unit.barrier == barrier)
        if _running(name, unit):
            active.add(name)
    _require(_scope(home, paired=paired) == scope)
    return view.revision, active


@contextmanager
def _private_scratch(home, scratch):
    # A dedicated, trusted directory per attempt, outside the source.
    with ExitStack() as stack:
        try:
            _require(scratch.is_absolute() and scratch.resolve(strict=True) == scratch
                     and not scratch.is_relative_to(home))
            fd = os.open(scratch, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            stack.callback(os.close, fd)
            info = os.fstat(fd)
            _require(info.st_uid == os.geteuid() and not info.st_mode & 0o077)
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except Exception:
            raise PauseError("staging-unavailable") from None
        yield fd


def _append(stream, data):
    _require(stream.write(data) == len(data))
    os.fsync(stream.fileno())


class _Pause:
    def __init__(self, home, manager, directory, stack, *, recover, paired):
        self.home, self.manager, self.directory = home, manager, directory
        self.paired = paired
        self.scope = _scope(home, paired=paired)
        _, names, identity = self.scope
        flags = os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK
        if not recover:
            _require(not os.listdir(directory))
            flags |= os.O_CREAT | os.O_EXCL
            revision, active = _observe(manager, home, self.scope, None, paired=paired)
        copy_scope.check()
        fd = os.open(_RECORD, flags, 0o600, dir_fd=directory)
        self.stream = stack.enter_context(os.fdopen(fd, "r+b", buffering=0))
        info = os.fstat(fd)
        _require(stat.S_ISREG(info.st_mode) and info.st_uid == os.geteuid()
                 and info.st_nlink == 1 and not info.st_mode & 0o077)
        # Immutable header binds the original bitmap to this particular hold.
        # Each following byte is one durable intent, written BEFORE its call.
        if not recover:
            header = os.urandom(16) + revision.to_bytes(8, "big") + bytes(n in active for n in names)
            _append(self.stream, header)
            os.fsync(directory)
        header_size = 24 + len(names)
        raw = os.pread(fd, header_size + 2 * len(names) + 1, 0)
        if not recover:
            _require(raw == header)
        header, intents = raw[:header_size], raw[header_size:]
        self.expected = header
        _require(len(header) == header_size and set(header[24:]) <= {0, 1})
        if copy_scope.identity() is not None:
            identity = b"private-copy/1" + copy_scope.identity() + identity
        self.token = hashlib.sha256(identity + header).hexdigest()
        initial = int.from_bytes(header[16:24], "big")
        self.order = sorted((n for n, bit in zip(names, header[24:]) if bit),
                            key=lambda n: (n not in space.TIMERS, n != space.BRIDGE, n))
        self.revision = initial
        self.depth = 0
        if not recover:
            copy_scope.bind_record()
            self._apply("hold", names)
            self.check()
            return
        revision, active = _observe(manager, home, self.scope, self.token, paired=paired)
        # Only the last call can have been interrupted before taking effect.
        done = revision - initial - 1
        stops = intents.count(b"-")
        starts = intents.count(b"+")
        _require(intents == b"-" * stops + b"+" * starts and starts <= stops <= len(self.order)
                 and 0 <= done <= len(intents) <= done + 1)
        # Stops consume the ordered list, starts unwind it in reverse.
        self.depth = done if done <= stops else stops - (done - stops)
        self.revision = revision
        _require(active == set(self.order[self.depth:]))
        self.expected += intents[:done]
        self.stream.seek(header_size + done)
        copy_scope.check()
        self.stream.truncate()
        os.fsync(fd)

    def _verify_record(self):
        fd = self.stream.fileno()
        info = os.stat(_RECORD, dir_fd=self.directory, follow_symlinks=False)
        _require(os.path.samestat(info, os.fstat(fd)) and info.st_nlink == 1
                 and info.st_uid == os.geteuid() and not info.st_mode & 0o077
                 and os.pread(fd, len(self.expected) + 1, 0) == self.expected)

    def check(self, *, held=True):
        observed = _observe(self.manager, self.home, self.scope,
                            self.token if held else None, paired=self.paired)
        _require(observed == (self.revision, set(self.order[self.depth:])))
        self._verify_record()

    def _apply(self, action, names):
        copy_scope.check()
        if action in ("stop", "start"):
            intent = b"-" if action == "stop" else b"+"
            _append(self.stream, intent)
            self.expected += intent
        self._verify_record()
        _require(self.manager.apply(action, names, self.token, self.revision) is True)
        self.revision += 1

    def stop(self):
        for name in self.order:
            self._apply("stop", (name,))
            self.depth += 1
            self.check()

    def resume(self):
        self.check()
        while self.depth:
            self._apply("start", (self.order[self.depth - 1],))
            self.depth -= 1
            self.check()
        self._apply("release", self.scope[1])
        self.check(held=False)
        if copy_scope.identity() is None:
            os.unlink(_RECORD, dir_fd=self.directory)
        os.fsync(self.directory)


@contextmanager
def _coordinator(home, scratch, manager, *, recover, paired=False):
    with _private_scratch(home, scratch) as directory, ExitStack() as stack:
        try:
            pause = _Pause(home, manager, directory, stack, recover=recover, paired=paired)
            if not recover:
                pause.stop()
        except Exception:
            raise PauseError("pause-or-recovery-unverified") from None
        yield pause
        # Never in a finally. Uncertain stops, copies and consumers leave
        # the barrier and journal for explicit, independently checked recovery.
        try:
            pause.resume()
        except Exception:
            raise PauseError("resume-unverified") from None


@contextmanager
def paused_snapshot(home: Path, scratch: Path, manager: SimulatedManager):
    """Keep the hold through verification, consumption and scratch cleanup."""
    with _coordinator(home, scratch, manager, recover=False) as pause:
        with snap.snapshot_databases(home, scratch, include_profile_files=True) as snapshot:
            try:
                pause.check()
            except Exception:
                raise PauseError("copy-unverified") from None
            yield snapshot


def recover_pause(home: Path, scratch: Path, manager: SimulatedManager):
    """Explicitly unwind a proven prefix. Never reuse an interrupted copy."""
    with _coordinator(home, scratch, manager, recover=True):
        pass


@contextmanager
def _capture_for_restore(home, scratch, manager, destination):
    """Provide one verified snapshot only after the original is running again."""
    with restore._errors(), ExitStack() as checks:
        parent = inv._Tree(destination.parent, checks)
        restore._private(parent)
        inv._check(destination.name and destination.name != "..", "destination")
        identities = [inv._stamp(path.lstat())[:2] for path in (home, scratch)]
        restore._separate(destination.parent, *identities)
        inv._check(parent.info(Path(destination.name)) is None, "destination-exists")

    with ExitStack() as copies:
        with _coordinator(home, scratch, manager, recover=False):
            snapshot, reference = copies.enter_context(restore.prepare_restore(home, scratch))
        # resume() checked the revision before the first restart and confirmed
        # release. Never expose a copy if either the capture or resume failed.
        yield snapshot, reference


def rehearse_restoration(home: Path, scratch: Path, manager: SimulatedManager,
                         destination: Path) -> restore.Reference:
    """Capture once under the hold, then restore offline while the original runs.

    This proves a point-in-time copy only. Never use it to switch a live
    account without catching up later writes and confirming ownership.
    """
    with _capture_for_restore(home, scratch, manager, destination) as (snapshot, reference):
        restore.restore_profiles(snapshot, reference, destination)
    restore.verify_restoration(destination, reference)
    return reference
