"""Read external data packages as streams. Only create private directories and new, ordinary files."""
from __future__ import annotations

import contextlib
import errno
import gzip
import logging
import os
import tarfile
from pathlib import Path
from typing import BinaryIO, Iterable, Iterator, Tuple

REFUSED = "This export contains a file we can't import safely."
TOO_LARGE = "This export is too large to import."
MAX_FILES = 100_000
MAX_BYTES = 16 << 30
MAX_FILE = 8 << 30
MAX_JSON = 8 << 20
DIR_FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW


class Refused(ValueError):
    """A short message safe to display."""


class NotBeneath(OSError):
    """A path whose folder is a link or not a folder."""


@contextlib.contextmanager
def checking(name: str) -> Iterator[None]:
    """Keep the offending path in the journal and out of the error shown to the person."""
    try:
        yield
    except Exception:
        logging.getLogger(__name__).warning("Refused export path %r", name)
        raise


def parts(name: str, posix: bool = False) -> Tuple[str, ...]:
    """The name's components, refused when unsafe. posix: the destination is Linux, where « \\ » and a drive-like
    « a:b » are ordinary characters (a place's import); otherwise they are refused for Windows and macOS hosts."""
    path = tuple(name.split("/"))
    if (len(path) > 64 or len(os.fsencode(name)) > 4096 or (not posix and "\\" in name)
            or any(c in name for c in ("\0", "\r", "\n"))
            or any(p in ("", ".", "..") or len(os.fsencode(p)) > 255 or
                   (not posix and len(p) >= 2 and p[1] == ":" and p[0].isalpha()) for p in path)):
        raise Refused(REFUSED)
    return path


def open_dir(path: Tuple[str, ...], top: int, make: bool = True) -> int:
    """Walk one component at a time from a trusted descriptor. The caller owns the returned descriptor."""
    fd = os.dup(top)
    try:
        for part in path:
            if part in ("", ".", "..") or "/" in part:
                raise Refused(REFUSED)
            if make:
                with contextlib.suppress(FileExistsError):
                    os.mkdir(part, 0o700, dir_fd=fd)
            try:
                nxt = os.open(part, DIR_FLAGS, dir_fd=fd)
            except OSError as exc:
                if exc.errno in (errno.ELOOP, errno.ENOTDIR):
                    raise NotBeneath(exc.errno, REFUSED) from None
                raise
            os.close(fd)
            fd = nxt
        return fd
    except BaseException:
        os.close(fd)
        raise


@contextlib.contextmanager
def directory(base: Path, path: Tuple[str, ...] = (), *, make: bool = True) -> Iterator[int]:
    top = os.open(base, DIR_FLAGS)
    try:
        fd = open_dir(path, top, make)
        try:
            yield fd
        finally:
            os.close(fd)
    finally:
        os.close(top)


class Budget:
    """Bound both declared sizes and actual writes, including directories implicit in file names."""

    def __init__(self, total: int = MAX_BYTES, single: int = MAX_FILE, count: int = MAX_FILES):
        self.remaining, self.single, self.count = total, single, count
        self.max_folders = count
        self.folders = set()

    def check(self, size: int) -> None:
        self.count -= 1
        if self.count < 0 or not 0 <= size <= min(self.single, self.remaining):
            raise Refused(TOO_LARGE)
        self.remaining -= size

    def write(self, top: int, path: Tuple[str, ...], blocks: Iterable[bytes] | None, size: int | None,
              *, mode: int = 0o600, mtime: float | None = None) -> None:
        """A directory if blocks is None. A known size was charged by check() before opening the member."""
        parents = path if blocks is None else path[:-1]
        for i in range(len(parents)):
            self.folders.add(parents[:i + 1])
        if len(self.folders) > self.max_folders:
            raise Refused(TOO_LARGE)
        parent = open_dir(parents, top)
        try:
            if blocks is None:
                return
            leaf = path[-1]
            fd = os.open(leaf, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=parent)
            with os.fdopen(fd, "wb") as out:
                limit = min(self.single, self.remaining) if size is None else size
                written = 0
                for block in blocks:
                    written += len(block)
                    if written > limit:
                        raise Refused(TOO_LARGE)
                    out.write(block)
                if size is None:
                    self.remaining -= written
                elif written != size:
                    raise Refused(REFUSED)
                if mtime is not None:
                    os.utime(out.fileno(), (mtime, mtime))
                if mode != 0o600:
                    os.fchmod(out.fileno(), mode)
        finally:
            os.close(parent)


def blocks(stream: BinaryIO) -> Iterator[bytes]:
    while data := stream.read(1 << 20):
        yield data


class _BoundedInfo(tarfile.TarInfo):
    """tarfile consumes extension records and sparse maps before a member reaches the caller."""

    def _proc_member(self, tar):
        if self.type in (tarfile.XHDTYPE, tarfile.GNUTYPE_LONGNAME, tarfile.GNUTYPE_LONGLINK):
            if not 0 <= self.size <= 65536 or self.offset - tar.offset > 65536:
                raise Refused(TOO_LARGE)
        elif self.type in (tarfile.XGLTYPE, tarfile.SOLARIS_XHDTYPE, tarfile.GNUTYPE_SPARSE):
            raise Refused(REFUSED)
        return super()._proc_member(tar)

    def _proc_gnusparse_10(self, *args):
        raise Refused(REFUSED)


def open_tar(raw: BinaryIO) -> tarfile.TarFile:
    # GzipFile caps inflation per read. The tar stream never seeks or buffers the whole export.
    return tarfile.open(fileobj=gzip.GzipFile(fileobj=raw, mode="rb"), mode="r|", tarinfo=_BoundedInfo)


def members(tar: tarfile.TarFile, budget: Budget) -> Iterator[tarfile.TarInfo]:
    while (member := tar.next()) is not None:
        tar.members.clear()
        with checking(member.name):
            budget.check(member.size)
            if member.sparse is not None or (member.isdir() and member.size):
                raise Refused(REFUSED)
        yield member


def put(tar: tarfile.TarFile, member: tarfile.TarInfo, budget: Budget, top: int,
        path: Tuple[str, ...], *, mode: int = 0o600) -> None:
    if member.isdir():
        budget.write(top, path, None, 0)
    elif member.type in (tarfile.REGTYPE, tarfile.AREGTYPE) and path:
        with tar.extractfile(member) as source:
            budget.write(top, path, blocks(source), member.size, mode=mode, mtime=member.mtime)
    else:
        raise Refused(REFUSED)
