"""The shared Hermes gc reads the places' pointers as root without entering anything of theirs (14/11, the disk
breakdown's tenth review): no mount is ever crossed (openat2, RESOLVE_NO_XDEV).
The FUSE tests need a mount namespace of their own: run under `unshare -rm`."""
import ctypes
import json
import os
import select
import signal
import struct
import subprocess
import sys
import time
from pathlib import Path

import pytest

from bipinstall import hermes, shared_hermes

pytestmark = pytest.mark.linux   # all of them: the gc reads places with openat2 and /proc/self/fdinfo (Linux)
in_namespace = pytest.mark.skipif(os.geteuid() != 0, reason="a mount namespace of its own: run under `unshare -rm`")
DATA = Path(".local") / "share" / "bipagents"
ENOENT, ENOSYS = 2, 38


def _server(tmp_path, *places):
    """Versions old and new; place 2 on new (a plain ~/.hermes); `old` used by nobody; the other places' homes."""
    base = tmp_path / "opt"
    for name in ("old", "new"):
        (base / name).mkdir(parents=True)
    two = tmp_path / "home" / "bip2"
    (two / ".hermes").mkdir(parents=True)
    (two / ".hermes" / "shared").symlink_to(base / "new")
    homes = [two]
    for number in places:
        home = tmp_path / "home" / ("bip%d" % number)
        home.mkdir(parents=True)
        homes.append(home)
    proc = tmp_path / "proc"
    proc.mkdir()
    return base, homes, proc


def _gc(base, homes, proc):
    return shared_hermes.gc(hermes.Runner(), base, homes, keep=["new"], proc=proc)


def _within(seconds, run, release=lambda: None):
    """run() in a child: (its exit code or None when still running after `seconds`, then killed; what it printed).
    Held past its time (in D on a FUSE request: the gc of before), `release()` (the daemon killed) frees it first."""
    reader, writer = os.pipe()
    pid = os.fork()
    if pid == 0:
        os.close(reader)
        os.dup2(writer, 1)
        sys.stdout = open(1, "w", closefd=False)            # past pytest's own capture
        try:
            run()
            sys.stdout.flush()
            os._exit(0)
        except BaseException:
            os._exit(2)
    os.close(writer)
    out, end, code = b"", time.monotonic() + seconds, None
    while time.monotonic() < end:
        ready, _, _ = select.select([reader], [], [], 0.2)
        if ready:
            chunk = os.read(reader, 65536)
            out += chunk
            if chunk:
                continue
        done, status = os.waitpid(pid, os.WNOHANG)
        if done:
            code = os.waitstatus_to_exitcode(status)
            break
    else:
        os.kill(pid, signal.SIGKILL)
        release()
        os.waitpid(pid, 0)
    os.close(reader)
    return code, out.decode(errors="replace")


def _held():
    return [line for line in subprocess.run(["ps", "-u", str(os.getuid()), "-o", "pid=,stat=,wchan:32="],
                                            capture_output=True, text=True).stdout.splitlines()
            if "request_wait_answer" in line]


def _attr(ino, mode, size=0):
    # fuse_attr: ino size blocks atime mtime ctime (u64), atimensec mtimensec ctimensec mode nlink uid gid rdev blksize
    # flags (u32)
    return struct.pack("<QQQQQQIIIIIIIIII", ino, size, 0, 0, 0, 0, 0, 0, 0, mode, 1, 0, 0, 0, 4096, 0)


def _space(target, how="answer", fstype=b"fuse", source=None, delay=0.0, pointer=b""):
    """A FUSE at `target`, standing for a place's open space (gocryptfs: its type, its cipher folder for source):
    `answer` serves hermes/shared -> `pointer` (after `delay` s for the first request), `stuck` reads every request
    and answers none. (pid, a pipe telling « r » for each request it read, its connection's number)."""
    ready_r, ready_w = os.pipe()
    seen_r, seen_w = os.pipe()
    pid = os.fork()
    if pid == 0:
        try:
            os.close(ready_r)
            os.close(seen_r)
            libc = ctypes.CDLL(None, use_errno=True)
            fd = os.open("/dev/fuse", os.O_RDWR)
            options = "fd=%d,rootmode=40000,user_id=0,group_id=0,allow_other" % fd
            if libc.mount(source or b"a-place-s-fuse", str(target).encode(), fstype, 0, options.encode()) != 0:
                os._exit(3)
            waited = False
            nodes = {1: (0o40755, b""), 2: (0o40755, b""), 3: (0o120777, pointer)}
            names = {(1, b"hermes"): 2, (2, b"shared"): 3}
            while True:
                try:
                    data = os.read(fd, 1 << 20)
                except OSError:
                    os._exit(5)                                       # aborted
                _, opcode, unique, node = struct.unpack_from("<IIQQ", data)

                def reply(body=b"", error=0):
                    os.write(fd, struct.pack("<IiQ", 16 + len(body), -error, unique) + body)
                if opcode == 26:                                      # INIT
                    _, minor = struct.unpack_from("<II", data, 40)
                    reply(struct.pack("<IIIIHHIIHHII24x", 7, minor, 0, 0, 16, 12, 4096, 1, 0, 0, 0, 0))
                    os.write(ready_w, b"x")
                    continue
                if opcode in (2, 42, 36):                             # FORGET, BATCH_FORGET, INTERRUPT: no answer
                    continue
                os.write(seen_w, b"r")
                if how == "stuck":
                    continue
                if delay and not waited:
                    time.sleep(delay)
                    waited = True
                if opcode == 1:                                       # LOOKUP
                    child = names.get((node, data[40:].split(b"\0", 1)[0]))
                    if child is None:
                        reply(error=ENOENT)
                    else:
                        mode, text = nodes[child]
                        reply(struct.pack("<QQQQII", child, 0, 0, 0, 0, 0) + _attr(child, mode, len(text)))
                elif opcode == 3:                                     # GETATTR
                    mode, text = nodes.get(node, nodes[1])
                    reply(struct.pack("<QII", 0, 0, 0) + _attr(node, mode, len(text)))
                elif opcode == 5:                                     # READLINK
                    reply(nodes.get(node, (0, b""))[1])
                elif opcode in (27, 14):                              # OPENDIR, OPEN
                    reply(struct.pack("<QII", 0, 0, 0))
                elif opcode in (29, 18, 25):                          # RELEASEDIR, RELEASE, FLUSH
                    reply()
                else:
                    reply(error=ENOSYS)
        finally:
            os._exit(4)
    os.close(ready_w)
    os.close(seen_w)
    ready, _, _ = select.select([ready_r], [], [], 10)
    assert ready and os.read(ready_r, 1) == b"x", "the test's FUSE daemon did not start"
    os.close(ready_r)
    minor = None
    for line in open("/proc/self/mountinfo"):
        fields = line.split()
        if fields[4] == str(target):
            minor = fields[2].split(":")[1]
    return pid, seen_r, minor


def _requests(seen):
    count = 0
    while select.select([seen], [], [], 0)[0]:
        data = os.read(seen, 4096)
        if not data:
            break
        count += len(data)
    return count


def _release(daemon, *points):
    """The daemon gone (its /dev/fuse closed: every request it held ends), its mounts lazily unmounted; again: nothing."""
    try:
        os.kill(daemon, signal.SIGKILL)
        os.waitpid(daemon, 0)
    except (ProcessLookupError, ChildProcessError):
        pass
    for point in points:
        subprocess.run(["umount", "-l", str(point)], check=False, capture_output=True)


# -- nothing of a place's is entered ---------------------------------------------------------------------------------

def test_a_link_out_of_the_home_is_never_followed_but_keeps_everything(tmp_path, capsys):
    """~/.hermes a link out of the place's home (a folder elsewhere it can write, its pointer on `old`): never followed
    as root, and never counted as pointing at nothing (`old` would go, its Hermes broken at its next start): the place
    is unknown, everything kept, as for a locked space. (The review of c9023e5f4.)"""
    base, (two, three), proc = _server(tmp_path, 3)
    elsewhere = tmp_path / "elsewhere"
    elsewhere.mkdir()
    (elsewhere / "shared").symlink_to(base / "old")
    (three / ".hermes").symlink_to(elsewhere)
    assert _gc(base, [two, three], proc) == []
    assert "(place 3)" in capsys.readouterr().out and sorted(p.name for p in base.iterdir()) == ["new", "old"]


def test_a_version_a_place_reaches_through_a_link_out_of_its_home_is_never_deleted(tmp_path):
    """(The reviewer's.) Place 3's ~/.hermes a link out of its home, its pointer on `old`: `old` never deleted."""
    base, (two, three), proc = _server(tmp_path, 3)
    elsewhere = tmp_path / "elsewhere"
    elsewhere.mkdir()
    (elsewhere / "shared").symlink_to(base / "old")
    (three / ".hermes").symlink_to(elsewhere)
    removed = shared_hermes.gc(hermes.Runner(), base, [two, three], keep=["new"], proc=proc)
    assert "old" not in removed, "the version place 3 runs was deleted: %r" % removed


def test_a_chain_of_links_longer_than_root_follows_keeps_everything(tmp_path):
    """Past LINK_HOPS links (the kernel follows up to 40), root can't say where the chain ends: unknown, all kept."""
    base, (two, three), proc = _server(tmp_path, 3)
    (three / "end").mkdir()
    (three / "end" / "shared").symlink_to(base / "old")
    previous = "end"
    for i in range(shared_hermes.LINK_HOPS + 2):
        (three / ("l%d" % i)).symlink_to(previous)
        previous = "l%d" % i
    (three / ".hermes").symlink_to(previous)
    assert _gc(base, [two, three], proc) == []


@in_namespace
def test_fuse_a_place_s_link_into_its_own_fuse_never_holds_the_gc(tmp_path):
    """(The disk breakdown's fourth review.) ~/.hermes a link into a FUSE of the place's whose daemon reads root's
    request and never answers: never entered (no request), the place unknown, everything kept, at once."""
    base, (two, three), proc = _server(tmp_path, 3)
    mnt = three / "mnt"
    mnt.mkdir()
    (three / ".hermes").symlink_to(mnt)
    daemon, seen, _ = _space(mnt, how="stuck", fstype=b"fuse")
    try:
        code, said = _within(15, lambda: print(_gc(base, [two, three], proc)), lambda: _release(daemon))
        requests, left = _requests(seen), _held()
    finally:
        _release(daemon, mnt)
    assert code == 0 and requests == 0 and left == [], (code, requests, left, said)
    assert "All kept: 1 place folder(s)" in said and "(place 3)" in said


@in_namespace
def test_fuse_a_fuse_over_a_place_s_home_never_holds_the_gc(tmp_path):
    base, (two, three), proc = _server(tmp_path, 3)
    daemon, seen, _ = _space(three, how="stuck", fstype=b"fuse")
    try:
        code, said = _within(15, lambda: print(_gc(base, [two, three], proc)), lambda: _release(daemon))
        requests = _requests(seen)
    finally:
        _release(daemon, three)
    assert code == 0 and requests == 0 and "(place 3)" in said, (code, requests, said)


@in_namespace
def test_a_mount_inside_a_place_is_never_entered(tmp_path):
    base, (two, three), proc = _server(tmp_path, 3)
    mnt = three / ".hermes"
    mnt.mkdir()
    subprocess.run(["mount", "-t", "tmpfs", "none", str(mnt)], check=True)
    try:
        (mnt / "shared").symlink_to(base / "old")
        code, said = _within(15, lambda: print(_gc(base, [two, three], proc)))
    finally:
        subprocess.run(["umount", "-l", str(mnt)], check=False)
    assert code == 0 and "(place 3)" in said, (code, said)
    assert sorted(p.name for p in base.iterdir()) == ["new", "old"]
