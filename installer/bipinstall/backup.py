"""Backups of a place of the all-included offer, to the guichet (guichet/bipguichet/backups.py), with restic, as
the place is used (2026-10-31, Alex: often while the person talks with their agents, none while nothing moves).

Everything `bipagents export` would take (moving.py's inventory: Hermes' settings and keys, each agent's memory,
conversations, skills and files, the bridge's settings and the phones' keys, the browsers' logins, without caches),
encrypted on the place with a key made here (`password`) and kept by the person's phones (the bridge hands it to its
app: GET /v1/backup). The guichet only stores what it can't read; restic sends what changed since the last backup.

    ~/.config/bipagents/backup.json         {url, token, password} (chmod 600): the guichet's address and this
                                            place's token (from its setup), the key
    ~/.local/state/bipagents/backup.json    {last_ok, last_error, snapshot, files, bytes, unread}: the seat agent
                                            tells the guichet the time and a raw-copy warning, never paths; unread:
                                            how many it couldn't read (which ones: the place's journal)
    ~/.local/state/bipagents/backup-thin.json   separate retention and failure state for the cleanup timer
    ~/.local/state/bipagents/backup-check.json  the timer's looks: what the place looked like at its last backup that
                                            worked (`backed`), at the last look, when it last changed, and when a look
                                            last found it all in that backup (`current_at`, also told the guichet)

When: a timer looks every 5 minutes (each place at its own minute of the five, `FixedRandomDelay`) whether anything
changed since the last backup that worked: the files' sizes and times, without reading them (`fingerprint`). Nothing
changed, nothing done, but one backup a day all the same in case the look missed something; something changed, a
backup once nothing more changed for 5 minutes, or when the last one is 15 minutes old while the person goes on
(`decide`). `bipagents backup` and the app's « Sauvegarder maintenant » (the bridge starts bipagents-backup.service)
back up at once. One backup at a time per server, all places together (`one_at_a_time`), at the lowest priority.

Nothing is backed up before the app has claimed the place (nothing of anyone is here yet). SQLite databases are
copied consistently first (a gateway may be writing), into the stage folder, and the copies go instead of the live
files. Only a locked database defers the backup, for at most half an hour. A locked browser file goes as it is
after 2 s, its others at once (never waited for: the server's lock). A separate service thins the history daily: everything
of the last two hours, then every hour for two days, every day for twenty days. A place moved
after an outage gets the same repository and its phone gives it the key back (restore)."""
from __future__ import annotations

import contextlib
import copy
import dataclasses
import hashlib
import json
import os
import re
import secrets
import signal
import stat
import subprocess
import sys
import syslog
import time
from datetime import datetime, timedelta
from pathlib import Path
from types import SimpleNamespace
from typing import Callable, Dict, Iterator, List, Optional, Tuple

from . import vault_keys

SETTINGS = Path(".config") / "bipagents" / "backup.json"
STATE = Path(".local") / "state" / "bipagents" / "backup.json"
STAGE = Path(".local") / "state" / "bipagents" / "backup-stage"
HOST = "place"                      # the same on every server the place lives on: restic finds its last backup
# « Oublie ça » says « Disparaît aussi des sauvegardes sous 30 jours » (bridge-rs notebook/forget.rs; Alex 10/11,
# option B: every copy counted). The rule (`_outdated`) counts from the newest snapshot, not from today.
# Allow 20 days, one daily safety backup, one daily cleanup, a failed attempt and its 6 h retry, then the
# guichet's trash (5 days + hourly sweep) and the bucket's old versions (allow 2 days). See the budget test.
# One history whatever the files: --files-from-raw lists every one. Otherwise each changed path set starts a separate
# history whose newest snapshot never expires. Repack even partly used packs to remove every forgotten blob.
KEEP_ALL, KEEP_HOURLY, KEEP_DAYS = 2 * 3600, 48 * 3600, 20
PRUNE = ["--max-unused", "0"]
RETENTION = 5
PRUNE_EVERY = 23 * 3600
THIN_RETRY = 6 * 3600
THIN_PREEMPTIONS = 2
THIN_MINUTES = 45
THIN_STOP_SECONDS = 10
THIN_TIMEOUTS = {"unlock": 120, "list": 120, "snapshots": 10 * 60, "forget": 10 * 60, "prune": 40 * 60}   # a command
THIN_BUDGET = THIN_MINUTES * 60 - 60  # leave time for diagnostics and shutdown before systemd stops the unit
THIN_SPREAD = 15 * 60
THIN_UNIT = "bipagents-backup-thin"
THIN_STATE = STATE.with_name("backup-thin.json")
THIN_LOCK = STATE.with_name("backup-thin.lock")
SERVICE_LOCK = STATE.with_name("backup-service.lock")
THIN_ROOM_MB = 192                 # the prune only when the place has this much room left (`room_mb`): see memory_env
SQLITE = b"SQLite format 3\x00"
UNIT = "bipagents-backup"          # .service: a backup now (the app's button, `bipagents backup`)
CHECK_UNIT = "bipagents-backup-check"   # .service: the timer's look, a backup only when one is due
CHECK = Path(".local") / "state" / "bipagents" / "backup-check.json"

EVERY = "5min"                     # the timer's looks
QUIET = 5 * 60                     # a backup once nothing changed for this long...
LATEST = 15 * 60                   # ...or once the last one is this old while the person goes on
SAFETY = 24 * 3600                 # one a day even when no change is seen
RETRY = 15 * 60                    # after a backup that failed, the next try (the button: at once)
SLACK = 60                         # the timer's own lateness: a look 4 min 30 s after the last change counts as 5


class BackupError(Exception):
    """Safe to show (no key in it)."""


def home() -> Path:
    return Path(os.environ.get("HOME") or Path.home())


def read_json(path: Path) -> Dict:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def write_private(path: Path, data: Dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as fh:
        json.dump(data, fh)
    os.replace(tmp, path)


def settings(base: Optional[Path] = None) -> Dict:
    return read_json((base or home()) / SETTINGS)


def configure(url: str, token: str, base: Optional[Path] = None) -> Dict:
    """At install (`--cloud`): where the backups go and this place's token, with a new key. An earlier key is kept
    (the same repository needs the same key)."""
    path = (base or home()) / SETTINGS
    data = read_json(path)
    data.update({"url": url, "token": token})
    data.setdefault("password", secrets.token_urlsafe(32))
    write_private(path, data)
    return data


def set_password(password: str, base: Optional[Path] = None) -> None:
    """The key a phone gave back after a move: this place now writes to its person's repository with it."""
    path = (base or home()) / SETTINGS
    data = read_json(path)
    if not data.get("url"):
        raise BackupError("this place has no backups set up")
    data["password"] = password
    write_private(path, data)


def repository(data: Dict) -> str:
    """restic's REST URL, the token as the password of its basic authentication."""
    url = str(data["url"])
    if not url.startswith(("https://", "http://")):
        return url   # a local repository (tests)
    scheme, _, rest = url.partition("://")
    return f"rest:{scheme}://place:{data['token']}@{rest}"


# restic is a Go program: by default its heap grows to twice what it holds (GOGC=100), and the prune holds the
# repository's whole index. A place of the offer lives near its MemoryHigh, with only MAX_ABOVE_HIGH_MB (128 MB) of
# hard room over it up to its MemoryMax (seat-agent.py `limits`, place-hard-cap): on 02/12 the prunes of server 1's
# places 1 and 2 (a VPS-1 with 4 places: 768 / 896 MB) went over and were killed. RESTIC_GOGC keeps restic's heap
# close to what it holds; GOMEMLIMIT (a soft target: never a failure, the collector only works harder near it) keeps
# it inside GO_LIMIT_SHARE of that room as far as it can. Measured 02/12 on Debian 13 (restic 0.18.0, go1.24.4), a
# repository of 4 GB, 77 456 blobs and 320 snapshots over 30 days (a place's 4.2 GB of files): the prune's peak 267 MB
# by default, 225 MB with GOGC=25, 174 MB with a GOMEMLIMIT of 96 or 128 MiB (its floor: what it holds; 14 s -> 55 s),
# a backup 210 / 175 / 145 MB (5 s -> 10 s). So restic never fits in the 128 MB alone: the place's own memory goes to
# its swap meanwhile, which needs room there. Under the ceiling of a VPS-1 place (768 / 896 MB, 1152 MB of swap),
# filled to leave 411, 257, then about 120-160 MB of room (`room_mb`): never an OOM, but at ~120 MB the default prune
# and backup stayed held at MemoryHigh, the place's programs waiting on memory (4 minutes, stopped), where bounded
# ones passed (87 s, 25 s); hence THIN_ROOM_MB before a prune.
RESTIC_GOGC = "25"
# Since 09/12 the backup and its look run in their own user slice, beside the agents' (seat-agent.py
# `door_settings`): what restic and the files it reads take is held to BACKUP_HIGH_MB there (the files it read are
# the first given back), never by pushing the place's Hermes into swap (the lab of 09/12: a first backup left
# ~440 MB of the gateway in zram). Never a MemoryMax: restic killed mid-way leaves a lock (02/12); over its share it
# only slows down. GOMEMLIMIT is then cut from that share less the Python around restic (review 10/12: restic's
# prune holds ~174 MB whatever its GOMEMLIMIT, a backup 145-210 MB, this module 30-60 MB: BACKUP_HIGH_MB fits them).
BACKUP_SLICE = "bipagents_backup.slice"
BACKUP_HIGH_MB = 320
# A snapshot carries the path of every file, and restic's own rule (`forget --keep-*`) loads them all at once. Measured
# 25/12 with 16k paths and GOMEMLIMIT=192MiB: 394 MiB for 100 snapshots, 908 for 300 (a busy day), 4 GiB for 1 500;
# over THIN_HIGH_MB it only crawled, and each failure left more to load. `thin` hands restic THIN_PACK of them at most:
# 178 MiB with 16k paths, 301 with 50k, however late the place (older snapshots may hold many more files than the last
# one, so never more), and fewer when the last one's files make over THIN_PATHS. The backup can preempt this slice.
THIN_SLICE = "bipagents_thin.slice"
THIN_HIGH_MB = 512
THIN_PACK, THIN_PATHS = 16, 800_000
BACKUP_PYTHON_MB = 64
BACKUP_SLICE_UNIT = ("[Unit]\nDescription=BipAgents: this place's backups, beside its agents' memory share\n\n"
                     f"[Slice]\nMemoryHigh={BACKUP_HIGH_MB}M\n")
GO_LIMIT_SHARE = 0.75
GO_LIMIT_MIN_MB, GO_LIMIT_MAX_MB = 64, 512
MIB = 1024 * 1024


def _place_slice(cgroup_file: Path, root: Path) -> Optional[Path]:
    """The cgroup folder of this account's `user-<uid>.slice` (where the place's ceilings are), from the process's
    own cgroup line; None elsewhere (an install of one's own run another way)."""
    try:
        line = cgroup_file.read_text(encoding="utf-8").strip().splitlines()[-1]
    except (OSError, IndexError):
        return None
    parts = line.split("::", 1)[-1].strip("/").split("/")
    for at, part in enumerate(parts):
        if part.startswith("user-") and part.endswith(".slice") and part[5:-6].isdigit():
            return root.joinpath(*parts[:at + 1])
    return None


def _backup_slice(cgroup_file: Path, root: Path) -> Optional[Path]:
    """The current backup or cleanup slice, if this process runs in one."""
    try:
        line = cgroup_file.read_text(encoding="utf-8").strip().splitlines()[-1]
    except (OSError, IndexError):
        return None
    parts = line.split("::", 1)[-1].strip("/").split("/")
    for name in (BACKUP_SLICE, THIN_SLICE):
        if name in parts:
            return root.joinpath(*parts[:parts.index(name) + 1])
    return None


def _limit_bytes(path: Path) -> Optional[int]:
    try:
        text = path.read_text(encoding="utf-8").strip()
    except OSError:
        return None
    return int(text) if text.isdigit() else None   # "max": none


def room_mb(cgroup_file: Path = Path("/proc/self/cgroup"), root: Path = Path("/sys/fs/cgroup")) -> Optional[int]:
    """What the place's slice can still take without being held back, in MB: memory up to its MemoryHigh (over it the
    kernel throttles the place while it can't push memory out: measured 02/12, a prune held for minutes over 768 MB
    with the swap full and 92 MB left to MemoryMax) and swap up to its MemorySwapMax. None without these ceilings (an
    install of one's own)."""
    folder = _place_slice(cgroup_file, root)
    if folder is None:
        return None
    numbers = [_limit_bytes(folder / name) for name in ("memory.high", "memory.current", "memory.swap.max",
                                                        "memory.swap.current")]
    if None in numbers:
        return None
    high, current, swap_max, swap = numbers
    own = _backup_slice(cgroup_file, root)
    own_high = _limit_bytes(own / "memory.high") if own is not None else None
    if own_high:   # its own slice's share, not the place's (where the agents may fill theirs)
        high, current = own_high, _limit_bytes(own / "memory.current") or 0
    return (max(0, high - current) + max(0, swap_max - swap)) // MIB


def memory_env(cgroup_file: Path = Path("/proc/self/cgroup"), root: Path = Path("/sys/fs/cgroup")) -> Dict[str, str]:
    """restic's Go memory settings: RESTIC_GOGC always, and GOMEMLIMIT from the room the place's slice leaves between
    its MemoryHigh and its MemoryMax (GO_LIMIT_SHARE of it, within GO_LIMIT_MIN_MB and GO_LIMIT_MAX_MB) when both
    are set."""
    env = {"GOGC": RESTIC_GOGC}
    own = _backup_slice(cgroup_file, root)
    high = _limit_bytes(own / "memory.high") if own is not None else None
    if high:
        room = int((high / MIB - BACKUP_PYTHON_MB) * GO_LIMIT_SHARE)
        env["GOMEMLIMIT"] = "%dMiB" % max(GO_LIMIT_MIN_MB, min(GO_LIMIT_MAX_MB, room))
        return env
    folder = _place_slice(cgroup_file, root)
    if folder is not None:
        high, most = _limit_bytes(folder / "memory.high"), _limit_bytes(folder / "memory.max")
        if high and most and most > high:
            room = int((most - high) / MIB * GO_LIMIT_SHARE)
            env["GOMEMLIMIT"] = "%dMiB" % max(GO_LIMIT_MIN_MB, min(GO_LIMIT_MAX_MB, room))
    return env


def environment(data: Dict, base: Path) -> Dict[str, str]:
    """Secrets go to restic through its environment (only this account and root can read it), never its arguments;
    its memory bounded (`memory_env`) unless this environment already says otherwise."""
    env = dict(os.environ)
    for key, value in memory_env().items():
        env.setdefault(key, value)
    env.update({"RESTIC_REPOSITORY": repository(data), "RESTIC_PASSWORD": str(data["password"]),
                "RESTIC_CACHE_DIR": str(base / ".cache" / "restic"), "RESTIC_PROGRESS_FPS": "0.016"})
    return env


def claimed(base: Path) -> bool:
    """The app has paired this place (the bridge deleted its pairing secret): there is someone's data to keep."""
    return not (base / ".config" / "bipagents" / "setup.json").exists()


def _is_sqlite(path: Path) -> bool:
    try:
        with open(path, "rb") as fh:
            return fh.read(16) == SQLITE
    except OSError:
        return False


def _signature(path: Path) -> List[int]:
    found = []
    for item in (path, path.with_name(path.name + "-wal")):
        try:
            st = item.stat()
            found += [st.st_mtime_ns, st.st_size]
        except OSError:
            found += [0, 0]
    return found


def sqlite_path(path: Path, stage: Path) -> Path:
    """Never duplicate the source path under the stage: SQLite's VFS often stops at 512 bytes."""
    return stage / "sqlite" / hashlib.sha256(os.fsencode(path)).hexdigest()


def _staged(path: Path, stage: Path, seen: Dict[str, List[int]], attempt: bool = True) -> Tuple[Optional[Path], bool]:
    """A consistent copy of a database in the stage (SQLite's backup), made again only when it changed. None when it
    can't be read, or its program keeps it locked (a running Chrome: moving.sqlite_backup gives up within seconds,
    never holding the server's backup lock): the caller decides whether to defer. And whether it is locked. Without
    `attempt`, only the copy made before when the database hasn't changed since (its browser's other databases are locked: not tried)."""
    from .moving import COPIED, LOCKED, sqlite_backup
    target = sqlite_path(path, stage)
    if target.parent.is_symlink() or target.is_symlink():
        raise BackupError("Database outside the backup staging folder.")
    signature = _signature(path)
    # Separate signatures: on rollback the old installer must never trust an
    # outdated mirror because we recorded a new signature for its hashed copy.
    if seen.get(target.name) == signature and target.is_file():
        return target, False
    if seen.get(str(path)) == signature and not target.exists():
        # Keep the old name until Restic confirms the snapshot, without copying
        # the bytes. Both installers replace cache files atomically.
        previous = target.parent / str(path).lstrip("/")
        try:
            if (previous.is_file() and not previous.is_symlink()
                    and previous.parent.resolve().is_relative_to(target.parent.resolve())):
                os.link(previous, target, follow_symlinks=False)
                seen[target.name] = signature
                return target, False
        except OSError:
            pass  # the old path can exceed the filesystem's limit
    if not attempt:
        return None, False
    target.parent.mkdir(parents=True, exist_ok=True)
    partial = target.with_suffix(".part")
    partial.unlink(missing_ok=True)
    done = sqlite_backup(path, partial)
    if done != COPIED:
        partial.unlink(missing_ok=True)
        return None, done == LOCKED
    os.replace(partial, target)
    seen[target.name] = signature
    return target, False


def _discard_legacy_mirrors(stage: Path) -> None:
    """Only legacy mirrors have directories here. The flat copies stay in use.
    Never follow links, or fail a completed backup over cache maintenance."""
    import shutil
    try:
        fd = os.open(stage / "sqlite", os.O_DIRECTORY | os.O_NOFOLLOW)
    except OSError:
        return
    try:
        with os.scandir(fd) as entries:
            for entry in entries:
                if entry.is_dir(follow_symlinks=False):
                    shutil.rmtree(entry.name, dir_fd=fd, ignore_errors=True)
    except OSError:
        pass  # retry on the next complete snapshot
    finally:
        os.close(fd)


def files(inv, stage: Path, seen: Dict[str, List[int]], *, locks=None,
          sqlite_paths: Optional[Dict[str, str]] = None, lost: Optional[Dict[str, bool]] = None) -> Iterator[Path]:
    """What goes: moving.py's roots, minus what it skips (caches, runtimes, sockets), the databases' copies instead
    of the databases, the agents' own podman volumes as `podman volume export` writes them (volumes.py: counted in
    the place's used space like the rest), and the manifest. What should go and can't is noted in `lost` (`_walk`)."""
    from . import moving, volumes
    inv = quick(inv)
    lost = {} if lost is None else lost
    if locks is None:
        locks = moving.SqliteLocks()
    # A running Chrome keeps all its profile's databases locked (18 of 21 with Chromium 156): once one is found
    # locked, its others aren't tried (2 s each, the server's backup lock held), they go as they are.
    running: set = set()
    yield stage / "manifest.json"
    engine, names = volumes.podman(), volumes.kept(inv.data_dir)
    exported = volumes.export_all(names, stage / "volumes", engine)
    yield from exported
    for name in set(names) - {path.name[:-len(volumes.SUFFIX)] for path in exported}:
        # 1: no such volume (removed by hand, or its agent came here without it), nothing to lose
        if not engine or volumes._run([engine, "volume", "exists", name]).returncode != 1:
            lost[f"podman volume {name}"] = False
    for root in inv.roots().values():
        if root.is_file():
            entries: Iterator[Path] = iter([root])
        elif root.is_dir():
            entries = _walk(inv, root, lost)
        else:
            continue
        for path in entries:
            if path.is_symlink():
                yield path
                continue
            if not path.is_file():
                continue   # sockets, pipes
            if _is_sqlite(path):
                profile = moving.browser_profile(inv, path)
                copied, locked = _staged(path, stage, seen, attempt=profile is None or profile not in running)
                if locked and profile is not None:
                    running.add(profile)
                if locked and profile is None:
                    if not locks.allow_raw(path, inv, automatic=True):
                        raise BackupError(moving.SQLITE_COPY_ERROR)
                    yield from moving.live_journals(path)
                if copied and sqlite_paths is not None:
                    sqlite_paths[copied.name] = str(path)
                yield copied or path
            else:
                yield path


# What a person's agents install for themselves, never backed up (made again on first use) but counted in their 5 GB:
# MCP servers' packages (npx, uvx), pip and npm installs into their own account.
PERSONAL_RUNTIMES = (".npm", ".cache/uv", ".cache/pip", ".local/share/uv/tools", ".local/lib", ".local/share/pnpm")


def personal_runtime_bytes(inv, base: Path) -> int:
    """Those folders, and with the server's shared Hermes (shared_hermes.py) what Hermes added for this person's
    agents in their HERMES_HOMEs (its writable store and Python environments: an extra, a plugin's packages). With
    a Hermes of its own, those folders are that Hermes itself and don't count."""
    from .shared_hermes import size
    paths = [base / rel for rel in PERSONAL_RUNTIMES if (base / rel).is_dir()]
    if (inv.hermes_home / "shared").is_symlink():
        for hermes_home in inv.hermes_homes():
            paths += [hermes_home / name for name in ("tools", "installs")
                      if (hermes_home / name).is_dir() and not (hermes_home / name).is_symlink()]
    return size(paths)


def clean_partials(inv) -> int:
    """The files a killed restore or import left half-written (moving.PARTIAL_PREFIX, PARTIAL_SUFFIX) removed from
    the install's folders. Returns how many."""
    from . import moving
    removed = 0
    for root in inv.roots().values():
        for folder, _, names in os.walk(root, followlinks=False) if root.is_dir() else []:
            for name in names:
                if name.startswith(moving.PARTIAL_PREFIX) or name.endswith(moving.PARTIAL_SUFFIX):
                    try:
                        os.unlink(os.path.join(folder, name))
                        removed += 1
                    except OSError:
                        pass
    return removed


def _walk(inv, root: Path, lost: Optional[Dict[str, bool]] = None) -> Iterator[Path]:
    """`lost`: the files and folders not skipped yet not read, by path (True: only gone since they were listed)."""
    lost = {} if lost is None else lost

    def missed(exc: OSError) -> None:
        lost[str(exc.filename or root)] = isinstance(exc, FileNotFoundError)

    for folder, dirs, names in os.walk(root, followlinks=False, onerror=missed):
        here = Path(folder)
        names += [d for d in dirs if os.path.islink(here / d)]   # os.walk's `dirs` hold the links to folders
        dirs[:] = sorted(d for d in dirs if not inv.skipped(here / d))
        for name in sorted(names):
            path = here / name
            if inv.skipped(path):
                if path in inv.foreign:
                    lost[str(path)] = False
                continue
            try:
                mode = path.lstat().st_mode
            except OSError as exc:
                missed(exc)
                continue
            if stat.S_ISLNK(mode) or (stat.S_ISREG(mode) and os.access(path, os.R_OK)):
                yield path
            elif stat.S_ISREG(mode):   # sockets, pipes: nothing to keep
                lost[str(path)] = not os.path.lexists(path)


# -- whether anything changed: the files' sizes and times, never their content ----------------------------------------

# Rewritten while nothing of anyone changes: Hermes' cron opens its tick lock for writing every minute
# (cron/scheduler.py) and notes its tick in each profile (ticker_heartbeat, ticker_last_success), its gateway notes it
# is alive (state/gateway.heartbeat) and its channels' list's time (channel_directory.json), its skills' curator its
# own schedule in each profile (skills/.curator_state: an hour after the gateway starts, then at each run); the bridge
# notes the app's last request (sleep.json, every ten minutes while an app is open), measures the place's space
# (storage.json, seat_check every minute) and the sandboxes' proxy its day's counts (reports/usage.json). Seen on a real
# place, 2026-11-02: without these, a place nobody used backed up every quarter of an hour. Still backed up; only
# their changes alone don't call for a backup. Hermes' daily archiving of old conversations writes state.db: that
# counts (one backup a day at most, like the safety one).
NOISE = {".tick.lock", "sleep.json", "ticker_heartbeat", "ticker_last_success", "gateway.heartbeat",
         "channel_directory.json", ".curator_state"}
NOISE_SUFFIXES = (".lock", ".pid", "-shm")
# counts.json: the proxy's counts kept for its own restarts (written only when they moved); a restored place starting
# them from zero is fine, they are a day's allowances, not the person's data.
# Resolve against data_dir: an encrypted place uses space/open/data, not the original .../bipagents.
# The same names inside a person's folders must still count.
NOISE_PATHS = ("storage.json", "sandbox-proxy/reports/usage.json", "sandbox-proxy/reports/counts.json")


def noise(path: str, st: os.stat_result) -> bool:
    """Whether this file's change alone calls for no backup. An empty write-ahead log too: SQLite makes one when a
    database is opened and removes it when closed (Hermes' cron opens its executions.db at every tick), nothing in it."""
    name = path.rpartition("/")[2]
    return (name in NOISE or name.endswith(NOISE_SUFFIXES)
            or (st.st_size == 0 and name.endswith("-wal")))


def quick(inv):
    """The inventory, its agents' homes listed once: `skipped` lists the spaces' folder at each call otherwise."""
    fast = copy.copy(inv)
    homes = inv.hermes_homes()
    fast.hermes_homes = lambda: homes
    return fast


def _graphroot(base: Path) -> Path:
    """Where this account's podman keeps its volumes (its storage.conf's graphroot, else podman's default)."""
    try:
        text = (base / ".config" / "containers" / "storage.conf").read_text(encoding="utf-8")
        found = re.search(r'^\s*graphroot\s*=\s*"([^"]+)"', text, re.M)
        if found:
            return Path(found.group(1).replace("$HOME", str(base))).expanduser()
    except OSError:
        pass
    return base / ".local" / "share" / "containers" / "storage"


def _entry(path: str, st: os.stat_result) -> int:
    """One file's mark: its path, size, time, inode and mode (one that can be read again calls for
    a backup); an empty file: only that it is there, a lock rewritten."""
    if st.st_size == 0 and not os.path.islink(path):
        text = f"{path}\0empty"
    else:
        text = f"{path}\0{st.st_size}\0{st.st_mtime_ns}\0{st.st_ino}\0{st.st_mode}"
    return int.from_bytes(hashlib.blake2b(text.encode("utf-8", "surrogateescape"), digest_size=8).digest(), "big")


class _Area:
    __slots__ = ("total", "count")

    def __init__(self) -> None:
        self.total = 0
        self.count = 0

    def add(self, mark: int) -> None:
        self.total = (self.total + mark) % (1 << 64)   # the order files are listed in doesn't matter
        self.count += 1


def _may_skip():
    """The names `Inventory.skipped` may skip. Its rules look at a path's components at given places under its roots;
    a walk that never enters a skipped folder has checked every component of a path but its last, so only a path
    whose name is one of these (or a socket, a SQLite sidecar, a bridge.toml copy, a Hermes copy set aside) can be skipped: the others aren't
    asked (pathlib's work, once per file, was most of a look's time). test_backup_activity.py checks the two agree."""
    from . import moving
    names = (set(moving.RUNTIME_FILES) | moving.HERMES_SKIP_ROOT | moving.HERMES_SKIP_PROFILE | moving.DATA_SKIP
             | moving.CHROME_SKIP | {moving.HERMES_VAULT})
    return lambda name: (name in names or name.endswith((".sock", moving.PARTIAL_SUFFIX, *moving.SIDECARS))
                         or name.startswith(("bridge.toml.", moving.PARTIAL_PREFIX, *moving.HERMES_SET_ASIDE)))


def stat_walk(inv, root: Path, rules: bool = True) -> Iterator[Tuple[str, str, os.stat_result]]:
    """(path, its first component under `root`, lstat) of each file and link under `root` that `files` would take,
    plus the SQLite write-ahead logs (`files` takes a database's copy, made from it). A folder this account can't
    list (a sandbox's own) is given by its own lstat."""
    maybe = _may_skip()
    stack: List[Tuple[str, str]] = [(str(root), "")]
    while stack:
        folder, top = stack.pop()
        try:
            listing = os.scandir(folder)
        except OSError:
            try:
                yield folder, top, os.stat(folder, follow_symlinks=False)
            except OSError:
                pass
            continue
        # Sandbox inventory also checks task names, file types and links.
        in_sandbox = "/sandboxes/" in folder + "/"
        with listing:
            for entry in listing:
                name = entry.name
                checked = name[:-4] if name.endswith("-wal") else name
                if rules and (in_sandbox or maybe(checked)) and inv.skipped(Path(folder) / checked):
                    continue
                try:
                    if entry.is_dir(follow_symlinks=False):
                        stack.append((entry.path, top or name))
                    elif entry.is_file(follow_symlinks=False) or entry.is_symlink():
                        yield entry.path, top or name, entry.stat(follow_symlinks=False)
                except OSError:
                    continue


def fingerprint(inv, base: Path) -> Dict:
    """What a backup would take, by its files' sizes, times and inodes (stat only: nothing is read), `NOISE` apart.
    Returns {"sum": one hex for all, "areas": {area: hex} (a root and its first folder, e.g. "hermes/sessions": which
    ones changed, to tell why a backup came), "newest": the latest change seen, "files": how many}."""
    from . import volumes
    inv = quick(inv)
    areas: Dict[str, _Area] = {}
    newest = 0.0

    runtime = {str(inv.data_dir / name) for name in NOISE_PATHS}

    def note(area: str, path: str, st: os.stat_result) -> None:
        nonlocal newest
        if path in runtime or noise(path, st):
            return
        found = areas.get(area)
        if found is None:
            found = areas[area] = _Area()
        found.add(_entry(path, st))
        if st.st_size and st.st_mtime > newest:
            newest = st.st_mtime

    for label, root in inv.roots().items():
        try:
            if root.is_dir() and (not root.is_symlink() or
                                  (label in ("config", "hermes") and root.resolve() ==
                                   vault_keys.space_dir(base) / "open" / label)):
                for path, top, st in stat_walk(inv, root):
                    note(f"{label}/{top}" if top else label, path, st)
            elif root.exists() or root.is_symlink():
                note(label, str(root), root.lstat())
        except OSError:
            continue
    storage = _graphroot(base) / "volumes"
    for name in volumes.kept(inv.data_dir):
        if (storage / name / "_data").is_dir():
            for path, _, st in stat_walk(inv, storage / name / "_data", rules=False):
                note(f"volume/{name}", path, st)
    marks = {area: f"{a.total:016x}{a.count:x}" for area, a in sorted(areas.items())}
    whole = hashlib.blake2b(json.dumps(marks, sort_keys=True).encode(), digest_size=16).hexdigest()
    return {"sum": whole, "areas": marks, "newest": newest, "files": sum(a.count for a in areas.values())}


def decide(now: float, changed: bool, last_change: float, last_ok: Optional[float],
           failed_at: Optional[float] = None) -> Tuple[bool, str]:
    """Whether the timer's look backs up now, and why (or why not)."""
    if not last_ok:
        return True, "first backup"
    since_ok = now - last_ok
    if failed_at and failed_at > last_ok and now - failed_at < RETRY - SLACK:
        return False, "the last backup failed: tried again a quarter of an hour later"
    if not changed:
        if since_ok >= SAFETY - SLACK:
            return True, "the day's backup (nothing changed)"
        return False, "nothing changed since the last backup"
    if now - last_change >= QUIET - SLACK:
        return True, "nothing more changed for 5 minutes"
    if since_ok >= LATEST - SLACK:
        return True, "still changing, the last backup is 15 minutes old"
    return False, "still changing"


# -- one backup at a time per server ---------------------------------------------------------------------------------

# Made by the seat agent (root, installer/cloud/seat-agent.py), readable by every place of the server: each one locks
# it (flock needs no write access) around its backup. Elsewhere (a machine without it) only the account's own lock.
SERVER_LOCK = Path("/var/lib/bipagents/backup.lock")
OWN_LOCK = Path(".local") / "state" / "bipagents" / "backup.lock"


def _take(fd: int, until: float) -> bool:
    import fcntl
    while True:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return True
        except BlockingIOError:
            if time.monotonic() >= until:
                return False
            time.sleep(1)


@contextlib.contextmanager
def one_at_a_time(base: Path, wait: float,
                  server: Optional[Path] = None) -> Iterator[Tuple[Optional[str], Optional[int]]]:
    """Take this place's backup and repository locks before the server's: waiting for a protected cleanup
    must never hold up another place's backup. Yield the busy reason and the repository fd. The reason is
    "this place" for another local backup, "server" if another place took too long, otherwise None."""
    server = SERVER_LOCK if server is None else server
    until = time.monotonic() + wait
    _check_staging(base, OWN_LOCK)
    own = base / OWN_LOCK
    own.parent.mkdir(parents=True, exist_ok=True)
    with contextlib.ExitStack() as locks:
        local = os.open(own, os.O_RDWR | os.O_CREAT, 0o600)
        locks.callback(os.close, local)
        if not _take(local, until):
            yield "this place", None
            return
        lock_fd = locks.enter_context(repository_access(base, cleaning=False))
        try:
            shared = os.open(server, os.O_RDONLY)
        except OSError:
            yield None, lock_fd   # no server lock here (not a server of the offer, or its seat agent not updated yet)
            return
        locks.callback(os.close, shared)
        yield (None if _take(shared, until) else "server"), lock_fd


def check(base: Optional[Path] = None, config: Optional[Path] = None, now: Optional[float] = None,
          server: Optional[Path] = None, wait: float = 240) -> Dict:
    """The timer's look: a backup only when `decide` says so. Returns {"backup": bool, "why": ...} (and the state the
    backup wrote). Says nothing, does nothing, on a place without backups or not paired yet."""
    from . import moving
    base = base or home()
    _check_staging(base, STAGE)
    data = settings(base)
    if not data.get("url") or not data.get("token") or not data.get("password"):
        return {"backup": False, "why": "no backups set up here"}
    if not claimed(base):
        return {"backup": False, "why": "not paired yet"}
    if (base / MARKER).exists():
        return {"backup": False, "why": "restoring"}
    clock = now is None
    now = time.time() if clock else now
    state = read_json(base / STATE)
    looked = read_json(base / CHECK)
    inv = moving.read_inventory(config or base / ".config" / "bipagents" / "bridge.toml", base)
    found = fingerprint(inv, base)
    if found["sum"] != looked.get("sum"):   # it changed since the last look: after it, when the files say
        change = max(min(found["newest"], now), float(looked.get("at") or 0))
    else:
        change = float(looked.get("change") or min(found["newest"], now))
    backed = looked.get("backed") or {}
    changed = backed.get("sum") != found["sum"]
    last_ok = state.get("last_ok") if isinstance(state.get("last_ok"), (int, float)) else None
    failed_at = state.get("failed_at") if isinstance(state.get("failed_at"), (int, float)) else None
    go, why = decide(now, changed, change, last_ok, failed_at)
    was = backed.get("areas") or {}
    seen = {"sum": found["sum"], "at": now, "change": change, "files": found["files"], "why": why,
            "changed": sorted(k for k in set(found["areas"]) | set(was) if found["areas"].get(k) != was.get(k))[:20]}
    if not changed and last_ok and not (failed_at and failed_at > last_ok) and not state.get("unread"):
        seen["current_at"] = now   # all of it is in the last backup that worked (the seat agent tells the guichet)
    write_private(base / CHECK, {**read_json(base / CHECK), **seen})   # read again: a backup may have just ended
    if not go:
        return {"backup": False, "why": why}
    overdue = last_ok is None or now - last_ok >= 2 * 3600
    with one_at_a_time(base, wait, server) as (busy, lock_fd):
        if busy == "this place":
            return {"backup": False, "why": "this place's other backup is running"}
        if busy == "server" and not overdue:
            return {"backup": False, "why": "another place of this server is backing up"}
        # A backup may have ended while this one waited (the button's): nothing to add then.
        if (read_json(base / CHECK).get("backed") or {}).get("sum") == found["sum"] and \
                read_json(base / STATE).get("last_ok") != last_ok:
            return {"backup": False, "why": "backed up meanwhile"}
        done = _backup(base, config, lock_fd, now=time.time() if clock else now)
    request_cleanup(base, done)
    return {"backup": True, "why": why, **done}


def request_cleanup(base: Path, backed: Dict) -> None:
    """After releasing both locks. The independent timer also covers a missed start and idle places."""
    try:
        if backed.get("skipped") or not (base / ".config/systemd/user" / f"{THIN_UNIT}.service").is_file():
            return
        if thin_due(read_json(base / THIN_STATE) or backed, backed["last_ok"]):
            subprocess.run(["systemctl", "--user", "start", "--no-block", f"{THIN_UNIT}.service"],
                           timeout=5, check=True)
    except (OSError, ValueError, TypeError, subprocess.SubprocessError):
        print("Could not request backup cleanup. Its timer will retry.", file=sys.stderr, flush=True)


def thin_diagnostics(pid: int, proc: Path = Path("/proc"), root: Path = Path("/sys/fs/cgroup")) -> Dict:
    """Read only kernel counters and the child's state. Never copy a command line or environment."""
    def value(path: Path) -> str:
        try:
            return " ".join(path.read_text(encoding="ascii").split())[:512]
        except (OSError, UnicodeError):
            return "unavailable"

    child = proc / str(pid)
    # The command in parentheses can itself contain spaces and parentheses.
    stat = value(child / "stat").rpartition(") ")[2].split()
    report = {"state": stat[0] if stat else "unavailable", "wchan": value(child / "wchan")}
    group = _backup_slice(proc / "self/cgroup", root)
    if group:
        for name in (THIN_SLICE, BACKUP_SLICE):
            folder = group.parent / name
            report[name] = {key: value(folder / key) for key in
                            ("memory.current", "memory.high", "memory.events", "memory.pressure", "io.pressure",
                             "cpu.pressure")}
    place = _place_slice(proc / "self/cgroup", root)
    if place:
        report[place.name] = {key: value(place / key) for key in
                              ("memory.current", "memory.high", "memory.max", "memory.swap.current", "memory.events")}
    return report


def restic(args: List[str], env: Dict[str, str], timeout: float = 3600,
           *, on_timeout: Optional[Callable[[int], None]] = None,
           pass_fds: Tuple[int, ...] = ()) -> subprocess.CompletedProcess:
    # A verbose forget prints the paths of every snapshot. Never collect it.
    stdout = subprocess.DEVNULL if args[0] in ("forget", "prune") else subprocess.PIPE
    cmd = ["restic", *args]
    if on_timeout is None:
        return subprocess.run(cmd, env=env, stdout=stdout, stderr=subprocess.PIPE, text=True, timeout=timeout,
                              pass_fds=pass_fds)
    # subprocess.run kills the child before raising TimeoutExpired. Observe it first, then give
    # restic a chance to release its own lock. Keep our repository lock until the child exits.
    with subprocess.Popen(cmd, env=env, stdout=stdout, stderr=subprocess.PIPE, text=True,
                          start_new_session=True, pass_fds=pass_fds) as process:
        try:
            out, err = process.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            try:
                on_timeout(process.pid)
            finally:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.communicate(timeout=5)
                except subprocess.TimeoutExpired:
                    with contextlib.suppress(ProcessLookupError):
                        os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
            raise
        return subprocess.CompletedProcess(cmd, process.returncode, out, err)


def _initialized(env: Dict[str, str], lock_fd: int) -> bool:
    found = restic(["cat", "config"], env, timeout=120, pass_fds=(lock_fd,))
    if found.returncode == 0:
        return True
    if found.returncode == 10 or "does not exist" in found.stderr or "Is there a repository" in found.stderr:
        return False
    raise BackupError("the repository couldn't be opened: " + _short(found.stderr))


def _short(text: str) -> str:
    lines = [line for line in text.strip().splitlines() if line.strip()]
    return (lines[-1] if lines else "no output")[:300]


def _check_staging(base: Path, folder: Path) -> Optional[Path]:
    """Old plans could omit state before the first backup. Refuse an unprotected
    stage without trying to move live files. Plain and vault-only places return None."""
    from . import space
    root = vault_keys.space_dir(base)
    settings_file = root / "space.json"
    mount = root / "open"
    marker = mount / space.MARKER

    def present(path: Path) -> bool:
        try:
            path.lstat()  # a dangling link is not evidence that the file is absent
        except FileNotFoundError:
            return False
        return True

    try:
        if root.is_symlink() or mount.is_symlink() or present(root / "locked.json"):
            raise ValueError
        enabled = False
        if present(settings_file):
            if settings_file.is_symlink() or not settings_file.is_file():
                raise ValueError
            enabled = json.loads(settings_file.read_text(encoding="utf-8"))["enabled"]
        if enabled is False:
            # Like private_temp::protected_root, distinguish a completed rollback
            # or vault-only install from an interrupted switch.
            if any(present(path) for path in (root / "cipher", root / "share", marker)):
                raise ValueError
            return None
        state = mount / "state"
        if (enabled is not True or marker.is_symlink() or not marker.is_file()
                or state.is_symlink() or not state.is_dir()
                or (base / folder.parent).resolve(strict=True) != state.resolve(strict=True)
                or (base / folder).is_symlink()
                or (folder == STAGE and any((base / STAGE / child).is_symlink() for child in ("sqlite", "volumes")))):
            raise ValueError
        return mount
    except (OSError, RuntimeError, TypeError, KeyError, ValueError) as exc:
        raise BackupError("Cannot verify the encrypted space for backup or restore staging.") from exc


def _blocked(base: Path, operation: str, *, orphan: bool) -> BackupError:
    """The backup controller owns OWN_LOCK or the service lock. Only the latter may update cleanup state."""
    message = f"restic from the previous {operation} still holds the repository lock after the stop"
    print(message, file=sys.stderr, flush=True)
    now = time.time()
    state = read_json(base / STATE)
    if not state.get("restic_blocked"):
        state.update(last_error=message, failed_at=now, restic_blocked=True)
        write_private(base / STATE, state)
    if orphan and operation == "cleanup":
        path = base / THIN_STATE
        cleanup = read_json(path)
        if cleanup.get("thin_error") != message:
            interrupted(cleanup)
            cleanup["thin_error"] = message
            cleanup.setdefault("thin_failed_at", now)
            cleanup.setdefault("thin_failing_since", now)
            write_private(path, cleanup)
    return BackupError(message)


@contextlib.contextmanager
def repository_access(base: Path, *, cleaning: bool) -> Iterator[Optional[int]]:
    """Only Python holds the service lock. A busy repository after acquiring it means a surviving child."""
    for name in (SERVICE_LOCK, THIN_LOCK):
        _check_staging(base, name)
    (base / THIN_LOCK).parent.mkdir(parents=True, exist_ok=True)
    flags = os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW
    with os.fdopen(os.open(base / SERVICE_LOCK, flags, 0o600), "r+") as service, \
            os.fdopen(os.open(base / THIN_LOCK, flags, 0o600), "r+") as lock:
        controller = service.fileno()
        status = base / THIN_STATE
        stopped = False
        if not _take(controller, time.monotonic()):
            if cleaning:
                yield None
                return
            if read_json(status).get("thin_preemptions", 0) >= THIN_PREEMPTIONS:
                wait = THIN_MINUTES * 60 + THIN_STOP_SECONDS
            else:
                stopped = True
                try:
                    subprocess.run(["systemctl", "--user", "stop", f"{THIN_UNIT}.service"], timeout=30, check=False)
                except subprocess.TimeoutExpired:
                    pass  # the lock below is authoritative
                wait = 5
            if not _take(controller, time.monotonic() + wait):
                raise _blocked(base, "cleanup", orphan=False)
        fd = lock.fileno()
        if not _take(fd, time.monotonic()):
            operation = "cleanup" if os.pread(controller, 1, 0) == b"C" else "backup"
            error = _blocked(base, operation, orphan=True)
            if cleaning:
                yield None
                return
            raise error
        # The marker is meaningful only while the repository is locked. No PID reuse or process inspection.
        os.pwrite(controller, b"C" if cleaning else b"B", 0)
        if stopped:
            # Only after the service and its child have let go. Preserve any real incident.
            state = read_json(status)
            if state.pop("thin_started_at", None) is not None:
                state["thin_preemptions"] = state.get("thin_preemptions", 0) + 1
                write_private(status, state)
        yield fd


def run(base: Optional[Path] = None, config: Optional[Path] = None, now: Optional[float] = None) -> Dict:
    """One backup. Maintenance runs only in its own service."""
    base = base or home()
    with one_at_a_time(base, 1800) as (busy, lock_fd):
        if busy == "this place":
            raise BackupError("this place is already backing up")
        done = _backup(base, config, lock_fd, now)
    request_cleanup(base, done)
    return done


def _backup(base: Path, config: Optional[Path], lock_fd: int, now: Optional[float], *, complete=False) -> Dict:
    from . import moving
    _check_staging(base, STAGE)
    data = settings(base)
    state_path = base / STATE
    state = read_json(state_path)
    state.pop("restic_blocked", None)
    if (base / THIN_STATE).exists():
        # The cleanup timer has imported the old fields. Only the backup writes this file.
        state = {k: v for k, v in state.items() if not k.startswith("thin_") and k not in ("pruned", "retention")}
    if not data.get("url") or not data.get("token") or not data.get("password"):
        raise BackupError("this place has no backups set up")
    if not claimed(base):
        state["skipped"] = "not paired yet"
        return state
    now = time.time() if now is None else now
    env = environment(data, base)
    try:
        # Every restic child holds the repository lock until exit, even if Python dies and
        # restic stops refreshing its own lock. Never pass the server's backup lock to a child.
        try:
            restic(["unlock"], env, timeout=120, pass_fds=(lock_fd,))
        except subprocess.TimeoutExpired:
            pass   # the next command says what is wrong
        if not _initialized(env, lock_fd):
            made = restic(["init"], env, timeout=300, pass_fds=(lock_fd,))
            if made.returncode != 0:
                raise BackupError("the repository couldn't be made: " + _short(made.stderr))
        inv = moving.read_inventory(config or base / ".config" / "bipagents" / "bridge.toml", base)
        clean_partials(inv)   # what a killed restore left half-written
        stage = base / STAGE
        stage.mkdir(parents=True, exist_ok=True)
        seen = {k: v for k, v in read_json(stage / "seen.json").items() if isinstance(v, list)}
        machine = SimpleNamespace(system="linux" if os.uname().sysname == "Linux" else "macos", tailscale=None,
                                  tailnet_name=None)
        manifest = moving.manifest(inv, machine)
        manifest["stage"] = str(stage)
        manifest["encrypted_space"] = _check_staging(base, STAGE) is not None
        from . import volumes
        manifest["volumes"] = volumes.kept(inv.data_dir)
        manifest["sqlite_paths"] = {}
        found = fingerprint(inv, base)   # before the files go: a change while they do calls for another backup
        locks = moving.SqliteLocks(now, state.get("sqlite_locked_since"))
        try:
            lost: Dict[str, bool] = {}
            listed = list(files(inv, stage, seen, locks=locks, sqlite_paths=manifest["sqlite_paths"], lost=lost))
        finally:
            if locks.since is not None:
                state["sqlite_locked_since"] = locks.since
        if complete and lost:   # before restic: the snapshot of before stays the latest
            _tell(lost)
            raise BackupError(INCOMPLETE)
        expected = len({path for path in listed if not path.is_symlink()})
        write_private(stage / "manifest.json", manifest)
        write_private(stage / "seen.json", seen)
        listing = stage / "files"
        with open(listing, "wb") as fh:
            for path in listed:
                fh.write(os.fsencode(str(path)) + b"\0")
        done = restic(["backup", "--files-from-raw", str(listing), "--host", HOST, "--tag", "bipagents", "--json",
                       "--quiet"], env, pass_fds=(lock_fd,))
        if done.returncode not in (0, 3):   # 3: some files couldn't be read (written by a sandbox): the rest is kept
            raise BackupError("the backup failed: " + _short(done.stderr))
        summary = _summary(done.stdout)
        lost.update(_not_taken(done.stderr))
        unread = sum(not gone for gone in lost.values())   # gone meanwhile: normal while the place is used
        if unread or (complete and lost):
            _tell(lost)
        # restic 0.18 ends with 0 for a listed file it no longer finds: its count tells
        if complete and (done.returncode or lost or locks.warning or not summary.get("snapshot_id")
                         or summary.get("total_files_processed") != expected):
            raise BackupError(INCOMPLETE)
        # Keep rollback copies through failed, partial or still-locked backups.
        # The old installer can regenerate its cache from the live databases.
        if done.returncode == 0 and summary.get("snapshot_id") and not locks.warning:
            _discard_legacy_mirrors(stage)
        runtimes = personal_runtime_bytes(inv, base)
        backed = summary.get("total_bytes_processed")
        # The place's used space (the bridge's /v1/backup used_bytes, against its 5 GB): what was backed up, and
        # what its agents installed for themselves.
        state.update({"last_ok": now, "snapshot": summary.get("snapshot_id"),
                      "files": summary.get("total_files_processed"),
                      "bytes": (backed + runtimes) if isinstance(backed, int) else backed,
                      "backed_bytes": backed, "runtime_bytes": runtimes, "added": summary.get("data_added")})
        if locks.warning:
            state["last_error"] = locks.warning
            state["sqlite_raw"] = True
        else:
            for field in ("last_error", "sqlite_locked_since", "sqlite_raw"):
                state.pop(field, None)
        # More unread than last time: one more try at the next look, then the day's backup only.
        again = locks.warning or unread > (state.get("unread") or 0)
        state["unread"] = unread
        looked = read_json(base / CHECK)
        # A raw copy may lack the latest writes. Keep trying even if releasing
        # the lock changes neither the file nor its journal.
        looked["backed"] = {"sum": None if again else found["sum"], "areas": found["areas"], "at": now}
        write_private(base / CHECK, looked)
    except BackupError as exc:
        state["last_error"] = str(exc)
        state["failed_at"] = now
        write_private(state_path, state)
        if complete:   # the place goes on here: an ordinary backup of what it holds, changed or not
            looked = read_json(base / CHECK)
            looked["backed"] = {**(looked.get("backed") or {}), "sum": None}
            write_private(base / CHECK, looked)
        raise
    write_private(state_path, state)
    return state


@contextlib.contextmanager
def _cleanup_slot() -> Iterator[Optional[Tuple[int, ...]]]:
    """Never queue behind another place. The next timer tick will try again."""
    try:
        fd = os.open(SERVER_LOCK.with_name("backup-thin.lock"), os.O_RDONLY | os.O_NOFOLLOW)
    except FileNotFoundError:
        # A standalone install has neither file. During a server upgrade wait for the seat agent.
        yield None if SERVER_LOCK.exists() else ()
        return
    except OSError:
        yield None  # never bypass a server lock that cannot be opened
        return
    with os.fdopen(fd, "rb"):
        yield (fd,) if _take(fd, time.monotonic()) else None


def cleanup(base: Optional[Path] = None, now: Optional[float] = None) -> Dict:
    """Update THIN_STATE under the service lock. An unexpected stop survives even a reboot."""
    base = base or home()
    now = time.time() if now is None else now
    deadline = time.monotonic() + THIN_BUDGET
    with repository_access(base, cleaning=True) as acquired:
        if acquired is None or not claimed(base) or (base / MARKER).exists():
            return {}
        data = settings(base)
        backed = read_json(base / STATE)
        if not backed.get("last_ok") or not all(data.get(k) for k in ("url", "token", "password")):
            return {}
        path = base / THIN_STATE
        state = read_json(path)
        if not state:
            # Upgrade from inline maintenance. Keep the start of an ongoing incident.
            state = {k: v for k, v in backed.items() if k.startswith("thin_") or k in ("pruned", "retention")}
        if "thin_started_at" in state:
            interrupted(state)
            write_private(path, state)
        if not thin_due(state, now):
            return state
        with _cleanup_slot() as slot:
            if slot is None:
                # A surviving child on another place can keep the slot indefinitely. Report persistent
                # delays on the same clock as failures, but do not impose the six-hour failure backoff.
                if "thin_failing_since" not in state:
                    state["thin_failing_since"] = now
                    state["thin_error"] = "postponed: the server cleanup lock is unavailable"
                    write_private(path, state)
                return state
            state["thin_started_at"] = now
            write_private(path, state)
            thin(state, environment(data, base), now, path, deadline, (acquired, *slot), backed)
        state.pop("thin_started_at", None)
        state.pop("thin_preemptions", None)
        write_private(path, state)
        return state


def interrupted(state: Dict) -> None:
    """Only unexpected stops leave the start marker. Count each one once."""
    state.pop("thin_preemptions", None)
    started = state.pop("thin_started_at", None)
    if isinstance(started, (int, float)) and not isinstance(started, bool):
        state["thin_error"] = "interrupted: its process was stopped before it ended"
        state["thin_failed_at"] = started
        state.setdefault("thin_failing_since", started)


def thin_due(state: Dict, now: float) -> bool:
    """Whether maintenance is due: once a day, or at once under a new rule (`RETENTION`); THIN_RETRY
    after a thinning that failed."""
    failed = state.get("thin_failed_at")
    if isinstance(failed, (int, float)) and now - failed < THIN_RETRY:
        return False
    return now - float(state.get("pruned") or 0) >= PRUNE_EVERY or state.get("retention") != RETENTION


def _times(ids: List[str], table: str) -> Dict[str, float]:
    """When each of these snapshots was made, from `restic snapshots --compact` in UTC (the JSON carries every path);
    those of another host or without our tag left out. restic only warns about one it can't read: all or an error."""
    rows = re.findall(r"^([0-9a-f]{8})  (\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)  (.*)$", table, re.M)
    full = {name[:8]: name for name in ids}
    if len(full) != len(ids) or sorted(row[0] for row in rows) != sorted(full):
        raise BackupError("snapshots: some could not be read, nothing removed")
    return {full[short]: datetime.strptime(at + "Z", "%Y-%m-%d %H:%M:%S%z").timestamp()
            for short, at, rest in rows if re.match(rf"{HOST}  +bipagents(  |$)", rest)}


def _outdated(times: Dict[str, float], now: float) -> List[str]:
    """What the rule lets go, oldest first, as restic's --keep-within 2h --keep-within-hourly 48h --keep-within-daily
    20d: from the newest snapshot, all of KEEP_ALL, the last of each local hour, then of each local day; and the
    oldest inside KEEP_DAYS. Times are to the second: those of the same second stay or go together. One dated in the
    future stays, and never counts as the newest. Applied to some of the snapshots only, it lets nothing go that it
    would keep among them all: the later one that replaces each is there."""
    newest = max((at for at in times.values() if at <= now), default=None)
    if newest is None:
        return []
    days, oldest = (datetime.fromtimestamp(newest) - timedelta(days=KEEP_DAYS)).timestamp(), min(times.values())
    kept, seen = set(), set()
    for at in sorted(set(times.values()), reverse=True):
        local = datetime.fromtimestamp(at).timetuple()
        new = {mark for since, mark in ((newest - KEEP_ALL, at), (newest - KEEP_HOURLY, local[:4]), (days, local[:3]))
               if at >= since} - seen
        if new or at == oldest >= days:
            seen |= new
            kept.add(at)
    return sorted((name for name, at in times.items() if at not in kept), key=times.__getitem__)


def thin(state: Dict, env: Dict[str, str], now: float, path: Path, deadline: float, locks: Tuple[int, ...],
         backed: Dict) -> None:
    """The history thinned, in two steps: the snapshots outside the retention window forgotten, THIN_PACK at a time,
    then what no snapshot needs any more pruned (heavy: the repository's index in memory, bounded by `memory_env`;
    only when the place has THIN_ROOM_MB of room left).
    Nothing is forgotten when the last backup's snapshot (`backed`) isn't listed and recognised, or one asked for
    wasn't dated.
    A step that fails never stops the backups: why is kept (`thin_error`, `thin_failing_since`), it is tried again
    THIN_RETRY later (at the timer's next look when 50 went, whatever the pack: a late place catches up), and a lock it left is
    lifted by the next backup's `restic unlock` (02/12: a prune killed at the place's memory ceiling had silently
    stopped them)."""
    env = {**env, "TZ": "UTC"}   # the hour that comes twice in October stays two hours in what restic prints
    files = backed.get("files")
    size = max(1, min(THIN_PACK, THIN_PATHS // files)) if isinstance(files, int) and files > 0 else THIN_PACK
    removed = 0

    def failed(reason: str) -> None:
        state["thin_error"] = reason
        if removed < 50:
            state["thin_failed_at"] = now
        state.setdefault("thin_failing_since", now)

    def step(*args: str) -> str:
        timeout = min(THIN_TIMEOUTS[args[0]], max(0, deadline - time.monotonic()))
        message = f"{args[0]}: exit 124: timed out after {int(timeout)} s"

        def expired(pid: int) -> None:
            # Persist before waiting for a task that may be stuck in uninterruptible I/O.
            state["thin_diagnostics"] = {"step": args[0], "at": time.time(), **thin_diagnostics(pid)}
            failed(message)
            state.pop("thin_started_at", None)
            state.pop("thin_preemptions", None)
            print(state["thin_error"], json.dumps(state["thin_diagnostics"]), file=sys.stderr, flush=True)
            write_private(path, state)

        if timeout <= 0:
            raise BackupError(f"{args[0]}: exit 124: cleanup time budget exhausted")
        try:
            # A task in uninterruptible I/O may outlive Python when systemd stops the unit.
            # Keep both the repository and server cleanup locks, never the server backup lock.
            done = restic(list(args), env, timeout=timeout, on_timeout=expired, pass_fds=locks)
        except subprocess.TimeoutExpired:
            raise BackupError(message) from None
        if done.returncode:
            raise BackupError(f"{args[0]}: exit {done.returncode}: {_short(done.stderr)}")
        return done.stdout

    try:
        # A previous cleanup may have been killed while the place was idle, without a backup since.
        step("unlock")
        ids = sorted(step("list", "snapshots", "--quiet").split(), key=lambda name: name != backed.get("snapshot"))
        if ids[:1] != [backed.get("snapshot")] or not all(re.fullmatch("[0-9a-f]{64}", name) for name in ids):
            raise BackupError("list: the last backup is not in it, nothing removed")
        times: Dict[str, float] = {}
        # Half the time at most to date them: a very late place removes what it can among those dated so far.
        while ids and deadline - time.monotonic() > THIN_BUDGET / 2:
            pack, ids = ids[:size], ids[size:]
            times.update(_times(pack, step("snapshots", "--quiet", "--compact", *pack)))
        if backed["snapshot"] not in times:   # dated first: restic writes the host or the tag another way
            raise BackupError("snapshots: the last backup was not recognised, nothing removed")
        gone = [name for name in _outdated(times, now) if name != backed["snapshot"]]
        for at in range(0, len(gone), size):
            step("forget", "--quiet", *gone[at:at + size])
            removed += len(gone[at:at + size])
        if ids:
            raise BackupError(f"snapshots: exit 124: {len(ids)} left for the next pass")
        room = room_mb()
        if room is not None and room < THIN_ROOM_MB:
            # its memory and swap nearly full: the prune would hold it stuck at its MemoryHigh, its programs waiting
            # (the state `unstick` stops a program in); the snapshots are forgotten already, the prune waits
            raise BackupError(f"prune: exit 1: postponed: the place has {room} MB of room left, the prune needs "
                              f"{THIN_ROOM_MB}")
        step("prune", "--quiet", *PRUNE)
    except BackupError as exc:
        return failed(str(exc))
    state.update(pruned=now, retention=RETENTION)
    for key in ("thin_error", "thin_failed_at", "thin_failing_since", "thin_diagnostics"):
        state.pop(key, None)


INCOMPLETE = "Final backup incomplete."


def _not_taken(stderr: str) -> Dict[str, bool]:
    """What restic says it couldn't read, as `_walk`'s `lost`."""
    lost: Dict[str, bool] = {}
    for line in stderr.splitlines():
        with contextlib.suppress(ValueError, KeyError, TypeError, AttributeError):
            item = json.loads(line)
            if item["during"] == "archival":
                lost[item["item"]] = item["error"]["message"].endswith("no such file or directory")
    return lost


def _tell(lost: Dict[str, bool]) -> None:
    """In the place's journal, whoever runs the backup (a move's root side drops our stderr): paths only, a few."""
    named = ", ".join(f"{path!r}{' (gone)' if gone else ''}" for path, gone in list(lost.items())[:10])
    syslog.syslog(syslog.LOG_WARNING, f"bipagents-backup: {len(lost)} not backed up: {named}")


def _summary(output: str) -> Dict:
    for line in reversed(output.strip().splitlines()):
        try:
            item = json.loads(line)
        except ValueError:
            continue
        if isinstance(item, dict) and item.get("message_type") == "summary":
            return item
    return {}


def units(repo: Path, python: Path) -> List[Tuple[str, str]]:
    """The systemd user services, at the lowest priority: a backup now (the app's button: the bridge starts it), the
    timer's look (`check`, without the installer's command line: lighter every 5 minutes), and its timer, each place
    of a server at its own minute of the five (FixedRandomDelay: the same delay every time for this account)."""
    head = ("[Unit]\nDescription=BipAgents: {what}\nAfter=network-online.target\n\n"
            "[Service]\nSlice={slice_name}\nType=oneshot\nNice=19\nIOSchedulingClass=idle\nTimeoutStartSec={limit}\n"
            f"Environment=PYTHONPATH={repo / 'installer'}\nWorkingDirectory={repo}\n")
    normal = dict(slice_name=BACKUP_SLICE, limit="3h")
    service = head.format(**normal, what="this place's backup to the guichet, now") + \
        f"ExecStart={python} -m bipinstall backup --quiet\n"
    looking = head.format(**normal, what="back this place up when something changed") + \
        f"ExecStart={python} -m bipinstall.backup --quiet --if-needed\n"
    timer = ("[Unit]\nDescription=BipAgents: look every 5 minutes whether this place has something to back up\n\n"
             f"[Timer]\nOnCalendar=*:0/5\nRandomizedDelaySec=4min\nFixedRandomDelay=true\nAccuracySec=10s\n"
             f"Unit={CHECK_UNIT}.service\n\n[Install]\nWantedBy=timers.target\n")
    cleanup_slice = f"[Unit]\nDescription=BipAgents: backup cleanup\n\n[Slice]\nMemoryHigh={THIN_HIGH_MB}M\n"
    cleanup_service = head.format(what="clean up this place's backups", slice_name=THIN_SLICE,
                                  limit=f"{THIN_MINUTES}min") + (
        f"TimeoutStopSec={THIN_STOP_SECONDS}s\nKillMode=control-group\nEnvironment=GOMEMLIMIT=192MiB\n"
        f"ExecStart={python} -m bipinstall.backup --quiet --thin\n")
    # Spread the first cleanup across accounts updated together, without delaying subsequent retries.
    first = 120 + secrets.randbelow(THIN_SPREAD)
    cleanup_timer = ("[Unit]\nDescription=BipAgents: check whether backup cleanup is due\n\n"
                     f"[Timer]\nOnActiveSec={first}s\nOnUnitInactiveSec=7min\n"
                     "RandomizedDelaySec=1min\nAccuracySec=10s\n"
                     "[Install]\nWantedBy=timers.target\n")
    return [(BACKUP_SLICE, BACKUP_SLICE_UNIT), (f"{UNIT}.service", service), (f"{CHECK_UNIT}.service", looking),
            (f"{UNIT}.timer", timer), (THIN_SLICE, cleanup_slice), (f"{THIN_UNIT}.service", cleanup_service),
            (f"{THIN_UNIT}.timer", cleanup_timer)]


def install_timer(runner, repo: Path, python: Path, base: Optional[Path] = None) -> None:
    """The units written (again: an update rewrites the hourly timer of before), the timer restarted on its new
    schedule. A place whose space is encrypted (space.py) has its backup wait for the open folder: its look too."""
    from .space import DROP_IN
    folder = (base or home()) / ".config" / "systemd" / "user"
    for name, text in units(repo, python):
        runner.log.append(f"write {folder / name}")
        if not runner.dry:
            folder.mkdir(parents=True, exist_ok=True)
            (folder / name).write_text(text, encoding="utf-8")
    gate = folder / f"{UNIT}.service.d" / DROP_IN
    if gate.is_file():
        for unit in (CHECK_UNIT, THIN_UNIT):
            target = folder / f"{unit}.service.d" / DROP_IN
            runner.log.append(f"write {target}")
            if not runner.dry:
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(gate.read_text(encoding="utf-8"), encoding="utf-8")
    timers = [f"{UNIT}.timer", f"{THIN_UNIT}.timer"]
    runner.run(["systemctl", "--user", "daemon-reload"])
    runner.run(["systemctl", "--user", "enable", *timers])
    runner.run(["systemctl", "--user", "restart", *timers])


# -- restore: a place moved after an outage gets its person's last backup back ---------------------------------------

RESTORE_TMP = Path(".local") / "state" / "bipagents" / "restore"
MARKER = Path(".config") / "bipagents" / "restoring.json"   # the bridge says « restoring » while it is here
STEPS = ("Fetching your last backup", "Putting your agents back", "Adjusting them to this server",
         "Restarting your agents")


def progress(base: Path, step: int, done: bool = False, error: Optional[str] = None) -> None:
    """What the app shows (the bridge reads the install's progress file: GET /v1/setup)."""
    label = error or (STEPS[step - 1] if 1 <= step <= len(STEPS) else "Ready")
    write_private(base / ".config" / "bipagents" / "setup-progress.json",
                  {"step": step, "total": len(STEPS), "label": label, "done": done, "restoring": not done,
                   "error": error})


def _plain_snapshot(env: Dict[str, str]) -> str:
    """Check the manifest in memory before writing any file to a plain target.
    Pin that same snapshot for restore, even if a newer one arrives."""
    # `latest`, not `--latest 1`: that one loads every snapshot at once (THIN_SLICE) and gives one per list of files.
    result = restic(["snapshots", "--host", HOST, "--json", "latest"], env)
    try:
        if result.returncode:
            raise ValueError
        snapshot, = json.loads(result.stdout)
        identity = snapshot["id"]
        path, = [p for p in snapshot["paths"] if p.endswith("/" + str(STAGE / "manifest.json"))]
        if not re.fullmatch("[0-9a-f]{64}", identity):
            raise ValueError
        manifest = restic(["dump", identity, path], env)
        if manifest.returncode:
            raise ValueError
        info = json.loads(manifest.stdout)
        if not isinstance(info["roots"]["data"], str):
            raise ValueError
    except (ValueError, KeyError, TypeError) as exc:
        raise BackupError("Cannot verify the backup before restoring it.") from exc
    _require_protected_target(info, None)
    return identity


def fetch(base: Path, key: str, *, pinned: Optional[str] = None) -> Path:
    """The last backup, into a folder of this account, with the key the phone gave back. The key becomes this
    place's (its backups go on into the same repository)."""
    mount = _check_staging(base, RESTORE_TMP)
    data = dict(settings(base), password=key)
    if not data.get("url"):
        raise BackupError("this place has no backups set up")
    env = environment(data, base)
    opened = restic(["cat", "config"], env, timeout=120)
    if opened.returncode != 0:
        wrong = "wrong password" in opened.stderr or opened.returncode == 12
        raise BackupError("this key doesn't open these backups" if wrong
                          else "the backups can't be reached: " + _short(opened.stderr))
    restic(["unlock"], env, timeout=120)   # locks the dead server left behind
    if pinned is not None:
        if mount is None or not re.fullmatch("[0-9a-f]{64}", pinned):
            raise BackupError("A protected move needs its exact snapshot and an open encrypted space.")
    snapshot = (pinned or "latest") if mount is not None else _plain_snapshot(env)
    target = base / RESTORE_TMP
    import shutil
    # Restic verifies existing chunks and only fetches missing data. Reuse
    # scratch space solely for the same immutable snapshot on protected storage.
    resume = target.with_name("restore-snapshot.json")
    same = pinned is not None and read_json(resume).get("snapshot") == pinned
    if target.exists() and not same:
        shutil.rmtree(target)
    target.mkdir(parents=True, exist_ok=True)
    args = ["restore", snapshot, "--host", HOST, "--target", str(target)]
    if pinned is not None:
        write_private(resume, {"snapshot": pinned})
        args.append("--delete")  # discard files outside this snapshot on retry
    else:
        resume.unlink(missing_ok=True)
    got = restic(args, env)
    if got.returncode != 0:
        raise BackupError("the last backup couldn't be fetched: " + _short(got.stderr))
    if mount is not None:
        # Refuse incompatible layouts before changing the local password or
        # stopping services. put_back checks again at the actual copy boundary.
        from . import moving
        try:
            info, _ = _manifest(target)
            destination = _place_target(base, moving.REPO, None)
            _restore_space_roots(base, mount, info, destination, target)
        except Exception:
            if pinned is None:
                shutil.rmtree(target, ignore_errors=True)
            raise
    else:
        try:
            _require_protected_target(_manifest(target)[0], mount)
        except Exception:
            shutil.rmtree(target, ignore_errors=True)
            raise
    set_password(key, base)
    return target


def _manifest(fetched: Path) -> Tuple[Dict, Path]:
    found = sorted(fetched.glob("**/.local/state/bipagents/backup-stage/manifest.json"))
    if not found:
        raise BackupError("the backup holds no manifest")
    return json.loads(found[0].read_text(encoding="utf-8")), found[0].parent


def _inside(fetched: Path, path: str) -> Path:
    return fetched / path.lstrip("/")


def _copy(src: Path, dst: Path, skip=None) -> None:
    """`src` (a file, a link or a folder, whole) at `dst`, over what is there. Each file and link is written beside
    its place then renamed over it, never written into: a program running from the old file (the bridge, a helper:
    « Text file busy » on Linux) or a reader holding it keeps its own, and a stop halfway leaves no half file.
    `skip(dst)`: paths left as they are here."""
    import shutil
    if skip is not None and skip(dst):
        return
    if src.is_dir() and not src.is_symlink():
        if dst.is_symlink() or (dst.exists() and not dst.is_dir()):
            dst.unlink()
        dst.mkdir(parents=True, exist_ok=True)
        for child in sorted(src.iterdir()):
            _copy(child, dst / child.name, skip)
        shutil.copystat(src, dst, follow_symlinks=False)
        return
    if not (src.is_symlink() or src.is_file()):
        return   # sockets, pipes: never in a backup
    dst.parent.mkdir(parents=True, exist_ok=True)
    if dst.is_dir() and not dst.is_symlink():
        shutil.rmtree(dst)
    from . import moving
    partial = dst.with_name(f"{moving.PARTIAL_PREFIX}{os.getpid()}-{secrets.token_hex(4)}")   # short: any name fits
    try:
        if src.is_symlink():
            os.symlink(os.readlink(src), partial)
        else:
            shutil.copy2(src, partial)
        os.replace(partial, dst)
    except BaseException:
        partial.unlink(missing_ok=True)
        raise


FRESH_WINS = (("", "public_url"), ("browser", "first_port"), ("browser", "ports"), ("lan", "enabled"),
              ("lan", "port"), ("lan", "address"), ("setup", "file"), ("setup", "progress"),
              # the offer's card switch as this install wrote it (stack.py, 18/11): a backup from before the wave has
              # none, and migrations.json isn't in the backup, so the migration would never come back for it
              ("payments", "offer_cards"))


CARD_SWITCH = ("payments", "offer_cards")


def _card_switch(text: str, value: Optional[str], stuck: List[str]) -> str:
    """The fresh install's card switch on the restored text, whatever the old `[payments]` looks like (a comment in
    its header, an inline table: migrations.py `_with_offer_cards`, checked with tomllib). A shape it can't change
    safely: the restored text as it is, noted in `stuck`. No switch on the fresh install: the restored one stays."""
    if value != "true":
        return text
    from . import migrations
    if migrations._offer_cards(text):
        return text
    try:
        changed = migrations._with_offer_cards(text)
    except Exception:   # never a stopped restore for this key
        changed = text
    if migrations._offer_cards(changed):
        return changed
    stuck.append("payments")
    return text


def _toml_value(text: str, section: str, key: str) -> Optional[str]:
    """A setting's raw value (as written) in a section ("": before the first one)."""
    inside = section == ""
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            inside = stripped == f"[{section}]"
            continue
        found = re.match(rf"\s*{re.escape(key)}\s*=\s*(.+?)\s*$", line) if inside else None
        if found:
            return found.group(1)
    return None


def _set_toml(text: str, section: str, key: str, value: Optional[str]) -> str:
    from . import moving
    if section:
        return moving.set_in_section(text, section, key, value)
    lines = text.splitlines()
    end = next((i for i, line in enumerate(lines) if line.lstrip().startswith("[")), len(lines))
    at = next((i for i in range(end) if lines[i].split("=", 1)[0].strip() == key), None)
    if at is not None:
        if value is None:
            del lines[at]
        else:
            lines[at] = f"{key} = {value}"
    elif value is not None:
        lines.insert(end, f"{key} = {value}")
    return "\n".join(lines) + "\n"


def fresh_state(base: Path) -> Dict:
    """What this place keeps of its own fresh install when another place's files come over it: its door, address,
    browser ports and setup files (FRESH_WINS, as written), its local ports and its backup settings (this seat's
    token). JSON-ready: a planned move (placemove.py) keeps it in a file while the files come."""
    from . import moving
    config = base / ".config" / "bipagents" / "bridge.toml"
    text = config.read_text(encoding="utf-8")
    return {"own": [[section, key, _toml_value(text, section, key)] for section, key in FRESH_WINS],
            "ports": moving.read_inventory(config, base).ports(), "backup": settings(base)}


def _space_folder(mount: Path, name: str, link: Path) -> Path:
    """Only the top-level links installed by space.rs may redirect a restore.
    Never pass an arbitrary link to _copy or change its handling of child links."""
    folder = mount / name
    if (folder.is_symlink() or not folder.is_dir() or not link.is_symlink()
            or not link.is_dir() or link.resolve(strict=True) != folder.resolve(strict=True)):
        raise BackupError("Unexpected folder layout in the encrypted space.")
    return folder


def _bridge_root_matches(inv, expected: Path) -> bool:
    """Config::data_dir is the parent of outbox.db_path, even with an explicit
    data_dir. Inventory.roots does not add a root for a nested database."""
    outbox = inv.toml.get("outbox", {})
    if inv.data_dir != expected or not isinstance(outbox, dict) or "$" in str(expected):
        return False
    if "db_path" not in outbox:
        return True
    db = outbox["db_path"]
    # Hosted paths must survive the home rewrite without env or cwd expansion.
    return (isinstance(db, str) and "$" not in db and Path(db).parent == expected
            and Path(db).name not in ("", "..") and str(Path(db)) == db)


def _restore_space_roots(base: Path, mount: Path, info: Dict, target, fetched: Path) -> Dict[Path, Path]:
    """Cold copy between matching hosted layouts only. Check the entire mapping
    before replacing any file. The target needs its own enrolment to reopen."""
    from . import moving
    info.pop("_vault_files", None)
    roots = info["roots"]
    current = moving.read_inventory(base / CONFIG_DIR / "bridge.toml", base)
    if (not _bridge_root_matches(current, mount / "data") or current.hermes_home != base / ".hermes"
            or current.toml.get("cloud") is not True or current.toml.get("hermes", {}).get("coexist_hermes")
            or (base / CONFIG_DIR / "existing-hermes.json").exists()):
        raise BackupError("Unexpected target settings for the encrypted space.")
    expected = {"hermes": base / ".hermes", "config": base / CONFIG_DIR, "data": mount / "data"}
    if not expected.keys() <= roots.keys() or roots.keys() - expected.keys() - {"space-keyservice", "space-vault", "space-vault-service"}:
        raise BackupError("Unsupported backup roots for the encrypted space.")
    # Before the wave the standard data root contained space/ itself.
    # Only this exact hosted layout may be translated into open/data.
    legacy = moving.rehome(roots["data"], info, target) == mount.parent.parent
    if legacy and set(roots) != set(expected):
        raise BackupError("Overlapping roots in the encrypted space backup.")
    mapped = {}
    for name, dst in expected.items():
        src = _inside(fetched, roots[name])
        logical = mount.parent.parent if legacy and name == "data" else dst
        if (moving.rehome(roots[name], info, target) != logical or src.is_symlink()
                or (src.exists() and not src.is_dir())):
            raise BackupError("Backup layout does not match the encrypted space.")
        mapped[logical] = dst if name == "data" else _space_folder(mount, name, dst)
    if (mount / "data").is_symlink() or not (mount / "data").is_dir():
        raise BackupError("Missing data folder in the encrypted space.")
    # settle() will rewrite this file and clean the managed Hermes home it names.
    # An unverified or personal profile must never become that target.
    config = _inside(fetched, roots["config"]) / "bridge.toml"
    if config.is_symlink() or not config.is_file():
        raise BackupError("Missing configuration for the encrypted space.")
    inv = moving.read_inventory(config, Path(info["source"]["home"]))
    if (inv.toml.get("cloud") is not True or inv.toml.get("hermes", {}).get("coexist_hermes")
            or (config.parent / "existing-hermes.json").exists()
            or inv.hermes_home != Path(roots["hermes"]) or not _bridge_root_matches(inv, Path(roots["data"]))):
        raise BackupError("Backup settings do not match the encrypted space.")
    # A vault follows its person. The disk keeps the target's own grant.
    # Accept only canonical file roots, before replacing any target file.
    sealed = vault_keys.sealed(_inside(fetched, roots["data"]))
    services = {"space-keyservice": "keyservice.json", "space-vault-service": "vault-service.json"}
    if legacy:
        previous = _inside(fetched, roots["data"]) / "space"
        if (previous.is_symlink() or any((previous / f).exists() for f in ("cipher", "share", "rollback"))):
            raise BackupError("Unexpected control folder in the encrypted space backup.")
        if sealed:
            roots["space-vault"] = str(Path(roots["data"]) / "space/vault.share")
            roots["space-keyservice"] = str(Path(roots["data"]) / "space/keyservice.json")
    reported = set(services).intersection(roots)
    if sealed and (len(reported) != 1 or "space-vault" not in roots):
        raise BackupError("Missing sealed vault material for the encrypted space.")
    for label, name in {**services, "space-vault": "vault.share"}.items():
        if label not in roots:
            continue
        old = roots.pop(label)
        source = _inside(fetched, old)
        if (moving.rehome(old, info, target) != mount.parent / name
                or source.is_symlink() or not source.is_file()
                or source.resolve() != fetched.resolve() / source.relative_to(fetched)):
            raise BackupError("Unexpected vault path for the encrypted space.")
        if sealed:
            # Keep these out of the generic copy, SQLite and settings rewrite.
            key = "vault.share" if label == "space-vault" else "vault-service.json"
            info.setdefault("_vault_files", {})[key] = old
    return mapped


def _family_restore_root(fetched: Path, info: Dict) -> Path:
    """The bridge keeps family-agent.json beside its database. On unsealed installations
    outbox.db_path may name a subfolder or another archived root instead of data_dir."""
    from . import moving
    roots = info["roots"]
    try:
        home = Path(info["source"]["home"])
        config = _inside(fetched, roots["config"]) / "bridge.toml"
        if config.is_symlink() or config.resolve() != fetched.resolve() / config.relative_to(fetched):
            raise ValueError
        outbox = moving.read_inventory(config, home).toml.get("outbox", {})
        if "db_path" not in outbox:
            return _inside(fetched, roots["data"])
        db = outbox["db_path"]
        if not isinstance(db, str):
            raise ValueError
        for prefix in ("~/", "$HOME/", "${HOME}/"):
            if db.startswith(prefix):
                db = str(home) + "/" + db[len(prefix):]
                break
        folder = Path(db).parent
        if ("$" in db or not folder.is_absolute() or ".." in Path(db).parts or not Path(db).name
                or not any(folder.is_relative_to(Path(root)) for root in roots.values())):
            raise ValueError
        return _inside(fetched, str(folder))
    except (OSError, KeyError, TypeError, ValueError, RuntimeError) as exc:
        raise BackupError("Cannot locate the family registry in this backup.") from exc


def _private_family_restore(fetched: Path, data: Path) -> None:
    """Prepare only the disposable restore tree. No grant in a snapshot proves current membership.
    Never copy an old, permissive family-agent.json into the new place, even briefly. A planned
    move calls settle directly and keeps the memberships from its stopped source.
    """
    import tempfile

    path = data / "family-agent.json"
    try:
        relative = data.relative_to(fetched)
        if ".." in relative.parts or data.resolve() != fetched.resolve() / relative or path.is_symlink():
            raise ValueError
        def metadata(name):
            source = data / name
            if source.is_symlink():
                raise ValueError
            try:
                source.lstat()
            except FileNotFoundError:
                return {}
            if not source.is_file():
                raise ValueError
            record = json.loads(source.read_text(encoding="utf-8"))
            if not isinstance(record, dict):
                raise ValueError
            return record

        state = metadata(path.name)
        if not isinstance(state, dict) or not isinstance(state.get("agents", []), list):
            raise ValueError
        agents = list(state.get("agents", []))
        if "agent" in state:  # Older states named only the first agent.
            agents.append(state["agent"])
        # As in the bridge's owns_in, a legacy empty name is not an owned agent.
        agents = [a for a in agents if a != ""]
        # The family notebook can outlive the last owned agent. Protect it even
        # without an ownership record, leaving any reader cache byte-for-byte intact.
        book = metadata("family-notebook.json")
        if not agents and "kept" not in book:
            return
        if not all(isinstance(a, str) and a.strip() for a in agents):
            raise ValueError
        members = state.setdefault("members", {})
        pending = state.get("members_review", {})
        if not isinstance(members, dict) or not isinstance(pending, dict):
            raise ValueError
        review = {}
        for agent in dict.fromkeys(agents):
            if members.get(agent) != [] or agent in pending:
                review[agent] = secrets.token_hex(16)
            members[agent] = []  # Explicitly private, including on an older bridge. Missing means all.
        # Renew even an already private choice. Old screens must not widen it.
        state["members_version"] = {a: secrets.token_hex(16) for a in agents if a not in review}
        if review:
            state["members_review"] = review
        else:
            state.pop("members_review", None)
        def replace(destination, record):
            with tempfile.NamedTemporaryFile(dir=data, mode="w", encoding="utf-8", delete=False) as out:
                try:
                    json.dump(record, out, ensure_ascii=False, allow_nan=False)
                    out.flush()
                    os.fsync(out.fileno())
                    out.close()
                    os.replace(out.name, destination)
                finally:
                    Path(out.name).unlink(missing_ok=True)

        # A household id is a name slug. A later link with the same name must not
        # release this author's files or searches. Never replace an earlier seal.
        import hashlib
        links = metadata("households.json").get("households", {})
        if not isinstance(links, dict):
            raise ValueError

        def hold(entry, author):
            if "restored_author" not in entry:
                link = links.get(author)
                key = link.get("key_in") if isinstance(link, dict) else None
                entry["restored_author"] = (hashlib.sha256(key.encode()).hexdigest()
                                            if isinstance(key, str) and key else "")

        index = metadata("shared-files.json") if agents else {}
        pools = index.get("agents", {})
        if not isinstance(pools, dict):
            raise ValueError
        changed = False
        for agent in set(agents):
            pool = pools.get(agent, {})
            if not isinstance(pool, dict):
                raise ValueError
            for entry in pool.values():
                if not isinstance(entry, dict):
                    raise ValueError
                if entry.get("sent") is True and entry.get("household") != "":
                    author = entry.get("household")
                    hold(entry, author if isinstance(author, str) else "")
                    changed = True

        active, private = book.get("kept", []), book.get("kept_private", [])
        if not isinstance(active, list) or not isinstance(private, list):
            raise ValueError
        own = []
        for search in active:
            if not isinstance(search, dict):
                raise ValueError
            author = search.get("by_household")
            if author == "~self":
                own.append(search)
            else:
                hold(search, author if isinstance(author, str) else "")
                private.append(search)
        if changed:
            replace(data / "shared-files.json", index)
        if len(own) != len(active):
            book.update(kept=own, kept_private=private)
            replace(data / "family-notebook.json", book)
        if agents:
            replace(path, state)
    except (OSError, ValueError, RuntimeError) as exc:
        raise BackupError("Cannot restore family membership privately.") from exc


def _database_copies(root: Path, info: Dict) -> Iterator[Tuple[Path, str]]:
    """Resolve the current snapshot's hashes, or the mirrored paths in earlier snapshots."""
    if "sqlite_paths" not in info:
        if root.is_dir():
            for copy in root.rglob("*"):
                if copy.is_file():
                    yield copy, "/" + str(copy.relative_to(root))
        return
    paths = info["sqlite_paths"]
    if not isinstance(paths, dict) or root.is_symlink():
        raise BackupError("Invalid database list in backup manifest.")
    for digest, source in paths.items():
        if (not isinstance(source, str) or not Path(source).is_absolute() or ".." in Path(source).parts
                or not any(Path(source).is_relative_to(folder) for folder in info["roots"].values())):
            raise BackupError("Invalid database path in backup manifest.")
        copy = sqlite_path(Path(source), root.parent)
        if copy.name != digest or copy.is_symlink() or not copy.is_file():
            raise BackupError("Missing or invalid database copy in backup.")
        yield copy, source


def _place_target(base: Path, repo: Path, address: Optional[str]):
    """Use the destination's runtime. Without one, adjust_bridge must still disable isolation."""
    from . import hermes, moving
    return moving.Target(home=base, repo=repo, tailnet_name=None, lan_address=address,
                         sandbox=hermes.sandbox_runtime())


def _require_protected_target(info: Dict, mount: Optional[Path]) -> None:
    # Older snapshots have no flag, but use the encrypted data root.
    data = Path(info.get("roots", {}).get("data") or "")
    if mount is None and (info.get("encrypted_space") or data.parts[-3:] == ("space", "open", "data")):
        raise BackupError("This backup needs an encrypted space. Restore stopped.")


def put_back(fetched: Path, base: Path, repo: Path, address: Optional[str]) -> Dict:
    """The backup's files in this account, over the fresh install, then its settings moved to this place: home and
    local ports (each port once: two blocks may overlap); this place's own door, address, browser ports, setup files
    and backup token stay as the fresh install made them. Returns the backup's manifest."""
    from . import moving, space
    mount = _check_staging(base, RESTORE_TMP)
    info, stage = _manifest(fetched)
    _require_protected_target(info, mount)
    fresh = fresh_state(base)
    target = _place_target(base, repo, address)
    binaries = moving.own_binaries(base)
    data_dir = moving.read_inventory(base / CONFIG_DIR / "bridge.toml", base).data_dir
    destinations = {}
    if mount is not None:
        destinations = _restore_space_roots(base, mount, info, target, fetched)
    sqlite_root = _inside(fetched, info.get("stage") or str(stage)) / "sqlite"
    copies = list(_database_copies(sqlite_root, info))
    fresh_sealed = vault_keys.sealed(data_dir)
    came = info["roots"].get("data")
    backup_data = _inside(fetched, came) if came else None
    _private_family_restore(fetched, _family_restore_root(fetched, info))

    def own(dst: Path) -> bool:
        """This server's own: its bridge binaries (a backup from before 19/11 holds the dead place's), what the
        bridge derives again in its data folder."""
        # The installer reads keys.json on the next enable. It belongs to
        # this account just like the active space/keyservice.json.
        if mount is not None and dst == mount / "config" / space.KEYS.name:
            return True
        parts = moving._relative(dst, data_dir)
        if mount is not None and parts and parts[0] in ("space", "lan", "voices", "migrations.json"):
            return True
        return moving._relative(dst, binaries) is not None or bool(parts and parts[0] in moving.DATA_SKIP)

    for old in info["roots"].values():
        source = _inside(fetched, old)
        if source.exists() or source.is_symlink():
            dst = moving.rehome(old, info, target)
            _copy(source, destinations.get(dst, dst), own)
    if mount is not None:
        for name, old in info.pop("_vault_files", {}).items():
            dst = mount.parent / name
            source = _inside(fetched, old)
            if name == "vault-service.json":
                import filecmp
                # A restore to the original enrolment still supports older bridges.
                if filecmp.cmp(source, mount.parent / "keyservice.json", shallow=False):
                    dst.unlink(missing_ok=True)
                    continue
            _copy(source, dst)
            dst.chmod(0o600)
        if not vault_keys.sealed(backup_data):
            (mount.parent / "vault-service.json").unlink(missing_ok=True)
    if backup_data is not None:
        restored_data = data_dir if mount is not None else moving.rehome(came, info, target)
        info["reseal"] = vault_layout(backup_data, restored_data, fresh_sealed, base)
    for copy, source in copies:
        dest = moving.rehome(source, info, target)
        if mount is not None:
            old_data = moving.rehome(came, info, target)
            if old_data != data_dir and dest.is_relative_to(old_data):
                relative = dest.relative_to(old_data)
                if not relative.parts or relative.parts[0] in ("space", "lan", "bridge", "voices", "migrations.json"):
                    raise BackupError("Unexpected control database in the encrypted space.")
                dest = data_dir / relative
            # The SQLite copies are stored separately from the root trees.
            # A nested link must not send a database or its journals outside.
            parent = dest.parent.resolve()
            if (parent / dest.name).is_relative_to(mount / "config" / space.KEYS.name):
                raise BackupError("Unexpected enrolment database in the encrypted space.")
            if copy.is_symlink() or not any(parent.is_relative_to(dst.resolve()) for dst in destinations.values()):
                raise BackupError("Database outside the encrypted space.")
        for sidecar in ("-wal", "-shm", "-journal"):
            dest.with_name(dest.name + sidecar).unlink(missing_ok=True)
        _copy(copy, dest)
    # The agents' own podman volumes, under their names (volumes.py).
    from . import volumes
    exported = _inside(fetched, info.get("stage") or str(stage)) / "volumes"
    if exported.is_dir():
        staged = base / moving.VOLUMES_STAGE
        staged.mkdir(parents=True, exist_ok=True)
        for tar in exported.glob(f"*{volumes.SUFFIX}"):
            _copy(tar, staged / tar.name)
        info["volumes_restored"] = moving.import_volumes(base)
    settle(info, base, repo, address, fresh, mount=mount)
    return info


def vault_layout(came: Path, data: Path, fresh_sealed: bool, base: Path) -> bool:
    """vault_keys.files_came (kept under this name for placemove.py)."""
    return vault_keys.files_came(came, data, fresh_sealed, base)


def settle(info: Dict, base: Path, repo: Path, address: Optional[str], fresh: Dict,
           *, mount: Optional[Path] = None) -> None:
    """Once another place's files are here (a restore, a planned move): its settings moved to this place (home,
    local ports: first to marks, then to this place's, each port once), this place's own values (`fresh_state`) put
    back, the person's backup key kept with this seat's token."""
    from . import bridgeconf, moving, space
    import tomllib
    config = base / ".config" / "bipagents" / "bridge.toml"
    new_ports = fresh["ports"]
    own_backup = fresh.get("backup") or {}
    target = _place_target(base, repo, address)
    old_toml = tomllib.loads(config.read_text(encoding="utf-8"))
    mapping = {int(info["ports"][k]): int(new_ports[k]) for k in ("hub", "bridge", "desk")
               if k in info["ports"] and int(info["ports"][k]) != int(new_ports[k])}
    roots = [moving.rehome(path, info, target) for path in info["roots"].values()]
    translations = []
    if mount is not None and mount.parent.parent in roots:
        roots[roots.index(mount.parent.parent)] = mount / "data"
        translations.append((re.compile(re.escape(info["roots"]["data"]) + r"""(?=[/"'\s]|$)"""), str(mount / "data")))
    elif mount is not None:
        # A newly installed destination may have no old browsers/ alias.
        old = Path(info["roots"]["data"]).parents[2] / "browsers"
        translations.append((re.compile(re.escape(str(old)) + r"(?=/)"), str(mount / "data/browsers")))
    marks = {old: f"BIPAGENTSPORT{i}X" for i, old in enumerate(mapping)}   # first to marks, then to the new ports
    settings_paths = moving.settings_files(roots)
    if mount is not None:
        settings_paths = (path for path in settings_paths if path != base / space.KEYS)
    moving.rewrite(settings_paths, translations, moving.replacements(info, dataclasses.replace(target, ports=marks)),
        [(re.compile(re.escape(mark)), str(mapping[old])) for old, mark in marks.items()])
    moving.adjust_bridge(config, info, target, old_toml)
    if mount is not None and moving.rehome(info["roots"]["data"], info, target) == mount.parent.parent:
        bridgeconf.update(config, lambda text: _set_toml(text, "lan", "cert_dir", json.dumps(str(mount.parent.parent / "lan"))))
    # Nothing that would run outside the sandbox comes back (an import made before 27/11 kept a profile's code:
    # profile_guard.py); said in the journal.
    from . import profile_guard
    restored = moving.read_inventory(config, base)
    # TOML escapes can defeat the textual home substitution. Re-read the actual
    # result before touching a profile or allowing the bridge to reopen it.
    if mount is not None and (restored.hermes_home != base / ".hermes"
                              or not _bridge_root_matches(restored, mount / "data")):
        raise BackupError("Restored settings do not match the encrypted space.")
    for folder, out in profile_guard.own_code(restored.hermes_home, base).items():
        print(f"bipinstall: taken out of {folder}: {', '.join(out)}", file=sys.stderr)

    stuck = []

    def own_values(text: str) -> str:
        for section, key, value in fresh["own"]:
            if (section, key) == CARD_SWITCH:
                text = _card_switch(text, value, stuck)
            else:
                text = _set_toml(text, section, key, value)
        return text
    bridgeconf.update(config, own_values)
    if stuck:   # the restore goes on; the next update tries again (migrations.json is the fresh install's: all done)
        from . import migrations
        print(f"bipinstall: {config}: [payments] has a shape the restore can't change safely, card payments left as "
              "the backup had them; the next update tries again", file=sys.stderr)
        migrations.unmark([migrations.OFFER_CARDS_ON])
    if own_backup.get("url"):   # this seat's token, the person's key
        write_private(base / SETTINGS, {**own_backup, "password": settings(base).get("password")
                                        or own_backup.get("password")})


# The fresh install's config folder (its bridge.toml, its backup settings with this seat's token, its pairing secret)
# and its door's certificate (the one the guichet lists, which the app checks before giving the key) as they were
# before a restore put the backup's over them: put back when the restore fails, so the app's next try works (lab
# round trip 19/11: the half-done restore had left the dead seat's token, refused by the guichet, for good).
FRESH_COPY = Path(".local") / "state" / "bipagents" / "restore-fresh"
CONFIG_DIR = Path(".config") / "bipagents"
WHERE = "where.json"   # in FRESH_COPY: each kept folder's place (the restored bridge.toml may say another)
# What the bridge and the restore itself write in the config folder while it runs: never kept, never undone.
LIVE = {MARKER.name, "setup-progress.json", "restore-key"}


def _live(rel: Path) -> bool:
    return bool(rel.parts) and (rel.parts[0] in LIVE or rel.parts[0].startswith("bridge.toml."))   # its lock, copies


def _fresh_folders(base: Path) -> Dict[str, Path]:
    import tomllib
    from . import moving
    config = base / CONFIG_DIR
    try:
        toml = tomllib.loads((config / "bridge.toml").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {"config": config}   # no fresh install to speak of: put_back says what is wrong
    inv = moving.Inventory(config / "bridge.toml", toml, base)
    return {"config": config, "lan": Path((toml.get("lan") or {}).get("cert_dir") or inv.data_dir / "lan").expanduser()}


def keep_fresh(base: Path) -> None:
    """The fresh folders kept aside (written whole, then renamed: the copy is complete or absent)."""
    import shutil
    _check_staging(base, FRESH_COPY)
    kept = base / FRESH_COPY
    if kept.exists():
        return
    partial = kept.with_name(kept.name + ".part")
    shutil.rmtree(partial, ignore_errors=True)
    partial.parent.mkdir(parents=True, exist_ok=True)
    partial.mkdir(mode=0o700)   # this seat's backup token and pairing secret inside
    where = _fresh_folders(base)
    for name, folder in where.items():
        (partial / name).mkdir(mode=0o700)
        if folder.is_dir():
            shutil.copystat(folder, partial / name)   # its mode (0700) comes back with it (`_copy`'s copystat)
        for child in sorted(folder.iterdir()) if folder.is_dir() else []:
            if name != "config" or not _live(Path(child.name)):
                _copy(child, partial / name / child.name)
    write_private(partial / WHERE, {name: str(folder) for name, folder in where.items()})
    os.replace(partial, kept)


def back_to_fresh(base: Path) -> bool:
    """A restore that failed (or was killed: the next try calls it first): the fresh folders as they were, what the
    backup brought there removed. False when nothing was kept (no restore started putting files back)."""
    import shutil
    mount = _check_staging(base, FRESH_COPY)
    kept = base / FRESH_COPY
    if not (kept / WHERE).is_file():
        shutil.rmtree(kept, ignore_errors=True)   # a copy never finished: the files hadn't come yet
        return False
    for name, place in read_json(kept / WHERE).items():
        folder, copy = Path(place), kept / name
        if mount is not None and name == "config":
            if folder != base / CONFIG_DIR or copy.is_symlink() or not copy.is_dir():
                raise BackupError("Unexpected recovery folder in the encrypted space.")
            folder = _space_folder(mount, "config", folder)
        live = _live if name == "config" else (lambda rel: False)
        for path in sorted(folder.rglob("*") if folder.is_dir() else [], key=lambda p: len(p.parts), reverse=True):
            rel = path.relative_to(folder)   # children first
            if live(rel) or (copy / rel).exists() or (copy / rel).is_symlink():
                continue
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path, ignore_errors=True)
            else:
                path.unlink(missing_ok=True)
        _copy(copy, folder)
    shutil.rmtree(kept)
    return True


def restore(key: str, runner, base: Optional[Path] = None, repo: Optional[Path] = None,
            address: Optional[str] = None, *, pinned: Optional[str] = None, on_restored=None) -> Dict:
    """The whole restore, as the bridge starts it (a unit of its own, so restarting the bridge doesn't stop it).
    Failed, it can be tried again: the fresh install's settings come back (`back_to_fresh`)."""
    from .__main__ import REPO
    from .update import gateway_units
    base = base or home()
    repo = repo or REPO
    try:
        progress(base, 1)
        back_to_fresh(base)   # a try killed halfway: its fresh settings first (this seat's token fetches)
        fetched = fetch(base, key) if pinned is None else fetch(base, key, pinned=pinned)
        progress(base, 2)
        for how, name in gateway_units():
            if how == "systemd":
                runner.run(["systemctl", "--user", "stop", name], check=False)
        keep_fresh(base)
        from . import moving
        with contextlib.suppress(OSError, ValueError):   # a killed try's half-written files
            clean_partials(moving.read_inventory(base / CONFIG_DIR / "bridge.toml", base))
        try:
            info = put_back(fetched, base, repo, address)
        finally:
            import shutil
            if pinned is None:  # a protected move keeps its encrypted staging until it commits
                shutil.rmtree(base / RESTORE_TMP, ignore_errors=True)
        progress(base, 3)
        from . import migrations
        for line in migrations.run(runner):
            runner.log.append(line)
        if info.get("reseal"):   # today's layout over a sealed fresh place: sealed again, once, with its enrolment
            vault_keys.enable(None, say=runner.log.append, base=base)
        progress(base, 4)
        for how, name in gateway_units():
            if how == "systemd":
                runner.run(["systemctl", "--user", "start", name], check=False)
        from .rustbridge import cli
        config = base / ".config" / "bipagents" / "bridge.toml"
        if info.get("browsers"):
            runner.run(cli(base, repo) + ["browser", "add", "--all", "--config", str(config)], cwd=repo / "bridge",
                       check=False)
    except Exception as exc:   # any failure, not only a BackupError: never left « restoring » without a word
        try:
            back_to_fresh(base)
        except Exception as undo:   # noqa: BLE001 - said, and the next try undoes it first
            print(f"bipinstall: the fresh settings couldn't be put back yet: {type(undo).__name__}: {undo}",
                  file=sys.stderr)
        progress(base, 0, error=str(exc) if isinstance(exc, BackupError) else f"{type(exc).__name__}: {exc}")
        (base / MARKER).unlink(missing_ok=True)
        raise
    # Record success before claiming the seat. A worker interrupted from
    # here on can finish the handoff without applying the snapshot twice.
    if on_restored is not None:
        on_restored()
    finish_restore(base, runner)
    return info


def finish_restore(base: Path, runner) -> None:
    import shutil
    shutil.rmtree(base / FRESH_COPY, ignore_errors=True)   # restored: nothing to go back to
    shutil.rmtree(base / RESTORE_TMP, ignore_errors=True)
    (base / RESTORE_TMP).with_name("restore-snapshot.json").unlink(missing_ok=True)
    (base / ".config" / "bipagents" / "setup.json").unlink(missing_ok=True)   # claimed: the pairing secret goes
    (base / MARKER).unlink(missing_ok=True)
    progress(base, len(STEPS), done=True)
    from .family import bridge_restart
    runner.run(bridge_restart(base), check=False)   # last: it comes back with the restored keys and certificate


def restore_main(argv: List[str]) -> int:
    import argparse
    from . import cloud, hermes
    parser = argparse.ArgumentParser(prog="bipinstall restore", description="Put this place's person's last backup "
                                     "back here (after their server died); the bridge runs it with the key from the app")
    parser.add_argument("--key-file", required=True, help="a file holding the backup key (deleted once read)")
    args = parser.parse_args(argv)
    path = Path(args.key_file)
    key = path.read_text(encoding="utf-8").strip()
    path.unlink(missing_ok=True)
    try:
        restore(key, hermes.Runner(), address=cloud.public_address())
    except BackupError as exc:
        print(f"Restore failed: {exc}", flush=True)
        return 1
    print("Restored.", flush=True)
    return 0


def main(argv: List[str]) -> int:
    import argparse
    parser = argparse.ArgumentParser(prog="bipinstall backup", description="Back this place up to the guichet now "
                                     "(its timer does when something changed)")
    parser.add_argument("--quiet", action="store_true", help="say nothing when it worked (the timer)")
    parser.add_argument("--if-needed", action="store_true",
                        help="only when something changed (the timer's look, every 5 minutes): see `decide`")
    parser.add_argument("--thin", action="store_true", help="run scheduled repository maintenance if due")
    args = parser.parse_args(argv)
    try:
        if args.thin:
            cleanup()
            return 0
        if args.if_needed:
            looked = check()
            if looked.get("backup") or not args.quiet:
                print(("Backed up: " if looked.get("backup") else "Nothing backed up: ") + looked["why"] + ".",
                      flush=True)
            return 0
        state = run()
    except BackupError as exc:
        print(f"Backup failed: {exc}", flush=True)
        return 1
    except (OSError, ValueError) as exc:   # the bridge's config unreadable: the place isn't whole
        print(f"Backup failed: {type(exc).__name__}: {exc}", flush=True)
        return 1
    if not args.quiet:
        if state.get("skipped"):
            print(f"Nothing backed up: {state['skipped']}.")
        else:
            print(f"Backed up: {state.get('files')} files, {(state.get('added') or 0) / 2**20:.1f} MB new.")
    return 0


if __name__ == "__main__":   # the timer's look: `python -m bipinstall.backup --if-needed`, without the installer's imports
    sys.exit(main(sys.argv[1:]))
