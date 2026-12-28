#!/usr/bin/env python3
"""BipAgents: a place's own disk encrypted at rest (27/12/2026; internal/space-encryption.md).

Each place's home is a disk of its own, an image mounted at /home/<account> (seat-agent.py `own_disk`). An encrypted
place's image is a LUKS volume: everything the place writes (conversations, Carnet, files, logs, containers) is in it,
names and sizes included, and nothing inside knows. Its key is never on this server: two halves put together (XOR),
one here (KEYS, root's only), the other at Kerfy's key service at another provider (keys-rs), given with the place's
own token to this server's address only, once the guichet has seen it booted its own disk.

    place-disk.py open <account>      at boot, before the account's services (bipagents-disk@<account>.service, which
                                      its user manager waits for): the key asked for until it comes. Meanwhile the
                                      place's door answers "locked" (423), with the place's own certificate.
    new(account, keys, gib)           a new place's disk, encrypted before its install (seat-agent.py --own-disk)
    encrypt(account, url, token)      a place in use: in a quiet moment, drained as for a move (place-move.py: the apps
                                      keep what is sent) and stopped, its disk copied block by block onto an encrypted
                                      one, closed, opened again with a key asked again, every byte compared. Then it
                                      changes disks. Under a minute away.
    tidy(account)                     each round: what an interrupted `encrypt` or its way back left, taken up until
                                      the place answers and nothing of it is left to read on the server's disk

One instant decides which disk a place runs on: its clear disk's mount unit is there, or not (`encrypted`). Before it
goes, the clear disk is whole and used at the next boot; after, the encrypted one, compared, is. The clear image is
then overwritten and removed. ASCII only, as seat-agent.py.
"""
import base64
import contextlib
import ctypes
import fcntl
import glob
import hashlib
import http.server
import importlib.util
import json
import mmap
import os
import pwd
import shutil
import signal
import socket
import ssl
import stat
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

LIB = os.path.dirname(os.path.abspath(__file__))
DISKS = "/var/lib/bipagents/places"
KEYS = "/var/lib/bipagents/disk-keys"        # root's only: <account>.json (key service, half), .door.json, .failed
FREE = "/var/lib/bipagents/free-space"       # "swept", or not (`swept`): what places left in clear in the server's free space
LOCKED = "/run/bipagents/disk-locked"        # <account>.json {since, reason, tries} while its key hasn't come
WORK = "/run/bipagents"                      # disk-<account>/: where a new place's disk is filled
UNITS = "/etc/systemd/system"
HEADER = 16 * 2 ** 20                        # LUKS2's: the place still sees its whole size
MARGIN = 512 * 2 ** 20                       # left free on the server beside the second copy
LAST = 5632 * 2 ** 20                        # left free when the server's free space is written over: a whole place's disk
YIELD = 3584 * 2 ** 20                       # ... and all of it given back once its neighbours' writes left less than this
SIZES = (4096, 12288, 2 ** 23 - 4096, 45056)   # asked for in turn then: ext4 finds each in other places
BACKOFF = (5, 10, 20, 40, 80, 160, 300)
IMMUTABLE = 0x10
UNIT = """[Unit]
Description=BipAgents: the encrypted disk of the place %i
After=network.target

[Service]
Type=oneshot
RemainAfterExit=yes
TimeoutStartSec=infinity
ExecStart=/usr/bin/python3 /usr/local/lib/bipagents/place-disk.py open %i
ExecStop=/usr/bin/python3 /usr/local/lib/bipagents/place-disk.py close %i
"""
# SQLite puts what doesn't fit in memory (a sort, a VACUUM: whole conversations) in /var/tmp, on the server's own disk.
USER_DROP_IN = """[Unit]
Requires=%(unit)s
After=%(unit)s
RequiresMountsFor=%(home)s

[Service]
Environment=SQLITE_TMPDIR=%(home)s/.sqlite-tmp
"""
LAN = ("bridge-lan.pem", "bridge-lan.key", "place-cert.pem", "place-key.pem", "place-cert.json")


class DiskError(Exception):
    pass


def log(text):
    print("disk: " + text, flush=True)


def run(*args, data=None):
    """The command's output; DiskError with its last words when it failed."""
    done = subprocess.run(args, input=data, capture_output=True, timeout=6 * 3600)
    if done.returncode:
        raise DiskError("%s: %s" % (args[0], done.stderr.decode("utf-8", "replace").strip()[-200:] or done.returncode))
    return done.stdout.decode("utf-8", "replace")


def moves():
    """place-move.py, beside: the bridge's quiet moment and drain, the place's files read without following a link."""
    spec = importlib.util.spec_from_file_location("place_move", os.path.join(LIB, "place-move.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# -- where things are ----------------------------------------------------------------------------------------------------

def key_file(user, kind="json"):
    return os.path.join(KEYS, "%s.%s" % (user, kind))


def image(user, kind="luks"):
    return os.path.join(DISKS, "%s.%s" % (user, kind))


def mapper(user):
    return "/dev/mapper/bipagents_" + user


def unit(user):
    return "bipagents-disk@%s.service" % user


def clear_unit(home):
    return os.path.join(UNITS, home.strip("/").replace("/", "-") + ".mount")


def drop_in(uid):
    return os.path.join(UNITS, "user@%d.service.d" % uid, "50-bipagents-disk.conf")


def read(path):
    try:
        with open(path) as fh:
            value = json.load(fh)
        return value if isinstance(value, dict) else {}
    except (OSError, ValueError):
        return {}


def read_text(path):
    with contextlib.suppress(OSError):
        with open(path) as fh:
            return fh.read()
    return ""


def write(path, text, mode=0o600):
    """In one step, and on the disk before this returns."""
    os.makedirs(os.path.dirname(path), mode=0o700, exist_ok=True)
    fd = os.open(path + ".tmp", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, mode)
    with os.fdopen(fd, "w") as fh:
        fh.write(text)
        fh.flush()
        os.fsync(fh.fileno())
    os.replace(path + ".tmp", path)
    synced(os.path.dirname(path))


def synced(path):
    """On the server's disk for good, and out of its memory: read again, it comes from the disk."""
    fd = os.open(path, os.O_RDONLY)
    try:
        os.fsync(fd)
        os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
    finally:
        os.close(fd)


def encrypted(user, home=None):
    """The place runs on its encrypted disk: it has one, and its clear disk's mount unit is gone."""
    return os.path.exists(key_file(user)) and not os.path.exists(clear_unit(home or pwd.getpwnam(user).pw_dir))


is_open = os.path.ismount


def state(user, home):
    """What the beat says of the place (the guichet's words)."""
    if encrypted(user, home):
        return "encrypted" if swept() and not leftovers(user) else "cleanup_pending"
    return "failed" if os.path.exists(key_file(user, "failed")) else "plain"


def locked(user, home):
    """Why the place's disk is not open yet, else None (open, clear, or never asked for: a copy a move left)."""
    if is_open(home):
        return None
    reason = read(os.path.join(LOCKED, user + ".json")).get("reason")
    return str(reason)[:120] if reason else None


def key_service(user, home):
    """The SHA-256 of the key-service token its disk opens with, None on a clear one. Never the token."""
    token = read(key_file(user)).get("token") if encrypted(user, home) else None
    return hashlib.sha256(token.encode()).hexdigest() if token else None


def leftovers(user):
    """The clear disk an encrypted place was on, and its homes from before it had one."""
    return [p for p in [image(user, "img")] + glob.glob(image(user, "before-*")) if os.path.lexists(p)]


# -- the key -------------------------------------------------------------------------------------------------------------

def other_half(keys):
    """The key service's half. DiskError with why the place waits ("key service ...", as the guichet tells it)."""
    url = str(keys["url"]).rstrip("/")
    if not url.startswith("https://"):
        raise DiskError("the key service has no https address")
    body = json.dumps({"grant": keys.get("grant"), "signature": keys.get("signature")}).encode()
    request = urllib.request.Request(url + "/v1/share", data=body, headers={
        "Authorization": "Bearer " + keys["token"], "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(request, timeout=20) as answer:
            half = unb64(json.loads(answer.read())["share"])
    except urllib.error.HTTPError as exc:
        if exc.code >= 500:
            raise DiskError("key service unreachable")
        try:
            why = str(json.loads(exc.read()).get("detail"))[:80]
        except (ValueError, AttributeError):
            why = "no reason given"
        raise DiskError("key service refused: HTTP %d: %s" % (exc.code, why))
    except OSError:
        raise DiskError("key service unreachable")
    except (ValueError, KeyError, TypeError):
        raise DiskError("key service refused: the answer holds no share")
    return half


def unb64(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def key_of(user):
    keys = read(key_file(user))
    if not keys:
        raise DiskError("this server's half is missing")
    ours, theirs = unb64(keys["share"]), other_half(keys)
    if len(ours) != 32 or len(theirs) != 32:
        raise DiskError("a half has the wrong length")
    return bytes(a ^ b for a, b in zip(ours, theirs))


def keep_keys(user, keys):
    """This server's half made, beside where the other one is."""
    share = base64.urlsafe_b64encode(os.urandom(32)).decode().rstrip("=")
    write(key_file(user), json.dumps({**{k: keys.get(k) for k in ("url", "token", "grant", "signature")}, "share": share}))


# -- the volume ----------------------------------------------------------------------------------------------------------

def make(user, size, whole=False):
    """The encrypted disk, `size` bytes seen, empty and open (`whole`: all its room taken now, never short of it later). A 256-bit random key needs no slow derivation, which would
    take the server's memory (Argon2). Discards pass: what the place deletes is given back to the server, as before."""
    if "tmpfs" not in run("findmnt", "-no", "FSTYPE", "--target", "/tmp"):
        raise DiskError("the server's /tmp is on its disk, in clear")
    key = key_of(user)
    os.makedirs(DISKS, mode=0o700, exist_ok=True)
    with open(image(user), "wb") as fh:
        os.fchmod(fh.fileno(), 0o600)
        os.posix_fallocate(fh.fileno(), 0, size + HEADER) if whole else fh.truncate(size + HEADER)
    run("cryptsetup", "luksFormat", "-q", "--type", "luks2", "--cipher", "aes-xts-plain64", "--key-size", "512",
        "--pbkdf", "pbkdf2", "--pbkdf-force-iterations", "1000", "--key-file", "-", image(user), data=key)
    unlock(user, key)


def unlock(user, key=None):
    """The volume open, seen through a device of a number of its own: the volume's changes at each start with the order
    the places open in, and a bridge knows its agents' files and sandboxes by the device they are on (st_dev)."""
    inner = os.path.basename(mapper(user)) + "_crypt"
    if not os.path.exists("/dev/mapper/" + inner):
        run("cryptsetup", "open", "--type", "luks2", "--allow-discards", "--key-file", "-", image(user), inner,
            data=key or key_of(user))
    if not os.path.exists(mapper(user)):
        sectors = run("blockdev", "--getsz", "/dev/mapper/" + inner).strip()
        major = os.major(os.stat("/dev/mapper/" + inner).st_rdev)
        run("dmsetup", "create", os.path.basename(mapper(user)), "--major", str(major), "--minor",
            str(pwd.getpwnam(user).pw_uid), data=("0 %s linear /dev/mapper/%s 0\n" % (sectors, inner)).encode())


def mount(user, where):
    if not os.path.ismount(where):
        run("mount", "-o", "discard,nosuid,nodev", mapper(user), where)
    entry = pwd.getpwnam(user)
    with contextlib.suppress(FileExistsError):   # (before any program of the place runs)
        os.mkdir(os.path.join(where, ".sqlite-tmp"), 0o700)
        os.chown(os.path.join(where, ".sqlite-tmp"), entry.pw_uid, entry.pw_gid)


def patiently(*args):
    """Closing waits for what still ends (a killed program's last write, udev's look)."""
    for left in range(20, -1, -1):
        try:
            return run(*args)
        except DiskError:
            if not left:
                raise
            time.sleep(0.5)


def shut(user, *where):
    for path in where:
        if os.path.ismount(path):
            patiently("umount", path)
    if os.path.exists(mapper(user)):
        patiently("dmsetup", "remove", os.path.basename(mapper(user)))
    if os.path.exists(mapper(user) + "_crypt"):
        patiently("cryptsetup", "close", os.path.basename(mapper(user)) + "_crypt")


def never_written(home, on):
    """The empty folder the disk is mounted on: nothing lands in it, in clear, while the disk is closed."""
    fd = os.open(home, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        flags = struct.unpack("i", fcntl.ioctl(fd, 0x80086601, b"\0" * 4))[0]
        fcntl.ioctl(fd, 0x40086602, struct.pack("i", flags | IMMUTABLE if on else flags & ~IMMUTABLE))
    finally:
        os.close(fd)


def erase(path):
    """A clear disk image, or an old home: what it holds overwritten once, then removed. Only its data: the holes of
    a sparse image stay holes."""
    paths = [path] if not os.path.isdir(path) or os.path.islink(path) else [
        os.path.join(folder, name) for folder, _, names in os.walk(path) for name in names]
    zeros = b"\0" * 2 ** 20
    for name in paths:
        found = os.lstat(name)
        if not stat.S_ISREG(found.st_mode) or found.st_nlink > 1:
            continue
        fd = os.open(name, os.O_RDWR | os.O_NOFOLLOW)
        try:
            at = 0
            while at < found.st_size:
                try:
                    at = os.lseek(fd, at, os.SEEK_DATA)
                except OSError:   # no data any more
                    break
                end = os.lseek(fd, at, os.SEEK_HOLE)
                while at < end:
                    at += os.pwrite(fd, zeros[:end - at], at)
            os.fsync(fd)
        finally:
            os.close(fd)
    if len(paths) == 1 and paths[0] == path:
        os.unlink(path)
    else:
        shutil.rmtree(path)


def swept():
    return read_text(FREE) == "swept"


def dirty():
    """A clear place is about to go, or its clear disk: from now on what it held is in the server's free space."""
    write(FREE, "dirty")


def unknown():
    """Older tools take over: they wipe clear places and say nothing."""
    with contextlib.suppress(FileNotFoundError):
        os.unlink(FREE)


def clean():
    """The server's free space written over, unless it was since the last clear place went (`dirty`): only where a place
    is encrypted (nobody is told anything of the others). One that failed is tried again an hour later. True: done now."""
    said = read_text(FREE)
    if said == "swept" or not glob.glob(image("*")):
        return False
    if said.startswith("failed") and time.time() - os.path.getmtime(FREE) < 3600:
        return False
    try:
        sweep()
    except (DiskError, OSError) as exc:
        write(FREE, "failed: %s" % exc)
        log("the server's free space may still hold what its places deleted: %s" % exc)
        return False
    write(FREE, "swept")
    return True


def free_blocks(fd):
    """A byte for each 4 KB of the disk `fd` is on, 1 where it is free, as the kernel says (FS_IOC_GETFSMAP); as one
    number, which `&` compares at once."""
    disk = os.fstat(fd).st_dev
    found = bytearray(int(read_text("/sys/dev/block/%d:%d/size" % (os.major(disk), os.minor(disk)))) // 8 + 1)
    key, end = bytes(64), b"\xff" * 32 + bytes(32)
    while True:
        said = bytearray(struct.pack("4I", 0, 0, 4096, 0) + bytes(48) + key + end + bytes(64 * 4096))
        fcntl.ioctl(fd, 0xC0C0583B, said)
        count = struct.unpack_from("I", said, 12)[0]
        last = 0
        for n in range(count):
            _, last, at, owner, _, size = struct.unpack_from("IIQQQQ", said, 192 + 64 * n)
            if last & 0x10 and owner == 1:   # nobody's: free
                found[at >> 12:at + size >> 12] = b"\1" * (size >> 12)
        if not count or last & 0x20:   # the last there is
            return int.from_bytes(found, "little")
        key = bytes(said[192 + 64 * (count - 1):192 + 64 * count])


def extents(fd):
    """Where the file is on the disk: (its block, the disk's, how many) of each piece (FIEMAP)."""
    at = 0
    while True:
        said = bytearray(struct.pack("QQIIII", at << 12, 2 ** 63, 0, 0, 4096, 0) + bytes(56 * 4096))
        fcntl.ioctl(fd, 0xC020660B, said)
        count = struct.unpack_from("I", said, 20)[0]
        for n in range(count):
            mine, disks, size, _, _, last = struct.unpack_from("QQQQQI", said, 32 + 56 * n)
            yield mine >> 12, disks >> 12, size >> 12
            at = mine + size >> 12
        if not count or last & 1:
            return


def room(fd):
    """What is left to every account of the server, root's own reserve not counted."""
    said = os.fstatvfs(fd)
    return said.f_bavail * said.f_frsize


class Filler(object):
    """Files grown over the server's free space, no name on them: their room comes back when they are closed, however this
    ends. Its places' writes come first: looked at every 5 ms, all of it is given back as soon as they left less than
    YIELD (what they ask for while it comes waits, and is not refused)."""

    def __init__(self):
        self.fds, self.zeros, self.over, self.ended = [], mmap.mmap(-1, 2 ** 23), False, threading.Event()
        self.top = os.open(DISKS, os.O_RDONLY)
        self.watch = threading.Thread(target=self.watched, daemon=True)

    def __enter__(self):
        self.watch.start()
        return self

    def __exit__(self, *_):
        self.ended.set()
        self.watch.join()
        for fd in self.fds + [self.top]:
            os.close(fd)

    def watched(self):
        while not self.ended.wait(0.005):
            if room(self.top) < YIELD:
                self.over = True
                for fd in list(self.fds):
                    with contextlib.suppress(OSError):   # (just closed: given back too)
                        os.ftruncate(fd, 0)
                os.fsync(self.top)
                return

    def grown(self, piece, zeros=False):
        """One more, `piece` bytes asked for at a time, down to LAST left; `zeros` written on it as it grows. (it, its
        size). Asked for with fallocate: exactly these blocks, none kept aside."""
        path, size = os.path.join(DISKS, ".zeros"), 0
        fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_TRUNC | os.O_DIRECT, 0o600)
        self.fds.append(fd)
        os.unlink(path)
        while room(fd) >= LAST + 2 ** 23:
            self.go_on()
            began = size
            for _ in range(2 ** 23 // piece):
                os.posix_fallocate(fd, size, piece)
                size += piece
            if zeros:
                self.zero(fd, began, size)
        return fd, size

    def zero(self, fd, began, end):
        for at in range(began, end, len(self.zeros)):
            self.go_on()
            os.pwrite(fd, memoryview(self.zeros)[:end - at], at)

    def go_on(self):
        if self.over:   # (tried again later)
            raise DiskError("its places need the room")


def sweep():
    """What was deleted on the server's disk is nowhere on it any more: its free space written over once. Never `fstrim`
    alone: a storage may keep the small pieces it is told to forget (Hetzner's, under 64 KB, seen on 28/12), or all of
    them, and say nothing. LAST is always left to its places. What that was made of is listed, and caught in turn, as much
    of what is done given back each time, until none of it is left. DiskError: some is."""
    began = time.time()
    with Filler() as filler:
        os.sync()   # (what was just deleted is free only then)
        if room(filler.top) < LAST + 2 ** 31:
            raise DiskError("too little room on the server: %d MB more needed" % (LAST + 2 ** 31 - room(filler.top) >> 20))
        most, done = filler.grown(2 ** 23, zeros=True)
        left, turn = free_blocks(most), 0
        part = min(done, (left.bit_count() << 12) + 2 ** 23) // 2 ** 23 * 2 ** 23
        until = time.time() + 600
        while left and time.time() < until:
            if (turn + 1) * part > done:
                os.close(filler.fds.pop(1))   # the oldest of the small ones, given back
            elif ctypes.CDLL(None, use_errno=True).fallocate(   # a hole in the first: given back
                    most, 3, ctypes.c_long(turn * part), ctypes.c_long(part)):
                raise OSError(ctypes.get_errno(), "fallocate")
            os.sync()
            filler.go_on()
            new, _ = filler.grown(SIZES[turn % len(SIZES)])   # a new file, another size: found elsewhere
            still = left & free_blocks(most)
            caught = (left ^ still).to_bytes((left.bit_length() + 7) // 8, "little")
            for mine, disks, size in extents(new):
                if caught.find(1, disks, disks + size) >= 0:
                    filler.zero(new, mine << 12, mine + size << 12)
            filler.go_on()   # (given back meanwhile: nothing was caught)
            left = still   # (ours, zeros now; or a neighbour's, in use)
            turn += 1
        if left:
            raise DiskError("%d blocks of the free space not written over" % left.bit_count())
    log("the server's free space written over: %d MB, %d s, %d turns" % (done >> 20, time.time() - began, turn))


# -- a new place ---------------------------------------------------------------------------------------------------------

def commit(user, entry):
    """From here on the place runs on its encrypted disk (`encrypted`)."""
    write(os.path.join(UNITS, "bipagents-disk@.service"), UNIT, 0o644)
    write(drop_in(entry.pw_uid), USER_DROP_IN % {"unit": unit(user), "home": entry.pw_dir}, 0o644)
    os.chmod(os.path.dirname(drop_in(entry.pw_uid)), 0o755)
    never_written(entry.pw_dir, True)
    with contextlib.suppress(FileNotFoundError):
        os.unlink(clear_unit(entry.pw_dir))
        synced(UNITS)
    with contextlib.suppress(OSError):
        os.unlink(os.path.join(UNITS, "local-fs.target.wants", os.path.basename(clear_unit(entry.pw_dir))))
    run("systemctl", "daemon-reload")
    run("systemctl", "start", unit(user))


def new(user, keys, gib):
    """A new place's disk, before anything of anyone is on it. True, or False: it installs on a clear one, and says
    `failed` (the guichet tells Kerfy Studio)."""
    entry = pwd.getpwnam(user)
    stage = os.path.join(WORK, "disk-" + user)
    try:
        with alone(user):
            os.makedirs(stage, mode=0o700, exist_ok=True)
            keep_keys(user, keys)
            make(user, gib * 2 ** 30)
            run("mkfs.ext4", "-q", "-F", "-m", "0", "-i", "8192", "-E",
                "root_owner=%d:%d" % (entry.pw_uid, entry.pw_gid), mapper(user))
            mount(user, stage)
            run("cp", "-a", entry.pw_dir + "/.", stage + "/")   # (a fresh account's few files)
            patiently("umount", stage)
            synced(image(user))
            commit(user, entry)
    except (DiskError, OSError, KeyError, ValueError, subprocess.SubprocessError) as exc:
        log("place %s: its disk is not encrypted: %s" % (user, exc))
        subprocess.run(["systemctl", "stop", unit(user)], capture_output=True)
        shut(user, stage, entry.pw_dir)
        never_written(entry.pw_dir, False)
        forget(user, entry, str(exc))
        return False
    log("place %s: on an encrypted disk (%d GB)" % (user, gib))
    return True


def forget(user, entry, why=None):
    """No encrypted disk (any more): its volume and units gone, its half overwritten, last. `why`: it failed."""
    if why:
        write(key_file(user, "failed"), why[:300])
    gone = [image(user), key_file(user, "door.json")]
    gone += [] if why else [key_file(user, "failed")]
    gone += [] if os.path.exists(clear_unit(entry.pw_dir)) else [drop_in(entry.pw_uid)]
    for path in gone:
        with contextlib.suppress(FileNotFoundError):
            os.unlink(path)
    run("systemctl", "daemon-reload")
    if os.path.exists(key_file(user)):
        erase(key_file(user))


def drop(user):
    """The place's account goes (seat-agent.py `wipe`, its services stopped): without its half, nothing opens what
    was on its disk; what a clear one was stays in the server's free space, until `clean`."""
    entry = pwd.getpwnam(user)
    if not encrypted(user, entry.pw_dir):
        dirty()
    else:
        subprocess.run(["systemctl", "stop", unit(user)], capture_output=True)
        shut(user, entry.pw_dir)
        never_written(entry.pw_dir, False)
        for path in leftovers(user):
            erase(path)
    forget(user, entry)


@contextlib.contextmanager
def alone(user, wait=True):
    os.makedirs(KEYS, mode=0o700, exist_ok=True)
    with open(key_file(user, "lock"), "w") as fh:
        try:
            fcntl.flock(fh, fcntl.LOCK_EX if wait else fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise DiskError("busy")
        yield


# -- a place in use ------------------------------------------------------------------------------------------------------

def encrypt(user, url, token):
    """A place in use onto an encrypted disk. True, or False: it runs on as it was (`failed` says why)."""
    entry = pwd.getpwnam(user)
    home, pm = entry.pw_dir, moves()
    try:
        with alone(user):
            if encrypted(user, home):   # (looked at once nobody else is at it)
                return True
            if not (os.path.exists(clear_unit(home)) and is_open(home)):
                raise DiskError("the place has no disk of its own yet")
            pm.bridge(home, "GET", "/v1/place/move")   # a bridge that doesn't answer can't be drained
            now = time.time()
            pm.quiet_moment(home, now, now + pm.AUTO_WINDOW, lambda: None)
            size, server = os.path.getsize(image(user, "img")), os.statvfs(DISKS)
            if server.f_bavail * server.f_frsize < size + MARGIN:
                raise DiskError("not enough room on the server: %d MB needed" % (size + MARGIN >> 20))
            keep_keys(user, {"url": url, "token": token})
            dirty()
            make(user, size, whole=True)   # (taken now: its neighbours' writes never fail for it)
            pm.bridge(home, "POST", "/v1/place/move/drain", {"until": time.time() + 900}, timeout=120)
            pm.drained(home)
            pm.bridge(home, "POST", "/v1/place/move/drain", {"switching": True}, timeout=120)
            began = time.time()
            halt(user, entry)
            patiently("systemctl", "stop", os.path.basename(clear_unit(home)))
            # block by block: its files keep their numbers and dates, which its bridge knows them by
            run("dd", "if=" + image(user, "img"), "of=" + mapper(user), "bs=4M", "oflag=direct", "status=none")
            shut(user)
            synced(image(user))   # a cut right after the change would leave holes in it (lab, 27/12: a place lost)
            unlock(user)   # the other half asked again: this disk opens as it will at the next boot
            run("cmp", image(user, "img"), mapper(user))
            commit(user, entry)
            started(user, entry, pm)
    except Exception as exc:   # whatever it is, the place is put back
        log("place %s: not encrypted: %s: %s" % (user, type(exc).__name__, exc))
        why = str(exc) or type(exc).__name__
        write(key_file(user, "failed"), why[:300])
        if os.path.exists(key_file(user)):
            with contextlib.suppress(DiskError):   # (then the next rounds': `tidy`)
                back(user, entry, pm, why)
        return False
    log("place %s: on its encrypted disk, %.0f s without its agents" % (user, time.time() - began))
    tidy(user)
    return True


def halt(user, entry):
    run("systemctl", "stop", "user@%d.service" % entry.pw_uid)
    subprocess.run(["pkill", "-KILL", "-u", user], capture_output=True)


def started(user, entry, pm, wait=180):
    """Its services again, its bridge heard, what was drained goes on."""
    run("systemctl", "start", "user@%d.service" % entry.pw_uid)
    until = time.time() + wait
    while True:
        try:
            return pm.bridge(entry.pw_dir, "POST", "/v1/place/move/resume", {}, timeout=120)
        except (OSError, ValueError):
            if time.time() > until:
                raise DiskError("its bridge does not answer")
            time.sleep(2)


def back(user, entry, pm, why, wait=180):
    """The place as it was: its clear disk was only read, its bridge refused every write since the drain. Its half goes
    last, once the place answers: until then `tidy` takes this up again, wherever it was cut."""
    home = entry.pw_dir
    if encrypted(user, home):
        halt(user, entry)
        subprocess.run(["systemctl", "stop", unit(user)], capture_output=True)
        shut(user, home)
        write(clear_unit(home), clear_mount(user, entry), 0o644)
    shut(user)
    if not is_open(home):
        never_written(home, False)
    write(drop_in(entry.pw_uid), "[Unit]\nRequiresMountsFor=%s\n" % home, 0o644)
    run("systemctl", "daemon-reload")
    run("systemctl", "enable", "--now", os.path.basename(clear_unit(home)))
    started(user, entry, pm, wait)
    forget(user, entry, why)


def clear_mount(user, entry):
    """The clear disk's mount unit, as seat-agent.py `own_disk` writes it."""
    spec = importlib.util.spec_from_file_location("seat_agent", os.path.join(LIB, "seat-agent.py"))
    agent = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(agent)
    return agent.MOUNT_UNIT % {"user": user, "uid": entry.pw_uid, "image": image(user, "img"), "home": entry.pw_dir}


def tidy(user):
    """An `encrypt` cut off (the power, the memory): before the change, its half-made disk goes and the place goes on;
    after, the clear disk goes (what it had given back to the server: `clean`). Nothing while one runs."""
    entry = pwd.getpwnam(user)
    try:
        with alone(user, wait=False):
            if encrypted(user, entry.pw_dir):
                left = leftovers(user) if is_open(entry.pw_dir) else []
                if not left:
                    return
                # cut right after the change, its bridge still says it moves; heard first, then the clear one goes
                started(user, entry, moves(), 20)
                with contextlib.suppress(FileNotFoundError):
                    os.unlink(key_file(user, "failed"))
                dirty()
                for path in left:
                    erase(path)
                    log("place %s: %s overwritten and removed" % (user, os.path.basename(path)))
                subprocess.run(["fstrim", entry.pw_dir], capture_output=True)   # the room its copy took, its files don't
            elif os.path.exists(key_file(user)):
                log("place %s: its encryption was cut off: as it was" % user)
                back(user, entry, moves(), read_text(key_file(user, "failed")) or "cut off", wait=20)
    except DiskError as exc:   # one runs, or its bridge isn't up yet: next round
        log("place %s: %s" % (user, exc))


def wake(user):
    """The program that waits for the key ended without it (the memory, an error): its services asked for again, which
    start it (`bipagents-disk@`). Nothing when it still waits."""
    run("systemctl", "start", "--no-block", "user@%d.service" % pwd.getpwnam(user).pw_uid)


# -- locked: the door meanwhile -----------------------------------------------------------------------------------------

def remember(user, home):
    """What the door needs while the disk is closed, kept outside it (the seat agent, each round): its port, its
    certificates and their keys."""
    try:
        pm = moves()
        lan = pm.bridge_settings(home).get("lan") or {}
    except (OSError, ValueError):
        return
    rel = pm.home_rel(home, lan.get("cert_dir") or os.path.join(home, ".local/share/bipagents/lan"))
    files = {name: pm.home_read(home, os.path.join(rel, name), 1 << 16) for name in LAN} if rel else {}
    if lan.get("enabled") is not True or not files.get(LAN[0]) or not files.get(LAN[1]):
        return
    kept = {"host": lan.get("host") or "0.0.0.0", "port": int(lan.get("port") or 443),
            "files": {name: raw.decode("ascii", "replace") for name, raw in files.items() if raw}}
    if read(key_file(user, "door.json")) != kept:
        write(key_file(user, "door.json"), json.dumps(kept))


def certificates(user, kept):
    """The TLS the bridge itself serves (place_cert.rs): the place's name gets its real certificate, else its own."""
    def context(cert, key):
        paths = []
        for name in (cert, key):
            paths.append(os.path.join(LOCKED, "%s-%s" % (user, name)))
            write(paths[-1], kept["files"][name])
        made = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        try:
            made.load_cert_chain(*paths)
        finally:
            for path in paths:
                os.unlink(path)
        return made
    own = context(LAN[0], LAN[1])
    with contextlib.suppress(KeyError, OSError, ValueError):   # (ssl's errors are OSError)
        named, host = context(LAN[2], LAN[3]), json.loads(kept["files"][LAN[4]])["host"].lower()

        def pick(connection, name, _):
            if (name or "").lower() == host:
                connection.context = named
        own.sni_callback = pick
    return own


def door(user, path):
    """The place's door, as the place's account, until it is killed. None: it can't be served."""
    kept, entry = read(key_file(user, "door.json")), pwd.getpwnam(user)
    if not kept:
        return None
    tls = certificates(user, kept)
    pid = os.fork()
    if pid:
        return pid
    try:
        os.setgroups([])
        os.setgid(entry.pw_gid)
        os.setuid(entry.pw_uid)
        serve(kept["host"], kept["port"], tls, path)
    except Exception as exc:
        log("place %s: its locked door does not answer: %s" % (user, exc))
    finally:
        os._exit(1)


def proxied(sock):
    """Root's router on 443 says the client's address first (PROXY v2, bridge-rs/src/proxy_header.rs): dropped."""
    magic = b"\r\n\r\n\0\r\nQUIT\n"
    if sock.recv(12, socket.MSG_PEEK | socket.MSG_WAITALL) == magic:
        head = sock.recv(16, socket.MSG_WAITALL)
        sock.recv(struct.unpack("!H", head[14:16])[0], socket.MSG_WAITALL)


def serve(host, port, tls, path):
    class Handler(http.server.BaseHTTPRequestHandler):
        timeout = 15

        def answer(self):
            said = read(path)
            reason = str(said.get("reason"))   # (anyone may ask: what the disk itself says stays in the journal)
            reason = reason if reason.startswith("key service") else "its disk does not open"
            if self.path.split("?")[0] == "/health":
                code, body = 200, {"ok": False, "space": "locked", "reason": reason,
                                   "since": said.get("since"), "features": ["space"]}
            else:
                code, body = 423, {"detail": "space locked", "space": "locked"}
            raw = json.dumps(body).encode()
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(raw)
        do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = answer

        def log_message(self, *_):
            pass

    class Door(http.server.ThreadingHTTPServer):
        room = threading.BoundedSemaphore(32)

        def process_request(self, request, address):
            if self.room.acquire(blocking=False):
                super().process_request(request, address)
            else:
                self.shutdown_request(request)

        def process_request_thread(self, request, address):
            try:
                request.settimeout(15)
                if address[0] == "127.0.0.1":
                    proxied(request)
                request = tls.wrap_socket(request, server_side=True)
                super().process_request_thread(request, address)
            except OSError:
                self.shutdown_request(request)
            finally:
                self.room.release()

        def handle_error(self, *_):
            pass
    Door((host, port), Handler).serve_forever()


def boot(user, wait=time.sleep):
    """Until the disk is open. The key service may be away for hours, or refuse until an operator has looked at the
    server (a rescue boot): asked again, at the latest every five minutes, nobody having anything to do."""
    entry = pwd.getpwnam(user)
    if not encrypted(user, entry.pw_dir):
        return 0
    os.makedirs(LOCKED, mode=0o755, exist_ok=True)
    path, since, tries, served = os.path.join(LOCKED, user + ".json"), time.time(), 0, None
    while True:
        try:
            unlock(user)
            mount(user, entry.pw_dir)
            break
        except Exception as exc:   # never a place left closed by an error it could have outlived
            reason = str(exc) or type(exc).__name__
            write(path, json.dumps({"since": since, "reason": reason[:200], "tries": tries + 1}), 0o644)
            log("place %s: still locked (%s)" % (user, reason))
            if served is None:
                try:
                    served = door(user, path)
                except Exception as exc:   # (what the place's own files say)
                    log("place %s: its locked door does not answer: %s" % (user, exc))
        wait(BACKOFF[min(tries, len(BACKOFF) - 1)])
        tries += 1
    if served:
        os.kill(served, signal.SIGKILL)
        os.waitpid(served, 0)
    with contextlib.suppress(OSError):
        os.unlink(path)
    log("place %s: open after %d s" % (user, time.time() - since))
    return 0


def main(argv):
    if len(argv) == 2 and argv[0] == "open":
        return boot(argv[1])
    if len(argv) == 2 and argv[0] == "close":
        shut(argv[1], pwd.getpwnam(argv[1]).pw_dir)
        return 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
