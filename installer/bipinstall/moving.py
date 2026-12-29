"""Moving an install to another machine, or keeping a copy of it.

`bipagents export` writes into one encrypted file (sealed.py) everything this account's agents need: Hermes' settings
and keys, each agent's personality, memory, skills, conversations, routines and files, the bridge (the phones' keys
and notification tokens, the vault, shared data, the family's links) and the agents' browser profiles (their
logins). Not the programs: `install.sh import <file>` on the other machine (Linux or a Mac, another user name, another
processor) installs BipAgents and Hermes in the same versions, puts everything back, adjusts paths, ports and the
machine's name, starts it all and checks the agents answer.

`bipagents export --moving` also stops this install once the copy is made (no routine runs twice, no bot is polled from
two places); `bipagents resume` starts it again here if the move is called off.

Nothing goes through a third party: the file goes from one machine to the other as the person copies it.

A place whose vault's keys are sealed (vault_keys.py): the export carries the keys its place key opens (asked of its
bridge, only while the vault is open) and its agents' Hermes copies kept in memory as folders, never this server's
half, the key service's settings and token, nor keys.sealed.json; the import puts each key beside its store (today's
layout). An import over a place whose vault is sealed is refused (`bipagents send` is the way onto such a place). Backups and planned moves carry the half and the key service's settings with the data instead.
"""
from __future__ import annotations

import argparse
import contextlib
import datetime
import getpass
import io
import json
import os
import platform
import re
import shutil
import socket
import sqlite3
import stat
import subprocess
import tarfile
import tempfile
import time
import zlib
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Dict, Iterator, List, Optional, Tuple

from . import bridgeconf, hermes, public_repo, safe_archive, ui, vault_keys, volumes
from .sealed import SealedError, SealedReader, SealedWriter, new_passphrase

REPO = Path(__file__).resolve().parents[2]
FORMAT = 1
MANIFEST = "manifest.json"
SUMMARY = "summary.json"
PLACE_IMPORT = Path(".local/state/bipagents/import")
PLACE_ROOTS = frozenset({"hermes", "config", "data"})
# Several agents' node_modules trees can exceed 100,000 entries before reaching the byte limits.
PLACE_MAX_FILES = 500_000
SQLITE = b"SQLite format 3\x00"
SMALL = 64 * 1024 * 1024        # read whole before archiving: a file growing meanwhile cannot break the archive
SKIPPED = "skipped_links"      # in restore()'s answer only: the archive's members not put in because of a link
VAULT_KEYS = "vault_keys"       # in restore()'s answer only (never printed): an enrolled place's exported keys
MOVED = "moved.json"            # in the config folder: what `--moving` stopped, for `bipagents resume`
# The agents' own podman volumes (volumes.py): `podman-volumes/<name>.tar` in the archive, put in this folder of the
# target's home on the way in, then imported.
VOLUMES = "podman-volumes"
VOLUMES_STAGE = Path(".local") / "state" / "bipagents" / "volumes-import"

# A HERMES_HOME (the hub's, each space's): Hermes' code and runtimes (installed again for the target's processor),
# caches, logs and what a running gateway or sandbox leaves, at its root and in each profile.
HERMES_SKIP_ROOT = {"hermes-agent", "tools", "models", "runtimes", "node", "cache", "logs", "checkpoints", "backups",
                    "state-snapshots", "sandboxes", "bot-desktop",
                    # Hermes' Python environments (its package manager makes them again) and the shared Hermes'
                    # pointer (shared_hermes.py).
                    "installs", "pm-runtime", "shared"}
HERMES_SKIP_PROFILE = {"models", "runtimes", "node", "cache", "logs", "checkpoints", "sandboxes", "bot-desktop"}
RUNTIME_FILES = {"gateway.pid", "gateway.lock", "gateway.sock", "gateway_state.json", hermes.UNFINISHED, "busy"}
SIDECARS = ("-wal", "-shm", "-journal")
# A browser's Chrome profile: caches and locks only.
CHROME_SKIP = {"Cache", "Code Cache", "GPUCache", "ShaderCache", "GrShaderCache", "DawnCache", "DawnGraphiteCache",
               "DawnWebGPUCache", "Crashpad", "SingletonLock", "SingletonSocket", "SingletonCookie"}
# Settings rewritten for the target (paths, ports, names); conversations, files and browser profiles stay as they are.
TEXT_SUFFIXES = {".toml", ".yaml", ".yml", ".json", ".env", ".conf", ".txt", ".service", ".plist", ".sh"}
TEXT_NAMES = {".env"}
# The bridge's derived data, made again after a restore or a move: the archives' search indexes (bridge-rs/src/archives/).
# And the bridge's own binaries (rustbridge.py BINARIES, ~/.local/share/bipagents/bridge/<key>/: the data folder of a
# place of the offer): each machine has its own from its install, for its processor; written over a running bridge,
# a restore failed « Text file busy » (lab round trip 19/11), and a planned move left the target's bridge unable to
# start (26/10: placemove.py's rule). And the 3D exercises read from their release (bridge-rs/src/exercises.rs).
DATA_SKIP = {"archive-index", "bridge", "exercises"}
# A file being written by a restore beside its place (backup._copy) or by an import (`restore` here), renamed over it
# once whole: left there only by a killed run, never backed up, removed by the next restore or backup.
PARTIAL_PREFIX = ".bip-restoring-"
PARTIAL_SUFFIX = ".bipagents-part"
# An agent's Hermes vault (its own copy of the items it was given), at a Hermes home's root or in a profile. On a place
# whose vault keys are sealed (bridge-rs/src/sealed_keys.rs: keys.sealed.json, or a sealing under way) it is a link into
# memory the bridge rebuilds from its master copy (hermes_copies.rs): never carried, nor a copy left on the disk; a link
# into memory never anywhere (it would point at nothing on another server).
HERMES_VAULT = "vault"
# What the bridge's swap of that link leaves beside it when cut off (bridge-rs/src/hermes_copies.rs SET_ASIDE: the bridge
# stopped, a put back failed): the disk's copy set aside, its Hermes key in it, and a link not renamed yet. The bridge
# erases them at its next start; never carried, on any place (only the bridge makes them).
HERMES_SET_ASIDE = (".vault-disk-", ".vault-link-")
SEALED_MARKS = ("keys.sealed.json", ".keys-migration/journal.json")
# The bridge's spare agents (bridge-rs/src/agent_pool.rs POOL_FILE), next to bridge.toml.
SPARES_FILE = "spare-agents.json"
# Folders whose files are a person's or an agent's own, never settings (settings_files), whatever their suffix. Among
# them the pool of the files sent to a shared agent, the family's included (bridge-rs/src/shared_files.rs,
# <data>/shared-files/<agent>/: a relative's document, written again by a restore or a move when it held this
# account's path or a local port, before 14/12). Its list beside it, <data>/shared-files.json, is a setting still.
NOT_SETTINGS = {"profile", "uploads", "media", "audio", "agent-audio", "image_store", "image_cache", "audio_cache",
                "shares", "shared-files", "shared-held", "sessions", "output", "skills", "memories",
                "sandboxes", "workspace"}


def say(text: str = "") -> None:
    print(text, flush=True)


# -- what an install is made of ---------------------------------------------------------------------------------------

SANDBOX_KEPT = ("home", "workspace")                          # of a task's folder: /root and /workspace
SANDBOX_HOME_SKIP = (".cache", ".gnupg", ".hermes", ".ssh")    # of its /root


def own_task(name: str, profile: str) -> bool:
    """Hermes uses profile_<name>-<12 hex>, the native runtime can also create profile_<name>."""
    return bool(re.fullmatch(r"profile_" + re.escape(profile) + r"(?:-[0-9a-fA-F]{12})?", name))


def _sandbox_content(inv: Inventory, root: Path, parts: Tuple[str, ...], profile: str) -> bool:
    """The private /root and /workspace of this profile only (a planned move: placemove.sandbox_rules).
    Leave probes, runtime files, other tasks and links out of the archive.
    Do not let an empty excluded sandbox create a new restored folder.
    """
    def folder(path: Path) -> bool:
        try:
            return stat.S_ISDIR(path.lstat().st_mode)
        except FileNotFoundError:
            return False

    if parts and parts[0] != "docker":
        return False
    if len(parts) >= 2 and not own_task(parts[1], profile):
        return False
    if len(parts) >= 3 and parts[2] not in SANDBOX_KEPT:
        return False
    if len(parts) >= 4 and parts[2] == "home" and parts[3] in SANDBOX_HOME_SKIP:
        return False
    path = root.joinpath(*parts)
    if len(parts) < 3:
        docker = root / "docker"
        try:
            if not folder(root) or not folder(docker):
                return False
            tasks = [path] if len(parts) == 2 else docker.iterdir()
            return any(own_task(t.name, profile) and folder(t) and any(folder(t / name) for name in SANDBOX_KEPT)
                       for t in tasks)
        except OSError:
            return True   # closed to this account: not left out in silence
    try:
        info = path.lstat()
    except FileNotFoundError:
        return False
    except OSError:
        return True   # its folder closed to this account: what copies it says it couldn't
    if len(parts) == 3 or not stat.S_ISREG(info.st_mode):
        return stat.S_ISDIR(info.st_mode)
    # A hard link is the agent's own when all its names are in this mount, in what is skipped too (uv links an
    # environment's files to its cache): the bridge's check_workspace_tree counts the same.
    if info.st_nlink > 1 and inv.names_in(root.joinpath(*parts[:3]))[info.st_dev, info.st_ino] < info.st_nlink:
        inv.foreign.add(path)
        return False
    return True


@dataclass
class Inventory:
    """One account's install, read from its bridge config."""
    config: Path
    toml: Dict[str, Any]
    home: Path
    foreign: set = field(default_factory=set)   # what `skipped` left out for a hard link leading out of a sandbox

    def names_in(self, folder: Path) -> Counter:
        """How many names each hard-linked file has under `folder`. Read once per inventory."""
        cache = self.__dict__.setdefault("_names_in", {})
        if folder not in cache:
            found = cache[folder] = Counter()
            for at, _, names in os.walk(folder):
                for name in names:
                    with contextlib.suppress(OSError):
                        info = os.lstat(os.path.join(at, name))
                        if info.st_nlink > 1:
                            found[info.st_dev, info.st_ino] += 1
        return cache[folder]

    def spares(self) -> frozenset:
        """The ids of the spare agents the bridge keeps ready (`spare-agents.json` next to bridge.toml): never moved
        nor backed up until one is taken (it is then an agent of `[agents]`). Read once per inventory."""
        cached = self.__dict__.get("_spares")
        if cached is not None:
            return cached
        try:
            data = json.loads((self.config.parent / SPARES_FILE).read_text(encoding="utf-8"))
        except (OSError, ValueError):
            data = []
        found = frozenset(str(s.get("id")) for s in data if isinstance(s, dict) and s.get("id")) \
            if isinstance(data, list) else frozenset()
        self.__dict__["_spares"] = found
        return found

    def vault_in_memory(self) -> bool:
        """Whether the place's vault keys are sealed (its agents' Hermes copies in memory). Read once per inventory."""
        cached = self.__dict__.get("_vault_in_memory")
        if cached is None:
            cached = any((self.data_dir / mark).exists() for mark in SEALED_MARKS)
            self.__dict__["_vault_in_memory"] = cached
        return cached

    @property
    def data_dir(self) -> Path:
        return Path(self.toml.get("data_dir") or self.home / ".local" / "share" / "hermes-bridge").expanduser()

    @property
    def hermes_home(self) -> Path:
        return Path((self.toml.get("hermes") or {}).get("home") or self.home / ".hermes").expanduser()

    @property
    def spaces_root(self) -> Path:
        return Path((self.toml.get("spaces") or {}).get("root") or self.data_dir / "spaces").expanduser()

    @property
    def browsers_root(self) -> Path:
        return Path((self.toml.get("browser") or {}).get("root") or self.data_dir / "browsers").expanduser()

    def agents(self) -> Dict[str, Dict[str, Any]]:
        return {name: table for name, table in (self.toml.get("agents") or {}).items() if isinstance(table, dict)}

    def hermes_homes(self) -> List[Path]:
        homes = [self.hermes_home]
        homes += sorted(p for p in self.spaces_root.glob("*") if p.is_dir()) if self.spaces_root.is_dir() else []
        return homes

    def roots(self) -> Dict[str, Path]:
        """What is archived, by name: folders, then files the config points to outside them (an APNs key…)."""
        found: Dict[str, Path] = {"config": self.config.parent, "data": self.data_dir, "hermes": self.hermes_home}
        outbox = (self.toml.get("outbox") or {}).get("db_path")
        if outbox and not _inside(Path(outbox).expanduser().parent, list(found.values())):
            found["outbox"] = Path(outbox).expanduser().parent
        for extra in (self.spaces_root, self.browsers_root):
            if extra.exists() and not _inside(extra, list(found.values())):
                found[extra.name] = extra
        loose = sorted({Path(v).expanduser() for v in _file_settings(self.toml)
                        if Path(v).expanduser().is_file() and not _inside(Path(v).expanduser(), list(found.values()))})
        # A migration leaves aliases for the old browser profiles. Their
        # VNC files are already in the encrypted data tree. Archiving them
        # twice adds overlapping restore roots on real hosted places.
        space = vault_keys.space_dir(self.home)
        if self.data_dir == space / "open/data":
            alias = space.parent / "browsers"
            actual = self.data_dir / "browsers"
            if alias.is_symlink() and alias.resolve() == actual:
                loose = [p for p in loose if not (p.is_relative_to(alias)
                         and p.resolve() == actual / p.relative_to(alias))]
        for i, path in enumerate(loose):
            found[f"file-{i}"] = path
        # The vault's sealed keys (vault_keys.py): this server's half and the key service's settings, in the space's
        # folder; inside the data folder on a place of the offer, else here (never the place key, kept in memory).
        for name in vault_keys.SPACE_FILES:
            path = space / name
            if name == "keyservice.json" and (space / "vault-service.json").is_file():
                path = space / "vault-service.json"
            if path.is_file() and not path.is_symlink() and not _inside(path, list(found.values())):
                found[f"space-{path.stem.replace('.', '-')}"] = path
        return found

    def ports(self) -> Dict[str, int]:
        bridge = int(self.toml.get("port", 8643))
        hub = _port(((self.toml.get("hermes") or {}).get("hub_url")) or "") or bridge - 1
        lan = int((self.toml.get("lan") or {}).get("port", bridge + 1))
        return {"hub": hub, "bridge": bridge, "lan": lan, "desk": bridge + 2}

    def skipped(self, path: Path) -> bool:
        name = path.name
        if name in RUNTIME_FILES or name.endswith(".sock") or name.endswith(SIDECARS):
            return True
        if name.startswith("bridge.toml."):
            return True   # its lock, its last good copy and broken ones (bridgeconf): this machine's, not the place's
        if name.startswith(PARTIAL_PREFIX) or name.endswith(PARTIAL_SUFFIX):
            return True

        for home in self.hermes_homes():
            parts = _relative(path, home)
            if parts is None:
                continue
            if name.startswith(HERMES_SET_ASIDE) and (len(parts) == 1 or (len(parts) == 3 and parts[0] == "profiles")):
                return True   # a Hermes copy set aside by a cut-off swap (its key in it): erased by the bridge
            if parts and parts[0] == "sandboxes":
                return not _sandbox_content(self, home / "sandboxes", parts[1:], "default")
            if len(parts) >= 3 and parts[0] == "profiles" and parts[2] == "sandboxes":
                return parts[1] in self.spares() or \
                    not _sandbox_content(self, home.joinpath(*parts[:3]), parts[3:], parts[1])
            if parts and parts[0] in HERMES_SKIP_ROOT:
                return True
            if len(parts) >= 3 and parts[0] == "profiles" and parts[2] in HERMES_SKIP_PROFILE:
                return True
            if len(parts) >= 2 and parts[0] == "profiles" and parts[1] in self.spares():
                return True   # blank agents the bridge keeps ready (bridge-rs/src/agent_pool.rs), made again
            if name == HERMES_VAULT and (len(parts) == 1 or (len(parts) == 3 and parts[0] == "profiles")) \
                    and (os.path.islink(path) or self.vault_in_memory()):
                return True   # an agent's Hermes vault in memory (or left on the disk of such a place): rebuilt
        parts = _relative(path, self.data_dir)
        if parts and parts[0] in DATA_SKIP:
            return True
        parts = _relative(path, self.browsers_root)
        if parts and len(parts) >= 3 and parts[1] == "profile" and any(p in CHROME_SKIP for p in parts[2:]):
            return True
        return False


def own_binaries(home: Path) -> Path:
    """This machine's bridge binaries (rustbridge.py BINARIES): never taken from an export, a backup or a move."""
    from .rustbridge import BINARIES
    return home / BINARIES


def _relative(path: Path, root: Path) -> Optional[Tuple[str, ...]]:
    try:
        return path.relative_to(root).parts
    except ValueError:
        return None


def _inside(path: Path, roots: List[Path]) -> bool:
    return any(_relative(path, root) is not None for root in roots)


def _port(url: str) -> Optional[int]:
    found = re.search(r":(\d+)(?:/|$)", url)
    return int(found.group(1)) if found else None


def _file_settings(table: Any) -> Iterator[str]:
    """Every `*_file` / `*_path` / `service_account` value of the config: files it reads (keys, passwords)."""
    if isinstance(table, dict):
        for key, value in table.items():
            if isinstance(value, str) and (key.endswith(("_file", "_path")) or key == "service_account"):
                yield value
            else:
                yield from _file_settings(value)


def read_inventory(config: Path, home: Optional[Path] = None) -> Inventory:
    import tomllib
    return Inventory(config, tomllib.loads(config.read_text(encoding="utf-8")), home or Path.home())


def _git_head(folder: Path) -> Optional[str]:
    try:
        out = subprocess.run(["git", "-C", str(folder), "rev-parse", "HEAD"], capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.SubprocessError):
        return None
    return out.stdout.strip() or None


def archive_commit(info: Dict) -> Optional[str]:
    """The Hermes commit an archive names, if it is one (it ends in the installer's command line)."""
    commit = info.get("hermes_commit")
    return commit if isinstance(commit, str) and re.fullmatch(r"[0-9a-f]{7,40}", commit) else None


def serve_commands(tailscale: Optional[str], ports: List) -> List[List[str]]:
    """`tailscale serve` for each port an archive published (whole numbers only), as argument lists: no shell."""
    valid = [p for p in ports if isinstance(p, int) and not isinstance(p, bool) and 0 < p < 65536]
    return [[tailscale or "tailscale", "serve", "--bg", f"--https={p}", f"http://127.0.0.1:{p}"] for p in valid]


def published_ports(tailscale: Optional[str]) -> Optional[List[int]]:
    """The ports this machine publishes on its tailnet (`tailscale serve status`), None when it cannot tell."""
    if not tailscale:
        return None
    try:
        out = subprocess.run([tailscale, "serve", "status", "--json"], capture_output=True, text=True, timeout=10)
        return sorted(int(p) for p in (json.loads(out.stdout or "{}").get("TCP") or {}))
    except (OSError, ValueError, subprocess.SubprocessError):
        return None


def manifest(inv: Inventory, machine: Any) -> Dict[str, Any]:
    import yaml
    try:
        hub = yaml.safe_load((inv.hermes_home / "config.yaml").read_text(encoding="utf-8")) or {}
    except (OSError, yaml.YAMLError):
        hub = {}
    ports = inv.ports()
    published = published_ports(getattr(machine, "tailscale", None))
    ours = [p for p in (published or [ports["hub"], ports["bridge"]]) if p in ports.values()]
    agents = []
    for name, table in inv.agents().items():
        agents.append({"name": name, "display_name": table.get("display_name", name), "space": bool(table.get("space")),
                       "space_port": _port(table.get("hermes_url", "")) if table.get("space") else None,
                       "browser": bool(table.get("desktop_vnc")) and (inv.browsers_root / name).is_dir()})
    hermes_t = inv.toml.get("hermes") or {}
    return {
        "format": FORMAT,
        "created": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "bipagents": _git_head(REPO),
        "hermes_commit": _git_head(hermes.hermes_checkout()),
        "source": {"user": os.environ.get("USER", ""), "home": str(inv.home), "host": socket.gethostname(),
                   "system": getattr(machine, "system", platform.system().lower()), "arch": platform.machine(),
                   "tailnet_name": getattr(machine, "tailnet_name", None), "repo": str(REPO),
                   "lan_address": (inv.toml.get("lan") or {}).get("address")},
        "roots": {name: str(path) for name, path in inv.roots().items()},
        "ports": ports,
        "published": ours,
        "isolated": bool(hermes_t.get("isolated")),
        "sandbox": hermes.sandbox_runtime(),
        "browsers": any(a["browser"] for a in agents),
        "desktop": bool((hub.get("bot_desktop") or {}).get("auto_start")),
        "model_url": (hub.get("model") or {}).get("base_url"),
        "agents": agents,
    }


# -- export -----------------------------------------------------------------------------------------------------------

SQLITE_DEFER = 30 * 60


def _busy_file_notice(inv: Inventory, path: Path, automatic: bool) -> str:
    """The claim stores the place's language in the notebook (cloud_setup.rs).
    Never show a storage path to the person or promise an automatic export."""
    try:
        state = json.loads((inv.data_dir / "notebook/state.json").read_text(encoding="utf-8"))
        language = state.get("language") if isinstance(state, dict) else None
    except (OSError, ValueError, RecursionError):
        language = None
    if not isinstance(language, str) or not language:
        language = ((inv.toml.get("browser") or {}).get("language") or inv.toml.get("language")
                    or os.environ.get("LC_ALL") or os.environ.get("LC_MESSAGES") or os.environ.get("LANG", ""))
    messages = {
        "fr": ("Sauvegarde peut-être incomplète. On réessaie.", "Export peut-être incomplet. Relance l’export."),
        "en": ("Backup may be incomplete. We’ll try again.", "Export may be incomplete. Export again."),
        "de": ("Sicherung eventuell unvollständig. Wir versuchen es erneut.",
               "Export eventuell unvollständig. Starte ihn erneut."),
        "es": ("La copia puede estar incompleta. Lo intentaremos de nuevo.",
               "La exportación puede estar incompleta. Vuelve a exportar."),
    }
    message = messages.get(str(language)[:2].lower(), messages["en"])[0 if automatic else 1]
    parts = _relative(path, inv.hermes_home / "profiles")
    if parts:
        name = inv.agents().get(parts[0], {}).get("display_name")
        if isinstance(name, str) and name.strip():
            return f"{' '.join(name.split())[:20]} — {message}"
    return message


@dataclass
class SqliteLocks:
    """One deadline for the whole operation, even if a different database blocks the next attempt."""
    now: float = field(default_factory=lambda: time.time())
    since: Optional[float] = None
    warning: str = ""

    def allow_raw(self, path: Path, inv: Inventory, *, automatic: bool) -> bool:
        if not isinstance(self.since, (float, int)) or not 0 <= self.since <= self.now:
            self.since = self.now
        if self.now - self.since < SQLITE_DEFER:
            return False
        if not self.warning:
            self.warning = _busy_file_notice(inv, path, automatic)
        return True


@contextlib.contextmanager
def archive_locks(home: Path, operation: str) -> Iterator[SqliteLocks]:
    """Remember the first refusal across CLI invocations. No private filename in the marker."""
    marker = home / ".local/state/bipagents" / f"{operation}-sqlite.locked"
    locks = SqliteLocks()
    try:
        locks.since = marker.lstat().st_mtime
    except FileNotFoundError:
        pass
    try:
        yield locks
    except SqliteCopyError:
        if locks.since == locks.now:
            marker.parent.mkdir(parents=True, exist_ok=True)
            marker.unlink(missing_ok=True)
            marker.touch(mode=0o600, exist_ok=False)
        raise
    else:
        if locks.since is not None and not locks.warning:
            marker.unlink(missing_ok=True)


def live_journals(path: Path) -> Iterator[Path]:
    """Best effort when a long lock forces a raw copy. The WAL can contain committed rows."""
    for suffix in ("-wal", "-journal"):
        journal = path.with_name(path.name + suffix)
        if not journal.is_symlink() and journal.is_file():
            yield journal


@dataclass
class Tally:
    files: int = 0
    size: int = 0
    skipped: List[str] = field(default_factory=list)
    locks: SqliteLocks = field(default_factory=SqliteLocks)


def _info(tar: tarfile.TarFile, path: Path, arcname: str) -> tarfile.TarInfo:
    info = tar.gettarinfo(str(path), arcname)
    if info.type == tarfile.LNKTYPE:   # a hard link: stored as the file it is
        info.type, info.linkname = tarfile.REGTYPE, ""
    info.uid = info.gid = 0
    info.uname = info.gname = ""
    return info


# A database its program keeps locked (a running Chrome keeps its profile's in exclusive mode) is never waited for:
# Python's `Connection.backup` retries a busy database forever (CPython loops on SQLITE_BUSY and SQLITE_LOCKED, never
# an sqlite3.Error), so on 01/12 a place's backup copying a running Chrome's database held its server's backup lock
# for hours. A writer's short lock is waited for (SQLite waits SQLITE_BUSY_WAIT before the first step says busy);
# still busy after that, the copy is given up: the caller takes the file as it is. A copy that only takes long, with
# no lock in its way, is never given up.
SQLITE_BUSY_WAIT = 2.0
COPIED, LOCKED, UNREADABLE = "copied", "locked", "unreadable"
_BUSY = (5, 6)   # SQLITE_BUSY, SQLITE_LOCKED (sqlite3's own names only from Python 3.11; a Mac's is 3.9)


class _Locked(Exception):
    pass


def _give_up_when_busy(status: int, remaining: int, total: int) -> None:
    """Connection.backup's progress, called after each step: a busy one (SQLite already waited SQLITE_BUSY_WAIT)
    stops the copy."""
    if status & 0xff in _BUSY:
        raise _Locked()


def sqlite_uri(path: Path) -> str:
    """The read-only URI of a database: its absolute path, percent-encoded (`as_uri`). Written as it is, a `?` or a
    `#` in a name cut the path there (the copy was then of another database when one had the name before it, else
    refused), and a `%` followed by two hexadecimal digits was read as another character."""
    return Path(os.path.abspath(path)).as_uri() + "?mode=ro"


def sqlite_backup(path: Path, target: Path) -> str:
    """A consistent copy of a SQLite database into `target` (SQLite's backup), even while a gateway writes to it:
    COPIED; LOCKED when its program keeps it locked (SQLITE_BUSY_WAIT waited); UNREADABLE when it can't be read."""
    source = copy = None
    try:
        source = sqlite3.connect(sqlite_uri(path), uri=True, timeout=SQLITE_BUSY_WAIT)
        copy = sqlite3.connect(target)
        with copy:
            source.backup(copy, progress=_give_up_when_busy)
        return COPIED
    except _Locked:
        return LOCKED
    except sqlite3.Error as exc:
        return LOCKED if getattr(exc, "sqlite_errorcode", 0) & 0xff in _BUSY else UNREADABLE
    finally:
        for db in (source, copy):
            if db is not None:
                db.close()


SQLITE_COPY_ERROR = "Could not make a consistent SQLite copy. Retry when the database is available."


class SqliteCopyError(SealedError):
    """A database that can't be copied whole: what is being made (an export, the backup before an update of Hermes)
    stops there. Its text (`str`) and its `code` name nothing of the person's, they may be kept or sent (a state
    file, a service's log); `told()` names the database, for the person's own terminal only."""

    def __init__(self, path: Path, state: str) -> None:
        super().__init__(SQLITE_COPY_ERROR)
        self.path, self.state = path, state

    @property
    def code(self) -> str:
        return "sqlite_locked" if self.state == LOCKED else "sqlite_unreadable"

    def detail(self, named: bool = True) -> str:
        what = f"the database {self.path}" if named else "one of your agents' databases"
        why = ("a program keeps it locked" if self.state == LOCKED
               else "it can't be read as a SQLite database")
        return f"{what} couldn't be copied whole ({why})"

    @property
    def advice(self) -> str:
        return ("Close the program that uses it, then run this again." if self.state == LOCKED
                else "Look at this file, then run this again.")

    def told(self, named: bool = True) -> str:
        detail = self.detail(named)
        return f"{detail[0].upper()}{detail[1:]}. {self.advice}"


def browser_profile(inv: Inventory, path: Path) -> Optional[Path]:
    """The agent's browser profile (`<browsers>/<agent>/profile`) a file is in, else None."""
    try:
        parts = path.relative_to(inv.browsers_root).parts
    except ValueError:
        return None
    return inv.browsers_root / parts[0] / "profile" if len(parts) >= 3 and parts[1] == "profile" else None


def _sqlite_copy(path: Path, folder: Path) -> Optional[Path]:
    """A consistent copy of a SQLite database, even while a gateway writes to it (`sqlite_backup`); None when it
    can't be read or stays locked by its program (a running Chrome): the file as it is."""
    return _sqlite_try(path, folder)[0]


def _sqlite_try(path: Path, folder: Path) -> Tuple[Optional[Path], str]:
    """`_sqlite_copy`, and what `sqlite_backup` said (why there is no copy)."""
    target = folder / "copy.db"
    target.unlink(missing_ok=True)
    state = sqlite_backup(path, target)
    if state == COPIED:
        return target, state
    target.unlink(missing_ok=True)
    return None, state


def _is_sqlite(path: Path) -> bool:
    try:
        with open(path, "rb") as handle:
            return handle.read(16) == SQLITE
    except OSError:
        return False


def _in_memory(path: Path) -> Optional[Path]:
    """An agent's Hermes vault kept in memory (a link into $XDG_RUNTIME_DIR/bipagents/hermes-vault-*, lot 2 of the
    vault's sealed keys): the folder it points to, else None."""
    if not path.is_symlink():
        return None
    runtime = Path(os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}") / "bipagents"
    target = Path(os.path.realpath(path))
    parts = _relative(target, Path(os.path.realpath(runtime)))
    if parts and parts[0].startswith("hermes-vault-") and target.is_dir():
        return target
    return None


def _hermes_vault(inv: Inventory, path: Path) -> bool:
    """An agent's Hermes vault folder: `vault` at a Hermes home's root or in one of its profiles."""
    if path.name != "vault" or path.is_symlink() or not path.is_dir():
        return False
    for hermes_home in inv.hermes_homes():
        parts = _relative(path, hermes_home)
        if parts is not None and (len(parts) == 1 or (len(parts) == 3 and parts[0] == "profiles")):
            return True
    return False


def add_tree(tar: tarfile.TarFile, inv: Inventory, name: str, root: Path, tally: Tally, scratch: Path,
             left_out: Optional[Callable[[Path], bool]] = None, from_memory: bool = False) -> None:
    """`root` into the archive as `name`, but what `Inventory.skipped` and `left_out` leave out. `from_memory` (the
    export of a place whose vault's keys are sealed): an agent's Hermes vault kept in memory goes as the folder it
    is (no link to a memory the other machine hasn't); otherwise such a link is what `skipped` says."""
    def arc(path: Path, base: Path, prefix: str) -> str:
        rel = path.relative_to(base).as_posix() if path != base else ""
        return f"{prefix}/{rel}" if rel else prefix

    def kept(path: Path) -> bool:
        if path.name.startswith(vault_keys.SET_ASIDE):
            return False   # what a cut-off swap set aside (lot 2): never carried, whatever it is
        if left_out and left_out(path):
            return False
        # an export with the keys (from_memory) takes every agent's Hermes vault, still on the disk too: the import
        # goes back to today's layout, where nothing rebuilds them
        return not inv.skipped(path) or (from_memory and _hermes_vault(inv, path))

    if left_out and left_out(root):
        return
    if root.is_file():
        entries: List[Tuple[Path, str]] = [(root, name)]
    elif root.is_dir():
        entries = [(root, name)]
        copies: List[Tuple[Path, Path]] = []
        for folder, dirs, files in os.walk(root, followlinks=False):
            here = Path(folder)
            # before `skipped`, which leaves such links out of backups and moves (the bridge rebuilds them there)
            # Never dereference a link planted by an agent in a persistent sandbox.
            may_have_vault = from_memory and "sandboxes" not in here.relative_to(root).parts
            memory = {d: target for d in dirs if d != "sandboxes" and not d.startswith(vault_keys.SET_ASIDE)
                      and (target := _in_memory(here / d)) is not None} if may_have_vault else {}
            copies += [(here / d, memory[d]) for d in sorted(memory)]
            dirs[:] = sorted(d for d in dirs if d not in memory and kept(here / d))
            entries += [(here / d, arc(here / d, root, name)) for d in dirs]
            entries += [(here / f, arc(here / f, root, name)) for f in sorted(files) if kept(here / f)]
        for link, target in copies:
            prefix = arc(link, root, name)
            for folder, dirs, files in os.walk(target, followlinks=False):
                here = Path(folder)
                dirs.sort()
                entries.append((here, arc(here, target, prefix)))
                entries += [(here / f, arc(here / f, target, prefix)) for f in sorted(files)]
    else:
        return
    for path, arcname in entries:
        try:
            if path.is_symlink() or path.is_dir():
                tar.addfile(_info(tar, path, arcname))
                continue
            if not path.is_file():
                continue   # sockets, pipes, devices
            info = _info(tar, path, arcname)
            source: Optional[Path] = path
            if _is_sqlite(path):
                copy, state = _sqlite_try(path, scratch)
                if state == LOCKED and browser_profile(inv, path) is None:
                    if not tally.locks.allow_raw(path, inv, automatic=False):
                        raise SqliteCopyError(path, state)
                    for journal in live_journals(path):
                        try:
                            with journal.open("rb") as stream:
                                entry = _info(tar, journal, arcname + journal.name[len(path.name):])
                                tar.addfile(entry, stream)
                                tally.files += 1
                                tally.size += entry.size
                        except FileNotFoundError:
                            pass  # checkpointed and removed since the lock check
                source = copy or path
            if source.stat().st_size <= SMALL:
                data = source.read_bytes()
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
            else:
                info.size = source.stat().st_size
                with open(source, "rb") as handle:
                    tar.addfile(info, handle)
            tally.files += 1
            tally.size += info.size
        except PermissionError:
            tally.skipped.append(str(path))   # e.g. written by a sandbox under another user id


def _sealed_left_out(inv: Inventory) -> Callable[[Path], bool]:
    """What an export never carries of the vault's sealed keys: the space's own folder (this server's half, the key
    service's settings and token; an encrypted space's open folder excepted) and keys.sealed.json, of no use without
    them. The import goes back to today's layout from the keys the export carries."""
    space = vault_keys.space_dir(inv.home)
    sealed_file = inv.data_dir / vault_keys.SEALED

    def left_out(path: Path) -> bool:
        if path == sealed_file or path == inv.config.parent / "keys.json":
            return True
        parts = _relative(path, space)
        return parts is not None and not (parts and parts[0] == "open")
    return left_out


@contextlib.contextmanager
def _pending_export(out: Path) -> Iterator[Any]:
    """Publish only a closed archive. An interrupted copy leaves the previous export intact."""
    with tempfile.TemporaryDirectory(dir=out.parent, prefix=".bip-export-") as directory:
        partial = Path(directory) / "export.part"
        with partial.open("xb") as raw:
            os.fchmod(raw.fileno(), 0o600)
            yield raw
        os.replace(partial, out)


def export(inv: Inventory, out: Path, passphrase: str, machine: Any,
           extra: Optional[Dict[str, Any]] = None) -> Tuple[Dict[str, Any], Tally]:
    """`extra`: more in the manifest (an export for a place says so: to_place.py)."""
    info = {**manifest(inv, machine), **(extra or {})}
    for_place = bool(info.get("for_place"))
    if for_place:
        # Only these three trees are consumed by a place. Loose files and volumes are for machine moves.
        info["roots"] = {name: path for name, path in info["roots"].items() if name in PLACE_ROOTS}
    info["volumes"] = [] if for_place else volumes.kept(inv.data_dir)
    keys = None
    if vault_keys.sealed(inv.data_dir):   # sealed: the keys asked of the bridge first (nothing written if it can't)
        try:
            keys = vault_keys.export_keys(inv)
        except vault_keys.VaultKeysError as exc:
            raise SealedError(f"the vault's keys can't be exported now ({exc}): the vault is closed or being sealed; "
                              "try again in a few minutes") from exc
    sealed_out = _sealed_left_out(inv)

    def left_out(path: Path) -> bool:
        return sealed_out(path) or (for_place and path.is_symlink())

    out.parent.mkdir(parents=True, exist_ok=True)
    with archive_locks(inv.home, "export") as locks, _pending_export(out) as raw, \
            tempfile.TemporaryDirectory() as scratch, SealedWriter(raw, passphrase) as writer:
        tally = Tally(locks=locks)
        with tarfile.open(fileobj=writer, mode="w|gz", format=tarfile.PAX_FORMAT) as tar:
            data = json.dumps(info, indent=2).encode()
            entry = tarfile.TarInfo(MANIFEST)
            entry.size, entry.mode = len(data), 0o600
            tar.addfile(entry, io.BytesIO(data))
            if keys is not None:
                data = json.dumps({"v": 1, "keys": keys}).encode()
                entry = tarfile.TarInfo(vault_keys.EXPORT_MEMBER)
                entry.size, entry.mode = len(data), 0o600
                tar.addfile(entry, io.BytesIO(data))
            for name, root in info["roots"].items():
                add_tree(tar, inv, name, Path(root), tally, Path(scratch), left_out, from_memory=keys is not None)
            exported = volumes.export_all(info["volumes"], Path(scratch) / VOLUMES, volumes.podman())
            for path in exported:
                add_tree(tar, inv, f"{VOLUMES}/{path.name}", path, tally, Path(scratch))
            missed = sorted(set(info["volumes"]) - {p.name[:-len(volumes.SUFFIX)] for p in exported})
            tally.skipped += [f"podman volume {name}" for name in missed]
            data = json.dumps({"files": tally.files, "size": tally.size, "skipped": tally.skipped}).encode()
            entry = tarfile.TarInfo(SUMMARY)
            entry.size, entry.mode = len(data), 0o600
            tar.addfile(entry, io.BytesIO(data))
    if locks.warning:
        say(locks.warning)
    return info, tally


# -- stopping and resuming the source ---------------------------------------------------------------------------------

def services(home: Path, system: str) -> List[Tuple[str, str]]:
    """(how, name) of what runs this install here: its gateways, its bridge, its browsers, its nightly update."""
    from .family import bridge_restart
    from .update import gateway_units
    found = list(gateway_units())
    bridge = bridge_restart(home)
    found.append(("launchd" if system == "macos" else "systemd", bridge[-1].rsplit("/", 1)[-1]))
    units = home / ".config" / "systemd" / "user"
    if system != "macos" and units.is_dir():
        found += [("systemd", p.stem) for p in sorted(units.glob("bipagents-browser-*.service"))]
        if (units / "bipagents-update.timer").exists():
            found.append(("systemd", "bipagents-update.timer"))
    agents = home / "Library" / "LaunchAgents"
    if system == "macos" and (agents / "io.github.bipagents.update.plist").exists():
        found.append(("launchd", "io.github.bipagents.update"))
    return found


def stop(runner: hermes.Runner, found: List[Tuple[str, str]], home: Path) -> None:
    """Stopped and kept from starting again (at boot or login), each one noted for `resume`."""
    parked = home / ".config" / "bipagents" / "moved"
    for how, name in found:
        if how == "systemd":
            runner.run(["systemctl", "--user", "disable", "--now", name], check=False)
        elif how == "launchd":
            runner.run(["launchctl", "bootout", f"gui/{os.getuid()}/{name}"], check=False)
            plist = home / "Library" / "LaunchAgents" / f"{name}.plist"
            if plist.exists() and not runner.dry:
                parked.mkdir(parents=True, exist_ok=True)
                shutil.move(str(plist), str(parked / plist.name))
        else:
            runner.run([hermes.hermes_bin(), "gateway", "stop"], check=False)
            runner.run([hermes.hermes_bin(), "gateway", "uninstall"], check=False)
    record = home / ".config" / "bipagents" / MOVED
    runner.log.append(f"write {record}")
    if not runner.dry:
        record.parent.mkdir(parents=True, exist_ok=True)
        record.write_text(json.dumps({"stopped": found}, indent=2) + "\n", encoding="utf-8")


def resume(runner: hermes.Runner, home: Optional[Path] = None) -> List[str]:
    home = home or Path.home()
    record = home / ".config" / "bipagents" / MOVED
    try:
        found = [tuple(item) for item in json.loads(record.read_text(encoding="utf-8")).get("stopped", [])]
    except (OSError, ValueError):
        return []
    parked = home / ".config" / "bipagents" / "moved"
    started = []
    for how, name in found:
        if how == "systemd":
            if name.startswith("bipagents-browser-"):
                continue   # started by their first use (browsers on demand)
            runner.run(["systemctl", "--user", "enable", "--now", name], check=False)
        elif how == "launchd":
            plist = home / "Library" / "LaunchAgents" / f"{name}.plist"
            if (parked / plist.name).exists() and not runner.dry:
                shutil.move(str(parked / plist.name), str(plist))
            runner.run(["launchctl", "bootstrap", f"gui/{os.getuid()}", str(plist)], check=False)
        else:
            runner.run([hermes.hermes_bin(), "gateway", "install", "--start-now", "--start-on-login"], check=False)
        started.append(name)
    if not runner.dry:
        record.unlink(missing_ok=True)
    return started


# -- import -----------------------------------------------------------------------------------------------------------

@dataclass
class Target:
    home: Path
    repo: Path
    tailnet_name: Optional[str]
    lan_address: Optional[str]
    ports: Dict[int, int] = field(default_factory=dict)       # source port -> this machine's, when they differ
    sandbox: Optional[str] = None


def _metadata(tar: tarfile.TarFile, member: tarfile.TarInfo) -> Dict[str, Any]:
    if member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE) or member.sparse is not None:
        raise SealedError(safe_archive.REFUSED)
    if not 0 <= member.size <= safe_archive.MAX_JSON:
        raise SealedError(safe_archive.TOO_LARGE)
    with tar.extractfile(member) as stream:
        data = json.load(stream)
    if not isinstance(data, dict):
        raise SealedError(safe_archive.REFUSED)
    return data


@contextlib.contextmanager
def _archive_errors():
    try:
        yield
    except safe_archive.Refused as exc:
        raise SealedError(str(exc)) from None
    except (tarfile.TarError, EOFError, zlib.error, OSError, ValueError, OverflowError, RecursionError):
        raise SealedError(safe_archive.REFUSED) from None


def open_archive(path: Path, passphrase: str) -> Tuple[tarfile.TarFile, Dict[str, Any], Any]:
    with _archive_errors(), contextlib.ExitStack() as stack:
        handle = stack.enter_context(open(path, "rb"))
        reader = io.BufferedReader(SealedReader(handle, passphrase), buffer_size=1 << 20)
        tar = stack.enter_context(safe_archive.open_tar(reader))
        first = tar.next()
        if first is None or first.name != MANIFEST:
            raise SealedError("this export has no manifest")
        with safe_archive.checking(first.name):
            info = _metadata(tar, first)
        if info.get("format") != FORMAT:
            raise SealedError("this export was made by a newer BipAgents: update this one first")
        stack.pop_all()   # the caller owns the stream and handle on success
        return tar, info, handle


def rehome(path: str, info: Dict[str, Any], target: Target) -> Path:
    """Where a path of the source goes here: under this home, or this checkout, else the same place."""
    source = info["source"]
    for old, new in ((source["repo"], target.repo), (source["home"], target.home)):
        parts = _relative(Path(path), Path(old))
        if parts is not None:
            return Path(new).joinpath(*parts)
    return Path(path)


def place_work(home: Path) -> Path:
    """Use the verified encrypted state directory directly where the bridge installed a state link."""
    from . import backup
    try:
        mount = backup._check_staging(home, PLACE_IMPORT)
        work = mount / "state" / PLACE_IMPORT.name if mount else home / PLACE_IMPORT
        with safe_archive.checking(str(work)), safe_archive.directory(home, work.relative_to(home).parts):
            return work
    except (backup.BackupError, OSError, ValueError):
        raise SealedError(safe_archive.REFUSED) from None


def _restore_place(tar: tarfile.TarFile, info: Dict[str, Any], home: Path) -> Dict[str, Any]:
    """The receiver alone chooses the destinations. Source paths are for rewriting settings later."""
    roots = info.get("roots")
    if not isinstance(roots, dict) or "hermes" not in roots:
        raise SealedError(safe_archive.REFUSED)
    # Older sends listed Podman volumes separately from their other roots.
    if info.get("volumes") and VOLUMES not in roots:
        roots = {**roots, VOLUMES: ""}
    left_out = set()
    links = 0
    for name, value in roots.items():
        with safe_archive.checking(name):
            if not isinstance(value, str) or len(safe_archive.parts(name)) != 1:
                raise SealedError(safe_archive.REFUSED)
            if name not in PLACE_ROOTS:
                say(f"Ignored export root {name!r}")
                left_out.add(name)
    budget = safe_archive.Budget(count=PLACE_MAX_FILES)
    summary = {}
    seen = set()
    scratch = place_work(home) / "in"
    with safe_archive.directory(home, scratch.relative_to(home).parts) as top:
        for member in safe_archive.members(tar, budget):
            with safe_archive.checking(member.name):
                if member.name in (SUMMARY, vault_keys.EXPORT_MEMBER):
                    if member.name in seen:
                        raise SealedError(safe_archive.REFUSED)
                    seen.add(member.name)
                    data = _metadata(tar, member)
                    if member.name == vault_keys.EXPORT_MEMBER:
                        summary[VAULT_KEYS] = data.get("keys")
                    else:
                        # Internal restore results never come from the sender's summary.
                        summary.update({k: data[k] for k in ("files", "size", "skipped") if k in data})
                    continue
                # A place is always Linux: « \\ » and « a:b » are ordinary name characters there (review 19/12 B1).
                path = safe_archive.parts(member.name, posix=True)
                root = path[0]
                if root not in roots or (root in PLACE_ROOTS and len(path) == 1 and not member.isdir()):
                    raise SealedError(safe_archive.REFUSED)
                if member.issym():
                    # Never created nor followed, wherever it points: a venv's python -> /usr/bin/python3 or a linked
                    # .git must not refuse a whole export made before the sender ignored links (review 19/12 B4).
                    links += 1
                    if links <= 20:   # names in the journal, but not thousands of node_modules lines
                        say(f"Ignored export link {member.name!r}")
                    left_out.add("links")
                    continue
                if root not in PLACE_ROOTS:
                    if not member.isdir() and member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE):
                        raise SealedError(safe_archive.REFUSED)
                    if len(path) > 1:
                        say(f"Ignored export path {member.name!r}")
                    continue
                safe_archive.put(tar, member, budget, top, path, mode=0o600 | (member.mode & stat.S_IXUSR))
    if links > 20:
        say(f"Ignored {links} export links in all")
    if left_out:
        summary["left_out_code"] = sorted(left_out)
    return summary


def restore(tar: tarfile.TarFile, info: Dict[str, Any], target: Target, untrusted: bool = False) -> Dict[str, Any]:
    """A place accepts only data under its private staging directory. A machine move restores the owner's paths
    and links, walking each directory below the root by descriptor."""
    if untrusted:
        with _archive_errors():
            return _restore_place(tar, info, target.home)

    roots = {name: rehome(path, info, target) for name, path in info["roots"].items()}
    roots[VOLUMES] = target.home / VOLUMES_STAGE
    summary: Dict[str, Any] = {}
    opened: Dict[str, int] = {}
    skipped: List[str] = []   # anything under a link here
    binaries = own_binaries(target.home)
    try:
        while (member := tar.next()) is not None:
            tar.members = []   # a stream: nothing to go back to, nothing kept
            if member.name == SUMMARY:
                summary = {**json.loads(tar.extractfile(member).read()), **summary}   # type: ignore[union-attr]
                continue
            if member.name == vault_keys.EXPORT_MEMBER:   # a sealed place's keys: unpack() puts them beside their stores
                try:
                    summary[VAULT_KEYS] = json.loads(tar.extractfile(member).read()).get("keys")   # type: ignore
                except (ValueError, AttributeError):
                    raise SealedError("this export's vault keys can't be read") from None
                continue
            name, _, rel = member.name.partition("/")
            if name not in roots:
                continue
            base = roots[name]
            parts = tuple(x for x in Path(rel).parts if x not in ("", ".")) if rel else ()
            if rel and (".." in parts or Path(rel).is_absolute()):
                continue
            dest = base.joinpath(*parts)
            if _relative(dest, binaries) is not None:
                continue   # an export from before 19/11 carries the source machine's: this one has its own
            if not (member.isdir() or member.issym() or member.isfile()):
                continue
            if name not in opened:
                base.mkdir(parents=True, exist_ok=True)
                opened[name] = os.open(base, os.O_RDONLY | os.O_DIRECTORY)
            top = opened[name]
            try:
                if member.isdir():
                    fd = safe_archive.open_dir(parts, top, make=True)
                    try:
                        os.fchmod(fd, member.mode & 0o777 | 0o700)
                    finally:
                        os.close(fd)
                    continue
                if not parts:
                    continue   # a root is a folder
                parent = safe_archive.open_dir(parts[:-1], top, make=True)
            except safe_archive.NotBeneath:
                skipped.append(member.name)
                continue   # under a link: never written (our exports never put a file under one)
            try:
                leaf = parts[-1]
                with contextlib.suppress(FileNotFoundError):
                    if stat.S_ISDIR(os.stat(leaf, dir_fd=parent, follow_symlinks=False).st_mode):
                        continue   # a folder already there stays one
                if member.issym():
                    with contextlib.suppress(FileNotFoundError):
                        os.unlink(leaf, dir_fd=parent)
                    link = member.linkname
                    if os.path.isabs(link):
                        link = str(rehome(link, info, target))
                    os.symlink(link, leaf, dir_fd=parent)
                    continue
                source = tar.extractfile(member)
                assert source is not None
                partial = leaf + PARTIAL_SUFFIX
                with contextlib.suppress(FileNotFoundError):
                    os.unlink(partial, dir_fd=parent)
                fd = os.open(partial, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0),
                             0o600, dir_fd=parent)
                with os.fdopen(fd, "wb") as out:
                    shutil.copyfileobj(source, out, 1 << 20)
                    os.fchmod(out.fileno(), member.mode & 0o777 | 0o600)
                os.replace(partial, leaf, src_dir_fd=parent, dst_dir_fd=parent)
                os.utime(leaf, (member.mtime, member.mtime), dir_fd=parent, follow_symlinks=False)
            finally:
                os.close(parent)
    finally:
        for fd in opened.values():
            os.close(fd)
    if skipped:
        summary[SKIPPED] = skipped
        say(f"Not put in (a link, or under a folder that is a link here): {len(skipped)} item(s): "
            + ", ".join(skipped[:10]) + (" …" if len(skipped) > 10 else ""))
    return summary


def replacements(info: Dict[str, Any], target: Target) -> List[Tuple[re.Pattern, str]]:
    """What changes in the settings: the checkout, the home, the machine's tailnet name, the ports."""
    source = info["source"]
    end = r"(?=[/\"'\s:,;\]\)}=]|$)"
    found: List[Tuple[re.Pattern, str]] = []
    for old, new in ((source["repo"], str(target.repo)), (source["home"], str(target.home))):
        if old and old != new:
            found.append((re.compile(re.escape(old) + end, re.M), new))
    name = source.get("tailnet_name")
    if name and target.tailnet_name and name != target.tailnet_name:
        found.append((re.compile(r"(?<![\w.-])" + re.escape(name) + r"(?![\w-])"), target.tailnet_name))
    hosts = [r"127\.0\.0\.1", "localhost"] + ([re.escape(target.tailnet_name)] if target.tailnet_name else [])
    for old, new in target.ports.items():
        for host in hosts:
            found.append((re.compile(rf"(?<={host}:){old}(?!\d)"), str(new)))
        found.append((re.compile(rf"(?<=API_SERVER_PORT=){old}(?!\d)"), str(new)))
        found.append((re.compile(rf"(?m)^(\s*port\s*=\s*){old}\s*$"), rf"\g<1>{new}"))
    return found


def settings_files(roots: List[Path]) -> Iterator[Path]:
    """The settings among the restored files: not conversations, files, memories or browser profiles."""
    for root in roots:
        if root.is_file():
            if root.name == "family-notebook.json":
                continue
            if root.suffix in TEXT_SUFFIXES or root.name in TEXT_NAMES:
                yield root
            continue
        for folder, dirs, files in os.walk(root):
            here = Path(folder)
            dirs[:] = [d for d in dirs if d not in NOT_SETTINGS]
            for name in files:
                if name == "family-notebook.json":
                    continue  # search text, including private restored searches
                path = here / name
                if (path.suffix in TEXT_SUFFIXES or name in TEXT_NAMES) and not path.is_symlink():
                    try:
                        if path.stat().st_size <= 4 * 1024 * 1024:
                            yield path
                    except OSError:
                        continue


def rewrite(paths: Iterator[Path], *passes: List[Tuple[re.Pattern, str]]) -> int:
    """Each file with every pass's replacements (one after the other: ports first to marks, then to the new ones),
    written once."""
    changed = 0
    for path in paths:
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        if path.name == "bridge.toml":   # read again and written under the bridge's lock, checked (bridgeconf)
            changed += bridgeconf.update(path, lambda now: _substituted(now, passes))
            continue
        new = _substituted(text, passes)
        if new != text:
            mode = path.stat().st_mode & 0o777
            path.write_text(new, encoding="utf-8")
            os.chmod(path, mode)
            changed += 1
    return changed


def _substituted(text: str, passes) -> str:
    for found in passes:
        for pattern, value in found:
            text = pattern.sub(value, text)
    return text


def set_in_section(text: str, section: str, key: str, value: Optional[str]) -> str:
    """`key = value` in a TOML section (added, replaced, or removed with value None); the rest as it is."""
    lines = text.splitlines()
    start = next((i for i, line in enumerate(lines) if line.strip() == f"[{section}]"), None)
    if start is None:
        if value is None:
            return text
        return text.rstrip("\n") + f"\n\n[{section}]\n{key} = {value}\n"
    end = next((i for i in range(start + 1, len(lines)) if lines[i].lstrip().startswith("[")), len(lines))
    at = next((i for i in range(start + 1, end) if re.match(rf"\s*{re.escape(key)}\s*=", lines[i])), None)
    if at is not None:
        if value is None:
            del lines[at]
        else:
            lines[at] = f"{key} = {value}"
    elif value is not None:
        lines.insert(start + 1, f"{key} = {value}")
    return "\n".join(lines) + "\n"


def adjust_bridge(config: Path, info: Dict[str, Any], target: Target, old_toml: Dict[str, Any]) -> None:
    """What the text rewrite cannot know: this machine's local network, old file paths still in conversations."""
    bridgeconf.update(config, lambda text: _adjusted(text, info, target, old_toml))


def _adjusted(text: str, info: Dict[str, Any], target: Target, old_toml: Dict[str, Any]) -> str:
    if target.lan_address:
        text = set_in_section(text, "lan", "address", json.dumps(target.lan_address))
    else:   # a rented server: no door on its network (it would be on the Internet)
        text = set_in_section(text, "lan", "enabled", "false")
        text = set_in_section(text, "lan", "address", None)
    if info["source"]["home"] != str(target.home):
        # Conversations keep the files' old paths (MEDIA: lines): they are found in their new place.
        for old_key, old_value in ((old_toml.get("media") or {}).get("roots") or {}).items():
            new_value = str(rehome(old_value, info, target))
            if old_key != new_value and f"{json.dumps(old_key)} =" not in text:
                text = re.sub(r"(?m)^\[media\.roots\]\s*$", lambda m: f"{m.group(0)}\n{json.dumps(old_key)} = "
                              f"{json.dumps(new_value)}", text, count=1)
    if info.get("isolated") and not target.sandbox:
        text = re.sub(r"(?m)^(\s*(?:isolated|sandboxed)\s*=\s*)true\s*$", r"\g<1>false", text)
    return text


def set_env(path: Path, key: str, value: str) -> None:
    lines = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
    lines = [line for line in lines if line.split("=", 1)[0].strip() != key] + [f"{key}={value}"]
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    os.chmod(path, 0o600)


def unpack(tar: tarfile.TarFile, info: Dict[str, Any], target: Target, config: Path) -> Tuple[Dict[str, Any], int]:
    """The export's files in place here and its settings adjusted to this machine. Returns the export's summary and
    how many settings files changed."""
    import tomllib
    if config.exists() and vault_keys.sealed(vault_keys.data_dir(config, target.home)):
        # a place whose vault is sealed (a place of the offer): its data is never merged under an import (what the
        # export doesn't bring would stay sealed with keys nothing opens any more); `bipagents send` sets the place's
        # own aside and puts it back if anything fails
        raise SealedError("This place's vault is sealed: an import can't go over it. Send your agents to it with "
                          "`bipagents send` instead (nothing here is lost if it fails).")
    summary = restore(tar, info, target)
    import_volumes(target.home)
    if not config.exists():
        raise SealedError("the export holds no bridge config: it was not made by `bipagents export`")
    data = rehome(info["roots"]["data"], info, target) if info["roots"].get("data") else None
    if VAULT_KEYS in summary:   # an enrolled place's export: today's layout here (each key beside its store)
        if data is None:
            raise SealedError("this export's vault keys have no data folder to go to")
        try:
            vault_keys.back_to_today(data, summary.pop(VAULT_KEYS))
        except vault_keys.VaultKeysError as exc:
            raise SealedError(f"this export's vault keys can't be put back: {exc}") from exc
    old_toml = tomllib.loads(config.read_text(encoding="utf-8"))
    roots = [rehome(path, info, target) for path in info["roots"].values()]
    changed = rewrite(settings_files(roots), replacements(info, target))
    adjust_bridge(config, info, target, old_toml)
    (config.parent / "existing-hermes.json").unlink(missing_ok=True)   # Hermes is BipAgents' own here
    (config.parent / MOVED).unlink(missing_ok=True)
    return summary, changed


def import_volumes(home: Path) -> List[str]:
    """The agents' volumes of an export (or a backup) into podman, under their names; the tars of those imported go.
    Without podman they stay, and the next `bipagents import` of the same file, or this, can be run again."""
    stage = home / VOLUMES_STAGE
    if not stage.is_dir():
        return []
    filled = volumes.import_all(stage, volumes.podman())
    for name in filled:
        (stage / f"{name}{volumes.SUFFIX}").unlink(missing_ok=True)
    left = sorted(p.name for p in stage.glob(f"*{volumes.SUFFIX}"))
    if filled:
        say(f"  the agents' volumes back in podman: {', '.join(filled)}")
    if left:
        say(f"  not put back in podman (no podman here?), kept in {stage}: {', '.join(left)}")
    return filled


def import_main(argv: List[str]) -> int:
    from .__main__ import compress_memory, gateway_service, start_service, venv, wait_for, write
    from .detect import detect
    from .ports import Ports, pick_block, port_free
    from .stack import Install, bip_languages, bridge_service, door_slice, pocket_service
    from .update import agents_of, check_agents, report

    parser = argparse.ArgumentParser(prog="bipinstall import", description="Install here an install exported with "
                                     "`bipagents export` on another machine")
    parser.add_argument("archive", help="the exported file")
    parser.add_argument("--passphrase-file", help="a file holding its passphrase (default: asked)")
    parser.add_argument("--yes", action="store_true", help="no questions (the passphrase still comes from a file)")
    parser.add_argument("--no-tailscale", action="store_true", help="nothing published on a tailnet (tests)")
    parser.add_argument("--dry-run", action="store_true", help="read the file and say what would be done")
    args = parser.parse_args(argv)
    runner = hermes.Runner(dry=args.dry_run)
    archive = Path(args.archive).expanduser()
    if not archive.is_file():
        say(ui.fail(f"No file at {archive}."))
        return 1
    home = Path.home()
    config = home / ".config" / "bipagents" / "bridge.toml"
    if config.exists():
        say(ui.fail("This account already has BipAgents. Import into an account without it (or `bipagents uninstall "
                    "--all` first: it removes this one's agents)."))
        return 1
    if (hermes.hermes_home() / "config.yaml").exists() and not (hermes.hermes_home() / hermes.UNFINISHED).exists():
        say(ui.fail(f"This account already has a Hermes ({hermes.hermes_home()}): import into an account without one."))
        return 1
    from . import rustbridge
    if not rustbridge.asset() and not os.environ.get(rustbridge.BUILD):
        say(ui.fail(rustbridge.unsupported()))   # before anything is changed
        return 1

    if args.passphrase_file:
        passphrase = Path(args.passphrase_file).expanduser().read_text(encoding="utf-8").strip()
    else:
        passphrase = getpass.getpass(ui.question("Its passphrase (shown on the other machine): "))
    try:
        tar, info, handle = open_archive(archive, passphrase)
    except SealedError as exc:
        say(ui.fail(str(exc).capitalize() + "."))
        return 1

    machine = detect()
    source = info["source"]
    say(ui.banner(os.environ.get("USER", ""), machine.summary))
    say(f"\nThe install of {source['user']} on {source['host']} ({source['system']}, {source['arch']}), exported "
        f"{info['created'][:16].replace('T', ' ')} UTC: {', '.join(a['display_name'] for a in info['agents']) or 'no agent'}.")
    if machine.system == "linux" and not args.dry_run:
        from .account import ensure_user_services
        if not ensure_user_services(say):
            return 1
    if args.no_tailscale:
        machine.tailnet_name = None
    elif not machine.tailnet_name:
        say(ui.sad("Tailscale isn't connected."))
        say("Install it and sign in with the same account as before (https://tailscale.com/download), then run this again.")
        return 1
    if machine.cloud:
        machine.lan_addresses = []

    # Ports: the same ones when they are free here (the phones then find everything where it was).
    ports = info["ports"]
    wanted = [ports["hub"], ports["bridge"], ports["lan"]] + ([ports["desk"]] if ports["desk"] in info["published"] else [])
    mapping: Dict[int, int] = {}
    if not all(port_free(p) for p in wanted):
        block = pick_block()
        mapping = {old: new for old, new in ((ports["hub"], block.hermes), (ports["bridge"], block.bridge),
                                             (ports["lan"], block.lan), (ports["desk"], block.desk)) if old != new}
    busy = [f"{a['display_name']} ({a['space_port']})" for a in info["agents"] if a.get("space_port")
            and not port_free(a["space_port"])]
    if busy:
        say(ui.fail(f"Ports of these agents' own spaces are taken on this machine: {', '.join(busy)}."))
        return 1
    target = Target(home=home, repo=REPO, tailnet_name=machine.tailnet_name,
                    lan_address=(machine.lan_addresses or [None])[0], ports=mapping, sandbox=hermes.sandbox_runtime())

    same_address = (not mapping or ports["bridge"] not in mapping) and source.get("tailnet_name") == target.tailnet_name
    if same_address:
        say(ui.note("Same name on the tailnet, same ports: your phones will find their agents by themselves."))
    elif source.get("tailnet_name") and target.tailnet_name and source["tailnet_name"] != target.tailnet_name:
        old_name, new_name = source["tailnet_name"].split(".")[0], target.tailnet_name.split(".")[0]
        say(ui.note(f"Your phones know these agents at {old_name}; this machine is {new_name} on the tailnet. For them to "
                    f"need nothing,\n    rename the old machine in Tailscale (e.g. {old_name}-old), name this one "
                    f"{old_name}, then run this again.\n    Otherwise each phone scans a new QR code at the end."))
    if mapping:
        say(ui.note(f"Ports taken here: this install moves to {min(mapping.values()) - 2}–{min(mapping.values()) + 7}."))
    if info.get("isolated") and not target.sandbox:
        say(ui.note("No sandbox here (podman, on Linux): your agents keep their memory and conversations, but lose "
                    "their terminal,\n    file access and vault until one is installed."))
    if info.get("browsers") and not target.sandbox:
        say(ui.note("No podman here: the agents' visible browsers stay off (their profiles are kept)."))
    free = shutil.disk_usage(home).free
    if free < archive.stat().st_size * 3:
        say(ui.fail(f"Not enough disk space here ({free // 2**30} GB free for a {archive.stat().st_size // 2**20} MB "
                    "export, which takes about three times its size once unpacked)."))
        return 1
    if args.dry_run:
        say("\nDry run: nothing changed.")
        return 0
    if not args.yes:
        from .__main__ import ask, yes
        if not yes(ask("\nInstall it here? (y/n)", "y")):
            return 1

    total = 5 + (1 if info.get("browsers") and target.sandbox else 0)
    steps = iter(range(1, total + 1))
    say(ui.step(next(steps), total, "Hermes, in the same version"))
    if archive_commit(info):
        hermes.HERMES_COMMIT = archive_commit(info)
    from .plan import make_plan
    hermes.install(runner, browser=make_plan(machine, False).browser != "none")
    skipped = hermes.apply_patches(runner, REPO / "hermes" / "patches")
    if skipped:
        say(f"  Patches not applied to this Hermes version: {', '.join(skipped)}.")

    say(ui.step(next(steps), total, "Your agents, their memory and their files"))
    try:
        summary, changed = unpack(tar, info, target, config)
    except SealedError as exc:
        say(ui.fail(str(exc).capitalize() + "."))
        return 1
    finally:
        tar.close()
        handle.close()
    inv = read_inventory(config, home)
    say(ui.done(f"{summary.get('files', '?')} files back in place, {changed} settings adjusted to this machine."))
    if summary.get("skipped"):
        say(ui.note(f"{len(summary['skipped'])} files could not be read on the other machine (written by a sandbox): "
                    "not moved."))
    if target.sandbox and info.get("isolated"):
        # The sandbox's engine where it is here (podman's path differs between systems).
        for home_dir in inv.hermes_homes():
            if (home_dir / ".env").exists():
                set_env(home_dir / ".env", "HERMES_DOCKER_BINARY", target.sandbox)
        if Path(target.sandbox).name == "podman":
            hermes.podman_short_names(runner)
    elif info.get("isolated"):
        # No sandbox here: as a fresh install without one, no terminal or disk for the agents (they would run on this
        # machine, next to the bridge's keys) until one is installed.
        profiles = [hermes.HUB_PROFILE] + sorted(p.name for p in (inv.hermes_home / "profiles").glob("*") if p.is_dir())
        for profile in profiles:
            prefix = [hermes.hermes_bin()] + ([] if profile == hermes.HUB_PROFILE else ["-p", profile])
            runner.run(prefix + ["config", "set", "terminal.backend", "local"], check=False)
            runner.run(prefix + ["tools", "disable", *hermes.DISK_TOOLS, "--platform", "api_server"], check=False)

    say(ui.step(next(steps), total, "The agents' gateway and voices"))
    base = (mapping.get(ports["bridge"], ports["bridge"])) - 3
    inst = Install(repo=REPO, home=home, ports=Ports(base), tailnet_name=target.tailnet_name,
                   lan_address=target.lan_address)
    try:   # the bridge's binaries for this machine (their helper runs the agents' browser tools)
        rustbridge.ensure(home, REPO, runner)
    except rustbridge.RustBridgeError as exc:
        say(ui.fail(f"The bridge couldn't be installed: {exc}"))
        say(ui.note("Try the import again in a few minutes (`bipagents uninstall --all` first if it finds BipAgents here)."))
        return 1
    venv(REPO / "installer", runner)   # what the bridge runs the installer with (`place import`, restores)
    gateway_service(inst, machine, runner)
    from .__main__ import pocket_running, start_pocket_service
    if not pocket_running():
        venv(REPO / "pocket", runner)
        label, path, content = pocket_service(inst, machine.system, bip_languages())
        write(path, content, runner)
        start_pocket_service(machine.system, inst, label, path, runner)
    if machine.cloud:
        compress_memory(machine, runner)

    say(ui.step(next(steps), total, "The bridge"))
    label, path, content = bridge_service(inst, machine.system)
    if machine.system == "linux":
        write(*door_slice(inst), runner)   # the bridge's own slice, out of its agents' memory share
    write(path, content, runner)
    start_service(machine.system, label, path, runner)
    bridge = rustbridge.cli(home, REPO)
    if any(a.get("space") for a in info["agents"]):
        runner.run(bridge + ["spaces", "start", "--config", str(config)], cwd=REPO / "bridge", check=False)
    if info.get("browsers") and target.sandbox:
        say(ui.step(next(steps), total, "Your agents' visible browsers"))
        for agent in info["agents"]:
            ports_file = inv.browsers_root / agent["name"] / "ports.json"
            try:
                taken = json.loads(ports_file.read_text(encoding="utf-8")).values()
            except (OSError, ValueError):
                continue
            if not all(port_free(p) for p in taken):
                ports_file.unlink()   # others are picked
        try:
            hermes.build_browser(runner, target.sandbox, REPO)
            from . import browser_refresh
            from .__main__ import INSTALLER_PYTHON
            browser_refresh.install_timer(runner, REPO, INSTALLER_PYTHON)   # Chrome's security fixes, each night
            runner.run(bridge + ["browser", "add", "--all", "--config", str(config)], cwd=REPO / "bridge")
            if machine.system == "linux":
                runner.run(["systemctl", "--user", "restart", label], check=False)
            say(ui.done("Their browsers are back, logins included (some sites may ask again from a new address)."))
        except RuntimeError as exc:
            say(ui.fail("The browsers couldn't be set up: your agents work without them."))
            say(ui.note(str(exc)[-300:]))

    say(ui.step(next(steps), total, "Tailscale and checks"))
    if not args.no_tailscale:
        for command in serve_commands(machine.tailscale, [mapping.get(p, p) for p in info["published"]]):
            runner.run(command, check=False)
    from . import migrations
    from .update import restart
    from .upgrade import install_command
    install_command(runner)
    for line in migrations.run(runner):
        say(ui.done(line))
    restart(runner)   # the gateways connect to the bridge's tools and the browsers, now all up
    ok = report(agents_of(config), check_agents(agents_of(config), expect_clarify=False))
    wait_for(f"http://127.0.0.1:{inst.ports.bridge}/health")
    (hermes.hermes_home() / hermes.UNFINISHED).unlink(missing_ok=True)

    if same_address:
        say(ui.finale("Moved! Your phones find their agents by themselves."))
    else:
        say(ui.finale("Moved! On each phone, scan this code (then delete the old agents in the app)."))
        subprocess.run(bridge + ["qr", "--config", str(config)], cwd=REPO / "bridge", check=False)
    if info.get("model_url") and not _reachable(info["model_url"]):
        say(ui.note(f"The model at {info['model_url']} doesn't answer from here: choose another one in the app "
                    "(an agent › Model) or with `hermes model`."))
    say(f"On {source['host']}, once everything works here: `bipagents uninstall --all` removes the old copy.")
    return 0 if ok else 1


def _reachable(url: str) -> bool:
    import httpx
    try:
        httpx.get(url.rstrip("/") + "/models", timeout=5)
        return True
    except httpx.HTTPError:
        return False


def export_main(argv: List[str]) -> int:
    from .detect import detect
    from .family import find_config

    parser = argparse.ArgumentParser(prog="bipinstall export", description="Everything this account's agents need, in "
                                     "one encrypted file: to move them to another machine, or as a backup")
    parser.add_argument("-o", "--output", help="the file to write (default: ~/bipagents-<machine>-<date>.bipagents)")
    parser.add_argument("--moving", action="store_true", help="stop this install once the copy is made (it moves); "
                        "`bipagents resume` starts it again")
    parser.add_argument("--passphrase-file", help="take the passphrase from this file instead of making one")
    parser.add_argument("--config", help="the bridge's config (default: found)")
    args = parser.parse_args(argv)
    runner = hermes.Runner()
    home = Path.home()
    config = find_config(args.config)
    inv = read_inventory(config, home)
    if not (inv.toml.get("hermes") or {}).get("hub_url"):
        say(ui.fail("This bridge was set up by hand (no [hermes] hub_url): copy its machine's files yourself."))
        return 1
    machine = detect()
    stamp = datetime.date.today().isoformat()
    out = Path(args.output).expanduser() if args.output else home / f"bipagents-{socket.gethostname().split('.')[0]}-{stamp}.bipagents"
    passphrase = (Path(args.passphrase_file).expanduser().read_text(encoding="utf-8").strip() if args.passphrase_file
                  else new_passphrase())
    found: List[Tuple[str, str]] = []
    if args.moving:
        found = services(home, machine.system)
        say("Stopping this install while it is copied (it moves)…")
        stop(runner, found, home)
    say("Copying your agents, their memory, files and settings (encrypted)…")
    kept = out.is_file()
    try:
        info, tally = export(inv, out, passphrase, machine)
    except SealedError as exc:   # refused (a database that can't be copied whole, the vault's keys): said, no trace
        if found:
            resume(runner, home)
            say(ui.note("Export failed: this install runs again here."))
        text = str(exc)
        say(ui.fail(exc.told() if isinstance(exc, SqliteCopyError)
                    else text[:1].upper() + text[1:] + ("" if text.endswith(".") else ".")))
        say(f"No export was written: {out} is as it was before." if kept else "No export was written.")
        return 1
    except BaseException:
        if found:
            resume(runner, home)
            say(ui.note("Export failed: this install runs again here."))
        raise
    say(ui.done(f"{tally.files} files, {tally.size / 2**20:.0f} MB before compression → {out} "
                f"({out.stat().st_size / 2**20:.0f} MB)."))
    if tally.skipped:
        say(ui.note(f"{len(tally.skipped)} files unreadable from this account (written by a sandbox) were left out."))
    say(f"\n{ui.BOLD}Its passphrase{ui.RESET} (needed to open it; write it down, it is shown only now):\n\n    {passphrase}\n")
    if args.moving:
        name = (machine.tailnet_name or "").split(".")[0]
        say("Next, on the new machine (Linux or a Mac, with Tailscale signed in to the same account):")
        say(f"  1. Copy the file there, e.g.  scp {out} user@new-machine:")
        if name:
            say(f"  2. For your phones to need nothing: in Tailscale's admin, rename this machine ({name}-old) and name "
                f"the new one {name}.")
        say(f"  3. On it: curl -fsSL https://raw.githubusercontent.com/{public_repo.SLUG}/{public_repo.BRANCH}/install.sh "
            f"| bash -s -- import {out.name}")
        say("This install is stopped here; `bipagents resume` starts it again if you change your mind.")
    else:
        say("Keep the file and its passphrase apart. It holds your agents' keys: whoever has both can run them.")
    return 0


def resume_main(argv: List[str]) -> int:
    started = resume(hermes.Runner())
    if not started:
        say("Nothing was stopped by `bipagents export --moving` here.")
        return 0
    say(ui.done(f"Started again here: {', '.join(started)}."))
    return 0
