"""`bipagents encrypt`: this account's space encrypted at rest (internal/space-encryption.md, private, bridge-rs/src/space.rs).

Everything personal (Hermes' home, the bridge's config and data, the backup key, the browsers' profiles) moves into
one gocryptfs folder whose key is two shares: one on this server, the other at Kerfy's key service (keys-rs/, at
another provider). After a reboot the bridge fetches it and opens the folder by itself; the agents' services wait for
it (a drop-in each: `ConditionPathExists` on the open folder's marker) and the bridge starts them once it is open.

    bipagents encrypt [--yes] [--keep-rollback] [--allow-other]     encrypt now (the agents stop for a minute or so)
    bipagents encrypt status | unlock | lock | rollback | finish    the bridge's `space` command

The key service: --key-service URL (or $BIPAGENTS_KEYS_URL) and this place's own key-service token
($BIPAGENTS_KEYS_TOKEN, else keys.json's); a server of the offer has both from its setup (keys.json: the address,
the token and the guichet's grant). Never the backups' token (backup.json): the key service's token stays in clear
beside the encrypted folder, so it must open nothing else at the guichet (audit 2026-10-27, 17). Off unless run: the offer turns it on per place by putting « keys »
in the place's setup (cloud.py), a self-hosted install only by running this."""
from __future__ import annotations

import json
import os
import re
import shutil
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
TIMERS = ("bipagents-backup.timer", "bipagents-refresh-browser.timer", "bipagents-update.timer")
HOLD = "99-bipagents-space-migration.conf"
# Among them, those running all the time: started by the bridge once the folder is open (the others are timers' or
# started when needed).
STARTED = ("hermes-gateway", "bipagents-hermes", "bipagents-space-")

EXPLAIN = """Your space will be encrypted on this server's disk.

  What changes: everything personal (your agents' memories, conversations, files, the bridge's data and keys)
  goes into an encrypted folder. Its key is in two halves: one on this server, the other at Kerfy Studio's key
  service, at another provider. A copy of this disk (a snapshot, a disk taken out) can't be read.
  After a reboot, the bridge fetches the other half and opens your space by itself: nothing for you to do.

  What it does not protect against: Kerfy Studio (which runs the key service), someone reading the running
  server's memory, or a server's host that boots it with its own code (each opening is logged at the key service).

  Your agents stop for a minute or so while it is done. Free disk needed: about as much as your data."""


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
        saved = json.loads((base / KEYS).read_text(encoding="utf-8"))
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


def _inventory(runner, *, encrypted: bool) -> List[str]:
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
        if name == MOUNTER:
            if not encrypted or _manager(runner, "show", "--property=Transient", name).strip() != "Transient=yes":
                raise MigrationError(f"unexpected mount service: {name}")
            continue
        if name in TIMERS or any(fnmatchcase(name, pattern) for pattern in GATED):
            found.add(name)
    for name in found:
        if (not re.fullmatch(r"[a-zA-Z0-9_.-]+", name)
                or name.startswith("hermes-gateway") and name != "hermes-gateway.service"
                or name.startswith("bipagents-backup") and name not in (
                    "bipagents-backup.service", "bipagents-backup-check.service", "bipagents-backup.timer")):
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


def _originals(root: Path) -> set:
    """Rollback renames whole entries from these two directories. A failed
    rollback may already have moved some of them, even with enabled still true."""
    kept = root / "rollback"
    if kept.is_symlink() or (kept / "data").is_symlink():
        raise MigrationError("unsafe rollback directory")
    entries = set(kept.iterdir())
    if kept / "data" in entries:
        entries.update((kept / "data").iterdir())
    return entries


def _migrate(action: str, runner, say, keys=None, keep_rollback=False, allow_other=False) -> int:
    """Run enable or rollback under a verified stop, preserving the initial active set."""
    from .vault_keys import space_dir
    root = space_dir()
    config = home() / ".config/bipagents/bridge.toml"
    enable = action == "enable"
    holds, gates, resume = [], [], []
    attempted = completed = False
    errors = []
    try:
        settings = _settings(root)
        if settings["enabled"] == enable:
            raise MigrationError(f"space already {'encrypted' if enable else 'unencrypted'}")
        kept = root / "rollback"
        if enable:
            if kept.exists() or (root / "cipher").exists():
                raise MigrationError("check the previous space migration before retrying")
        else:
            if settings.get("rollback") != str(kept):
                raise MigrationError("no managed rollback available")
            originals = _originals(root)
        units = _inventory(runner, encrypted=not enable)
        gated = [u for u in units if u != BRIDGE and u not in TIMERS]
        if not enable and (not isinstance(settings.get("units"), list)
                           or any(u not in started_units(gated) for u in settings["units"])):
            raise MigrationError("unknown service in saved space settings")
        active = [u for u in units if _active(runner, u)]
        command = bridge_command() + ["space", action, "--config", str(config)]
        if enable:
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
        if enable:
            write_drop_ins(gated, root, created=gates)
        else:
            for unit in gated:
                path = units_dir() / f"{unit}.d" / DROP_IN
                if path.parent.is_symlink() or path.is_symlink():
                    raise MigrationError(f"unsafe service gate: {path}")
                if path.is_file() and path.read_text() == drop_in(root):
                    gates.append(path)
        _manager(runner, "daemon-reload")
        changed = []
        for unit in units:
            running = _active(runner, unit, held=True, gated=enable and unit in gated)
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
        for unit in units:
            if _active(runner, unit, held=True, gated=enable and unit in gated):
                raise MigrationError(f"service still running: {unit}")
        if (_inventory(runner, encrypted=not enable) != units or _personal(config)
                or _settings(root) != settings):
            raise MigrationError("service inventory or space configuration changed")

        attempted = True
        result = runner(command, env={**(keys or {}), "BRIDGE_CONFIG": str(config)})
        if result.returncode:
            # Its diagnostic may claim an undo even when the undo itself failed.
            raise MigrationError(f"bridge {action} failed (exit {result.returncode})")
        expected = "on" if enable else "off"
        reply = json.loads(result.stdout)
        if (not isinstance(reply, dict) or reply.get("state") != expected or _settings(root)["enabled"] != enable
                or (enable and not (root / "open" / MARKER).is_file())):
            raise MigrationError(f"bridge did not confirm {action}")
        completed = True
    except (MigrationError, OSError, ValueError, subprocess.SubprocessError) as exc:
        errors.append(str(exc))
    finally:
        if holds or (enable and gates):
            # Rust's own undo can fail. Don't resume writers on a partial switch.
            uncertain = False
            if attempted and not completed:
                try:
                    uncertain = (_settings(root)["enabled"] == enable or
                                 (kept.exists() if enable else _originals(root) != originals))
                except (MigrationError, OSError, ValueError):
                    uncertain = True
            if uncertain:
                errors.append(f"check space and services before removing {HOLD}, writers left blocked")
            else:
                # Undo only gates we created, or remove verified gates on rollback success.
                remove = gates if (enable and not completed) or (not enable and completed) else []
                errors.extend(_release(holds + remove, runner, resume, units))
    if errors:
        message = f"Space {action} completed, service recovery failed" if completed else f"Space {action} failed"
        say(ui.sad(message + ": " + "; ".join(errors)))
        return 1
    if not enable:
        say(result.stdout.strip())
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
        say(ui.note("The unencrypted copy is kept: `bipagents encrypt finish` deletes it, "
                    "`bipagents encrypt rollback` puts it back."))
    return 0


def main(argv: Optional[List[str]] = None) -> int:
    import argparse
    argv = list(sys.argv[1:] if argv is None else argv)
    if argv and argv[0] in ("status", "unlock", "lock", "rollback", "finish"):
        action = argv[0]
        if action == "rollback":
            if _personal(home() / ".config/bipagents/bridge.toml"):
                print(ui.sad("Cannot verify a managed Hermes home for space rollback."))
                return 1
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
                        help="keep the unencrypted copy until `bipagents encrypt finish`")
    parser.add_argument("--allow-other", action="store_true",
                        help="let the agents' browser containers (other user ids) read the open folder "
                             "(needs user_allow_other in /etc/fuse.conf)")
    args = parser.parse_args(argv)
    print(EXPLAIN)
    if not args.yes:
        answer = input("\nEncrypt now? [y/N] ").strip().lower()
        if answer not in ("y", "yes", "o", "oui"):
            print("Nothing changed.")
            return 0
    return encrypt(args.key_service, keep_rollback=args.keep_rollback, allow_other=args.allow_other)
