"""`bipagents encrypt`: this account's space encrypted at rest (internal/space-encryption.md, private, bridge-rs/src/space.rs).

Everything personal (Hermes' home, the bridge's config and data, the backup key, the browsers' profiles) moves into
one gocryptfs folder whose key is two shares: one on this server, the other at Kerfy's key service (keys-rs/, at
another provider). After a reboot the bridge fetches it and opens the folder by itself; the agents' services wait for
it (a drop-in each: `ConditionPathExists` on the open folder's marker) and the bridge starts them once it is open.

    bipagents encrypt [--yes] [--keep-rollback] [--allow-other]     encrypt now (the agents stop for a minute or so)
    bipagents encrypt status | unlock | lock | verify | finish    the bridge's `space` command

The key service: --key-service URL (or $BIPAGENTS_KEYS_URL) and this place's own key-service token
($BIPAGENTS_KEYS_TOKEN, else keys.json's); a server of the offer has both from its setup (keys.json: the address,
the token and the guichet's grant). Never the backups' token (backup.json): the key service's token stays in clear
beside the encrypted folder, so it must open nothing else at the guichet (audit 2026-10-27, 17). Off unless run: the offer turns it on per place by putting « keys »
in the place's setup (cloud.py), a self-hosted install only by running this."""
from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
from fnmatch import fnmatchcase
from pathlib import Path
from typing import Dict, List, Optional, Sequence

from . import ui

KEYS = Path(".config") / "bipagents" / "keys.json"   # {url, grant, signature}: from the offer's setup
SPACE = Path(".local") / "share" / "bipagents" / "space"
MARKER = ".bipagents-space"
DROP_IN = "50-bipagents-space.conf"
# The services that read or write someone's data: they wait for the open folder. Not the bridge (its locked door
# opens the folder) nor the voices (no one's data).
GATED = ("hermes-gateway*.service", "bipagents-hermes.service", "bipagents-backup*.service",
         "bipagents-refresh-browser.service", "bipagents-update.service", "bipagents-browser-*.service",
         "bipagents-space-*.service")
BRIDGE = "bipagents-bridge.service"
MOUNTER = "bipagents-space-open.service"  # transient gocryptfs unit, never a gateway
TIMERS = ("bipagents-backup.timer", "bipagents-refresh-browser.timer", "bipagents-update.timer",
          "bipagents-backup-thin.timer")
HOLD = "99-bipagents-space-migration.conf"
# Among them, those running all the time: started by the bridge once the folder is open (the others are timers' or
# started when needed).
STARTED = ("hermes-gateway", "bipagents-hermes", "bipagents-space-")

EXPLAIN = """Your space will be encrypted on this server's disk.

  What changes: everything personal (your agents' memories, conversations, files, the bridge's data and keys)
  goes into an encrypted folder. Its key is in two halves: one on this server, the other at Kerfy Studio's key
  service, at another provider. A disk image alone cannot open the folder.
  We try to overwrite originals before deletion. Readable traces can remain, especially on SSDs.
  After a reboot, the bridge fetches the other half and opens your space by itself: nothing for you to do.

  What it does not protect against: Kerfy Studio (which runs the key service), someone reading the running
  server's memory, or a server's host that boots it with its own code (each opening is logged at the key service).

  Your agents stop during copying, verification and cleanup. Larger spaces take longer. Free disk needed: about as much as your data."""


def home() -> Path:
    return Path(os.environ.get("HOME") or Path.home())


def units_dir(base: Optional[Path] = None) -> Path:
    return (base or home()) / ".config" / "systemd" / "user"


def gated_units(base: Optional[Path] = None) -> List[str]:
    """This account's units that hold someone's data: those written in its systemd folder, and its browsers'
    containers (quadlets, generated as services of the same name)."""
    found = set()
    folder = units_dir(base)
    for pattern in GATED:
        found.update(p.name for p in folder.glob(pattern) if p.is_file())
    quadlets = (base or home()) / ".config" / "containers" / "systemd"
    found.update(p.stem + ".service" for p in quadlets.glob("bipagents-browser-*.container"))
    return sorted(found - {MOUNTER})


def started_units(gated: Sequence[str]) -> List[str]:
    return [u for u in gated if u != MOUNTER and u.removesuffix(".service").startswith(STARTED)]


def drop_in(space: Path) -> str:
    return ("# BipAgents: this service waits for the encrypted space to be open (bipagents encrypt).\n"
            "[Unit]\n"
            f"ConditionPathExists={space / 'open' / MARKER}\n")


def write_drop_ins(units: Sequence[str], space: Path, base: Optional[Path] = None,
                   *, created: Optional[List[Path]] = None) -> List[Path]:
    written = [] if created is None else created
    for unit in units:
        _add_guard(unit, DROP_IN, drop_in(space), written, base)
    return written


def remove_drop_ins(paths: Sequence[Path]) -> List[str]:
    """Only paths recorded by this migration, never all matching drop-ins in the account."""
    errors = []
    for path in paths:
        try:
            path.unlink()
        except OSError as exc:
            errors.append(str(exc))
        try:
            path.parent.rmdir()
        except OSError:
            pass  # other drop-ins
    return errors


def key_service(args_url: Optional[str], base: Optional[Path] = None) -> Dict[str, str]:
    """The key service's address, this place's token and, the first time, the guichet's grant (never shown)."""
    base = base or home()
    saved = {}
    try:
        from .vault_keys import space_dir
        root = space_dir(base)
        # Reuse the sealed vault's grant. Never substitute the backup token.
        path = root / "keyservice.json" if (root / "vault.share").exists() else base / KEYS
        saved = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        pass
    url = args_url or os.environ.get("BIPAGENTS_KEYS_URL") or saved.get("url") or ""
    token = os.environ.get("BIPAGENTS_KEYS_TOKEN") or saved.get("token") or ""
    found = {"BIPAGENTS_KEYS_URL": url, "BIPAGENTS_KEYS_TOKEN": token}
    if saved.get("grant") and saved.get("signature"):
        found.update({"BIPAGENTS_KEYS_GRANT": saved["grant"], "BIPAGENTS_KEYS_SIGNATURE": saved["signature"]})
    return found


def bridge_command(base: Optional[Path] = None) -> List[str]:
    from .rustbridge import cli
    return cli(base or home())


def missing_tools() -> Optional[str]:
    if sys.platform != "linux":
        return "Encrypting the space needs Linux (gocryptfs, FUSE)."
    if not shutil.which("gocryptfs"):
        return "gocryptfs is missing: sudo apt install gocryptfs fuse3 (Ubuntu, Debian) or sudo dnf install gocryptfs fuse3 (Fedora)."
    if not (shutil.which("fusermount3") or shutil.which("fusermount")):
        return "FUSE is missing: sudo apt install fuse3 (Ubuntu, Debian) or sudo dnf install fuse3 (Fedora)."
    return None


def run(args: Sequence[str], env: Optional[Dict[str, str]] = None) -> subprocess.CompletedProcess:
    return subprocess.run(list(args), text=True, capture_output=True, env={**os.environ, **(env or {})}, check=False)


class MigrationError(Exception):
    pass


def _manager(runner, *args: str) -> str:
    result = runner(["systemctl", "--user", *args])
    if result.returncode:
        raise MigrationError(f"systemctl {' '.join(args)} failed ({result.returncode})")
    return result.stdout


def _inventory(runner, *, mounted=False) -> List[str]:
    # Also look at loaded units: generated services and even a deleted unit file
    # can still be running. Never pass a pattern to stop/start.
    found = {BRIDGE, *gated_units()}
    found.update(name for name in TIMERS if (units_dir() / name).is_file())
    if (units_dir() / MOUNTER).exists():
        raise MigrationError(f"{MOUNTER} is reserved for the encrypted mount")
    listing = _manager(runner, "list-units", "--all", "--plain", "--full", "--no-legend", "--no-pager")
    if not listing.strip():
        raise MigrationError("empty user service inventory")
    for line in listing.splitlines():
        if not line.strip():
            continue
        fields = line.split()
        if len(fields) < 4 or "." not in fields[0]:
            raise MigrationError("cannot read the user service inventory")
        name = fields[0]
        if name == MOUNTER and mounted:
            continue
        if name == MOUNTER:
            raise MigrationError(f"unexpected mount service: {name}")
        if name in TIMERS or any(fnmatchcase(name, pattern) for pattern in GATED):
            found.add(name)
    for name in found:
        if (not re.fullmatch(r"[a-zA-Z0-9_.-]+", name)
                or name.startswith("hermes-gateway") and name != "hermes-gateway.service"
                or name.startswith("bipagents-backup") and name not in (
                    "bipagents-backup.service", "bipagents-backup-check.service", "bipagents-backup.timer",
                    "bipagents-backup-thin.service", "bipagents-backup-thin.timer")):
            raise MigrationError(f"cannot identify a managed service: {name}")
    return sorted(found)


def _active(runner, unit: str, *, held: bool = False, gated: bool = False) -> bool:
    # is-active's nonzero exit also means a failed bus call. Require an
    # unambiguous answer for each unit, including its pending job and PIDs.
    fields = "Id,Description,LoadState,ActiveState,SubState,Job,MainPID,ControlPID,KillMode,DropInPaths"
    out = _manager(runner, "show", "--all", f"--property={fields}", unit)
    props = dict(line.split("=", 1) for line in out.splitlines() if "=" in line)
    if (props.get("Id") != unit or props.get("LoadState") != "loaded"
            or props.get("Job") not in ("", "0")):
        raise MigrationError(f"unknown service state or job pending: {unit}")
    if unit not in TIMERS and props.get("KillMode") not in ("control-group", "mixed"):
        raise MigrationError(f"cannot ensure child processes stop: {unit}")
    if unit.startswith("bipagents-space-"):
        agent = unit.removeprefix("bipagents-space-").removesuffix(".service")
        if props.get("Description") != f"BipAgents space of {agent} (Hermes gateway)":
            raise MigrationError(f"unrecognised space service: {unit}")
    folder = units_dir() / f"{unit}.d"
    if "DropInPaths" not in props:
        raise MigrationError(f"unknown service guards: {unit}")
    paths = props["DropInPaths"].split()
    if gated and str(folder / DROP_IN) not in paths:
        raise MigrationError(f"space gate not loaded for {unit}")
    guard = str(folder / HOLD)
    if held and paths[-1:] != [guard]:
        raise MigrationError(f"migration guard not loaded last for {unit}")
    if not held and guard in paths:
        raise MigrationError(f"migration guard still loaded for {unit}")
    state = props.get("ActiveState"), props.get("SubState")
    if state == ("inactive", "dead"):
        if unit in TIMERS or props.get("MainPID") == props.get("ControlPID") == "0":
            return False
    if state == ("active", "waiting" if unit in TIMERS else "running"):
        if unit in TIMERS:
            return True
        if unit == BRIDGE or unit.startswith((*STARTED, "bipagents-browser-")):
            if props.get("MainPID", "").isdigit() and int(props["MainPID"]) > 0:
                return True
    # In particular don't interrupt/replay a backup, update or refresh.
    raise MigrationError(f"{unit} is busy or its state is uncertain, try again later")


def _add_guard(unit: str, name: str, text: str, created: List[Path], base: Optional[Path] = None) -> None:
    folder = units_dir(base) / f"{unit}.d"
    if folder.is_symlink():
        raise MigrationError(f"unsafe service directory: {folder}")
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / name
    if name == DROP_IN and not path.is_symlink() and path.is_file() and path.read_text() == text:
        return  # pre-existing, not ours to remove on failure
    with path.open("x", encoding="utf-8") as f:
        created.append(path)
        f.write(text)


def _release(paths: List[Path], runner, resume: List[str], units: List[str]) -> List[str]:
    errors = remove_drop_ins(paths)
    try:
        _manager(runner, "daemon-reload")
        # Even a successful reload must have released the inactive producers.
        for unit in units:
            if unit not in resume:
                _active(runner, unit)
    except (OSError, MigrationError, subprocess.SubprocessError, ValueError) as exc:
        errors.append(str(exc))
    # A stop can fail after changing only part of the batch. start is
    # idempotent for running daemons. Never replay a one-shot or enable a unit.
    for unit in sorted(resume, key=lambda u: u in TIMERS):
        try:
            _manager(runner, "start", unit)
            if not _active(runner, unit):
                errors.append(f"{unit} did not start")
        except (OSError, MigrationError, subprocess.SubprocessError, ValueError) as exc:
            errors.append(str(exc))
    return errors


def _personal(config: Path) -> bool:
    from . import bridgeconf
    record = config.with_name("existing-hermes.json")
    if record.exists() or record.is_symlink():
        return True
    try:
        doc = bridgeconf.tomllib.loads(config.read_text(encoding="utf-8"))
        return bool(doc.get("hermes", {}).get("coexist_hermes") or doc.get("spaces", {}).get("start"))
    except (OSError, ValueError, AttributeError):
        return True  # can't rule out a personal installation or custom launcher


def _settings(root: Path) -> dict:
    path = root / "space.json"
    if path.is_symlink():
        raise MigrationError("unexpected space settings link")
    try:
        settings = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return {"enabled": False}
    if not isinstance(settings, dict) or not isinstance(settings.get("enabled"), bool):
        raise MigrationError("invalid space settings")
    return settings


ROLLBACK_REFUSED = ("Space rollback refused. The originals may be stale. "
                    "Restoring them could lose new files or bring back deleted data.")


def _migration_leftovers(root: Path) -> bool:
    # Do not mistake a dangling link or a failed stat for a clean undo.
    for path in (root / "rollback", root / "cipher", root / "share", root / "locked.json", root / "open" / MARKER):
        try:
            path.lstat()
        except FileNotFoundError:
            continue
        return True
    return False


def _gated(units: Sequence[str]) -> List[str]:
    return [u for u in units if u != BRIDGE and u not in TIMERS]


def _verify_stopped(runner, units, gated, config, root, settings) -> None:
    """Final read-only checks. The caller must already own the stop."""
    for unit in units:
        if _active(runner, unit, held=True, gated=unit in gated):
            raise MigrationError(f"service still running: {unit}")
    if (_inventory(runner) != units or _personal(config)
            or _settings(root) != settings):
        raise MigrationError("service inventory or space configuration changed")


def _check_volumes(config: Path, runner) -> None:
    """The hosted Podman store can move only while its volumes have no writers.
    Preserve subordinate ownership by refusing layouts a user copy cannot reproduce."""
    from . import bridgeconf
    settings = bridgeconf.tomllib.loads(config.read_text(encoding="utf-8"))
    if not settings.get("cloud"):
        return
    base = home()
    if (Path(settings.get("place_home", base)) != base
            or Path(settings.get("data_dir", "")).expanduser() != base / SPACE.parent):
        raise MigrationError("unexpected hosted storage layout")
    store = base / ".local/share/containers/storage/volumes"
    if store.resolve() != store:
        raise MigrationError("unexpected volume link")
    if shutil.which("podman"):
        def podman(*args):
            result = runner(["podman", *args])
            if result.returncode:
                raise MigrationError("could not check Podman volumes")
            return result.stdout.strip()

        if podman("info", "--format", "{{.Store.VolumePath}}") != str(store):
            raise MigrationError("unexpected Podman volume store")
        # A bind mount can write to data even without a named volume.
        if podman("ps", "-q"):
            raise MigrationError("a container is still running")
    if not store.exists():
        return

    def unreadable(error):
        raise MigrationError("could not inspect the volume store") from error

    for folder, dirs, files in os.walk(store, onerror=unreadable):
        for name in ["", *dirs, *files]:
            meta = (Path(folder) / name).lstat()
            if meta.st_uid != os.getuid() or meta.st_gid not in os.getgroups() + [os.getgid()]:
                raise MigrationError("a volume needs its original container ownership")


def _remove_bridge_sockets(config: Path) -> None:
    """The stopped bridge leaves two Unix sockets behind. Both are recreated
    on start. Never remove a regular file, a link or any other special file."""
    from . import vault_keys
    base = home()
    data = vault_keys.data_dir(config, base)
    for path in (base / ".local/state/bipagents/egress.sock", data / "phone-exit/hub.sock"):
        try:
            if (path.is_relative_to(base) and path.parent.resolve(strict=True) == path.parent
                    and stat.S_ISSOCK(path.lstat().st_mode)):
                path.unlink()
        except FileNotFoundError:
            pass


def _migrate(action: str, runner, say, keys=None, keep_rollback=False, allow_other=False) -> int:
    """Only enable can undo its own switch, while the verified stop still holds."""
    if action != "enable":
        say(ui.sad(ROLLBACK_REFUSED))
        return 1
    from .vault_keys import space_dir
    root = space_dir()
    config = home() / ".config/bipagents/bridge.toml"
    holds, gates, resume = [], [], []
    attempted = completed = False
    errors = []
    try:
        settings = _settings(root)
        if settings["enabled"]:
            raise MigrationError("space already encrypted")
        if settings.get("rollback") is not None or _migration_leftovers(root):
            raise MigrationError("check the previous space migration before retrying")
        units = _inventory(runner)
        gated = _gated(units)
        active = [u for u in units if _active(runner, u)]
        command = bridge_command() + ["space", action, "--config", str(config)]
        for unit in started_units(active):
            command += ["--unit", unit]
        if keep_rollback:
            command.append("--keep-rollback")
        if allow_other:
            command.append("--allow-other")

        # The marker is present *during* the copy. A second, always false
        # condition blocks starts through both the copy and the reopen check.
        for unit in units:
            _add_guard(unit, HOLD, "[Unit]\nConditionPathExists=!/\n", holds)
        write_drop_ins(gated, root, created=gates)
        _manager(runner, "daemon-reload")
        changed = []
        for unit in units:
            running = _active(runner, unit, held=True, gated=unit in gated)
            if running != (unit in active):
                changed.append(unit)
                if not running:
                    resume.append(unit)  # its automatic restart may have hit our hold
        if changed:
            raise MigrationError(f"services changed before stop: {', '.join(changed)}")
        for timers in (True, False):
            group = [u for u in active if (u in TIMERS) == timers]
            if group:
                resume.extend(group)
                _manager(runner, "stop", *group)
        _verify_stopped(runner, units, gated, config, root, settings)
        _check_volumes(config, runner)
        _remove_bridge_sockets(config)

        attempted = True
        result = runner(command, env={**(keys or {}), "BRIDGE_CONFIG": str(config)})
        if result.returncode:
            # Its diagnostic may claim an undo even when the undo itself failed.
            raise MigrationError(f"bridge {action} failed (exit {result.returncode})")
        reply = json.loads(result.stdout)
        if (not isinstance(reply, dict) or reply.get("state") != "on" or not _settings(root)["enabled"]
                or not (root / "open" / MARKER).is_file()):
            raise MigrationError(f"bridge did not confirm {action}")
        completed = True
        if reply.get("cleanup_pending"):
            say(ui.note("Space encrypted. Unencrypted originals still need cleanup."))
    except (MigrationError, OSError, ValueError, subprocess.SubprocessError) as exc:
        errors.append(str(exc))
    finally:
        if holds or gates:
            # Rust's own undo can fail. Don't resume writers on a partial switch.
            uncertain = False
            if attempted and not completed:
                try:
                    after = _settings(root)
                    uncertain = after["enabled"] or after.get("rollback") is not None or _migration_leftovers(root)
                except (MigrationError, OSError, ValueError):
                    uncertain = True
            if uncertain:
                errors.append(f"check space and services before removing {HOLD}, writers left blocked")
            else:
                errors.extend(_release(holds + ([] if completed else gates), runner, resume, units))
    if completed and errors:
        # Keep a durable diagnostic even if the manager cannot start a unit.
        (root / "encryption-services-failed").touch(mode=0o600, exist_ok=True)
    if errors:
        message = f"Space {action} completed, service recovery failed" if completed else f"Space {action} failed"
        say(ui.sad(message + ": " + "; ".join(errors)))
        return 1
    return 0


def encrypt(url: Optional[str], keep_rollback: bool = False, allow_other: bool = False,
            say=print, runner=run) -> int:
    problem = missing_tools()
    if problem:
        say(ui.sad(problem))
        return 1
    if _personal(home() / ".config/bipagents/bridge.toml"):
        say(ui.sad("Cannot verify a managed Hermes home for space encryption."))
        return 1
    keys = key_service(url)
    if not keys["BIPAGENTS_KEYS_URL"] or not keys["BIPAGENTS_KEYS_TOKEN"]:
        say(ui.sad("No key service: give --key-service URL and this place's own key-service token in "
                   "$BIPAGENTS_KEYS_TOKEN (never the backups' token)."))
        return 1
    if _migrate("enable", runner, say, keys, keep_rollback, allow_other):
        return 1
    say(ui.done("Your space is encrypted."))
    if keep_rollback:
        say(ui.note("The unencrypted originals are kept. Rollback is disabled. "
                    "After verification, `bipagents encrypt finish` deletes the originals."))
    return 0


def offered(say=print, expected=None) -> str:
    """Only resume a plain installation when the switch and service guards are gone."""
    from . import migrations, vault_keys
    root = vault_keys.space_dir()
    failed = root / "encryption-failed"
    try:
        if expected is not None:
            token = key_service(None)["BIPAGENTS_KEYS_TOKEN"]
            config = home() / ".config/bipagents/bridge.toml"
            if (not token or hashlib.sha256(token.encode()).hexdigest() != expected
                    or not (vault_keys.data_dir(config) / vault_keys.SEALED).is_file()
                    or not (root / "vault.share").is_file()):
                return "refused"
        with migrations.update_lock(home()):
            if encrypt(None, allow_other=True, say=say) == 0:
                failed.unlink(missing_ok=True)
                return "encrypted"
    except (OSError, ValueError, migrations.NotYet, subprocess.SubprocessError):
        say("Space encryption could not complete.")
    try:
        if _settings(root)["enabled"] and (root / "encryption-services-failed").is_file():
            return "service_failed"
        if (_settings(root)["enabled"] or _migration_leftovers(root)
                or any(units_dir().glob("*.d/" + HOLD))):
            return "incomplete"
        root.mkdir(mode=0o700, parents=True, exist_ok=True)
        failed.touch(mode=0o600, exist_ok=True)
    except (OSError, MigrationError, ValueError):
        return "incomplete"
    say("Space encryption failed. The original files remain available.")
    return "failed"


def main(argv: Optional[List[str]] = None) -> int:
    import argparse
    argv = list(sys.argv[1:] if argv is None else argv)
    if len(argv) == 2 and argv[0] == "--enrolled" and re.fullmatch("[0-9a-f]{64}", argv[1]):
        state = offered(expected=argv[1])
        print(json.dumps({"state": state}))
        return 0 if state == "encrypted" else 1
    if argv and argv[0] in ("status", "unlock", "lock", "rollback", "verify", "finish"):
        action = argv[0]
        if action == "rollback":
            return _migrate(action, run, print)
        result = run(bridge_command() + ["space", action, "--config", str(home() / ".config" / "bipagents" / "bridge.toml")],
                     env={"BRIDGE_CONFIG": str(home() / ".config" / "bipagents" / "bridge.toml")})
        print(result.stdout, end="")
        if result.returncode != 0:
            print(result.stderr, end="", file=sys.stderr)
        return result.returncode
    parser = argparse.ArgumentParser(prog="bipagents encrypt", description="Encrypt this account's space at rest.")
    parser.add_argument("--key-service", help="the key service's address (default: from the offer's setup)")
    parser.add_argument("--yes", action="store_true", help="no question")
    parser.add_argument("--keep-rollback", action="store_true",
                        help="keep unencrypted originals until `bipagents encrypt finish` (rollback disabled)")
    parser.add_argument("--allow-other", action="store_true",
                        help="let the agents' browser containers (other user ids) read the open folder "
                             "(needs user_allow_other in /etc/fuse.conf)")
    args = parser.parse_args(argv)
    print(EXPLAIN)
    if args.keep_rollback:
        print(ui.note("This will retain unencrypted originals. Rollback is disabled."))
    if not args.yes:
        answer = input("\nEncrypt now? [y/N] ").strip().lower()
        if answer not in ("y", "yes", "o", "oui"):
            print("Nothing changed.")
            return 0
    return encrypt(args.key_service, keep_rollback=args.keep_rollback, allow_other=args.allow_other)
