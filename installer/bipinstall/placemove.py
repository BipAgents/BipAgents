"""A planned move of a place of the offer to another server, the place's side (decided 2026-10-26).

The servers' seat agents run the move as root (installer/cloud/place-move.py): the source copies the place to the
target with rsync over a one-time SSH channel while its agents work, drains it in a quiet moment (the bridge:
bridge-rs/src/place_move.rs), stops it, sends the last changes and the target starts it with the same keys. What
only the place itself knows is done here, as its account:

    bipinstall move-out plan      (source) what to copy: moving.py's roots and rsync filter rules that leave out what
                                  backups and exports leave out (Hermes' code, caches, runtimes); the manifest the
                                  target needs to adjust the settings, in the stage folder
    bipinstall move-out stop      (source) its services stopped and kept from starting (`bipagents resume` undoes it),
                                  its sandboxes stopped, the agents' own podman volumes exported into the stage
    bipinstall move-in prepare    (target, a fresh place) what it keeps of its own (door, ports, backup token) noted,
                                  its services stopped while the person's files come over it
    bipinstall move-in finish     (target) the settings moved to this place (as a restore does: backup.settle), the
                                  volumes imported, the migrations run, the services started again

A fresh place whose vault's keys were sealed and a person's files in today's layout: its own key service kept
aside in `prepare`, its sealing undone and done again once over the person's stores in `finish` (vault_keys.py), as a
restore does. Each prints one line of JSON (the seat agent reads it). Unlike a restore after an outage, nothing needs the person's
phone: the files come from the living place, the backup key with them.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Dict, List, Optional

from . import moving, vault_keys

STAGE = Path(".local") / "state" / "bipagents" / "move-stage"        # the source's manifest and volumes
MOVE_IN = Path(".local") / "state" / "bipagents" / "move-in"         # the target's notes and the stage's copy
CONFIG = Path(".config") / "bipagents" / "bridge.toml"
KEPT_SERVICE = "keyservice.json"   # in MOVE_IN: a sealed fresh place's key service, while the person's files come
# Copied, unlike in backups: a stopped place's SQLite write-ahead logs hold its last writes.
KEEP_SIDECARS = True


def home() -> Path:
    return Path(os.environ.get("HOME") or Path.home())


def _write(path: Path, data: Dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as fh:
        json.dump(data, fh)
    os.replace(tmp, path)


def sandbox_rules(hermes_home: Path, at: str) -> List[str]:
    """Of each agent's `sandboxes`, its own /root and /workspace go (moving._sandbox_content). Exclusions only, as
    the seat agent wants: what is not theirs is named as it is now, so what comes after is copied, never left behind.
    Links go too, as links, and a hard-linked file with its content."""
    found = [f"- {at}{where}sandboxes/docker/*/home/{name}" for where in ("", "profiles/*/")
             for name in moving.SANDBOX_HOME_SKIP]
    for profile, home in [("default", hermes_home)] + [(p.name, p) for p in sorted(hermes_home.glob("profiles/*"))]:
        box = home / "sandboxes"
        others = [p for p in box.glob("*") if p.name != "docker"]
        others += [p for p in box.glob("docker/*") if not moving.own_task(p.name, profile)]
        others += [p for p in box.glob("docker/*/*") if p.name not in moving.SANDBOX_KEPT]
        found += [f"- {at}" + re.sub(r"([*?[])", r"\\\1", p.relative_to(hermes_home).as_posix()) for p in sorted(others)]
    return found


def rules(inv: moving.Inventory, root: Path) -> List[str]:
    """rsync filter rules for one root, the same choices as `Inventory.skipped` (backups, exports) but for the
    SQLite sidecars: `-wal` and `-journal` go (the last copy is made with the place stopped), `-shm` doesn't."""
    found = [f"- {name}" for name in sorted(moving.RUNTIME_FILES)] + ["- *.sock", "- *-shm"]
    found.append("- bridge.toml.*")   # the config's lock and copies (bridgeconf): each server keeps its own
    if not KEEP_SIDECARS:
        found += ["- *-wal", "- *-journal"]

    def prefix(inner: Path) -> Optional[str]:
        parts = moving._relative(inner, root)
        if parts is None:
            return None
        return "/" + "/".join(parts) + "/" if parts else "/"

    for hermes_home in inv.hermes_homes():
        at = prefix(hermes_home)
        if at is None:
            continue
        found += [f"- {at}{name}" for name in sorted(moving.HERMES_SKIP_ROOT - {"sandboxes"})]
        found += [f"- {at}profiles/*/{name}" for name in sorted(moving.HERMES_SKIP_PROFILE - {"sandboxes"})]
        found += sandbox_rules(hermes_home, at)
        # what a cut-off swap of the bridge left beside an agent's vault (its Hermes key in it): never, on any place
        found += [f"- {at}{where}{prefix_}*" for where in ("", "profiles/*/") for prefix_ in moving.HERMES_SET_ASIDE]
        if inv.vault_in_memory():
            # the agents' Hermes vaults: links into memory (or copies not erased yet), rebuilt by the bridge over there
            found += [f"- {at}{moving.HERMES_VAULT}", f"- {at}profiles/*/{moving.HERMES_VAULT}"]
    at = prefix(inv.data_dir)
    if at is not None:
        found += [f"- {at}{name}" for name in sorted(moving.DATA_SKIP)]
    # This server's own bridge binaries (rustbridge.py), in the data folder of a place of the offer: the target keeps
    # its own (the first real move of 2026-10-26 replaced them with the source's, and the target's bridge didn't start).
    from .rustbridge import BINARIES
    at = prefix(inv.home / BINARIES)
    if at is not None:
        found.append(f"- {at.rstrip('/')}")
    at = prefix(inv.browsers_root)
    if at is not None:
        for name in sorted(moving.CHROME_SKIP):
            found += [f"- {at}*/profile/{name}", f"- {at}*/profile/**/{name}"]
    return found


def plan(base: Optional[Path] = None) -> Dict:
    """What the source's seat agent copies, and the manifest (in the stage, copied last)."""
    base = base or home()
    inv = moving.read_inventory(base / CONFIG, base)
    stage = base / STAGE
    stage.mkdir(parents=True, exist_ok=True)
    from types import SimpleNamespace
    from . import volumes
    machine = SimpleNamespace(system="linux" if os.uname().sysname == "Linux" else "macos", tailscale=None,
                              tailnet_name=None)
    info = moving.manifest(inv, machine)
    info["stage"] = str(stage)
    info["volumes"] = volumes.kept(inv.data_dir)
    _write(stage / "manifest.json", info)
    roots = inv.roots()
    return {"home": str(base), "stage": str(stage),
            "roots": {name: str(path) for name, path in roots.items()},
            "dirs": {name: path.is_dir() for name, path in roots.items()},
            "rules": {name: rules(inv, path) for name, path in roots.items() if path.is_dir()},
            "volumes": info["volumes"], "bridge": {"port": inv.toml.get("port", 8643),
                                                   "host": inv.toml.get("host", "127.0.0.1")}}


GRACE = 8   # seconds a service gets to stop during the switch (the bridge's own shutdown was seen hanging 90 s)


def quick_stop(runner, units: List[str], grace: float = GRACE, sleep=None) -> List[str]:
    """The services stopped without waiting systemd's 90 s for one that hangs on its way out: asked to stop, then
    killed after `grace` seconds (their state is already written: the bridge drained, the gateways idle). Returns the
    units killed."""
    import time
    sleep = sleep or time.sleep
    if not units or runner.dry:
        return []
    for unit in units:
        runner.run(["systemctl", "--user", "stop", "--no-block", unit], check=False)
    waited = 0.0
    while waited < grace:
        active = [u for u in units if runner.run(["systemctl", "--user", "is-active", u], check=False).strip()
                  in ("active", "deactivating", "activating")]
        if not active:
            return []
        sleep(0.5)
        waited += 0.5
    for unit in active:
        runner.run(["systemctl", "--user", "kill", "--signal=SIGKILL", unit], check=False)
    return active


def stop(runner, base: Optional[Path] = None) -> Dict:
    """The source stopped for the last copy: its services (noted for `bipagents resume`), its sandboxes, then the
    agents' own volumes exported into the stage."""
    base = base or home()
    found = moving.services(base, "linux" if os.uname().sysname == "Linux" else "macos")
    quick_stop(runner, [name for how, name in found if how == "systemd"])
    moving.stop(runner, found, base)
    from . import volumes
    tool = volumes.podman()
    if tool:
        runner.run([tool, "stop", "--all", "--time", "5"], check=False)
    inv = moving.read_inventory(base / CONFIG, base)
    names = volumes.kept(inv.data_dir)
    exported = volumes.export_all(names, base / STAGE / "volumes", tool) if names else []
    return {"stopped": [name for _, name in found], "volumes": [p.name for p in exported]}


def prepare(runner, base: Optional[Path] = None) -> Dict:
    """The target, a fresh place: what it keeps of its own, then its services stopped (they come back in `finish`)."""
    from . import backup
    base = base or home()
    notes = base / MOVE_IN / "fresh.json"
    if notes.exists():   # asked again (the source tried again): the first notes are the fresh place's
        return {"prepared": True, "again": True}
    fresh = backup.fresh_state(base)
    found = moving.services(base, "linux" if os.uname().sysname == "Linux" else "macos")
    fresh["services"] = [list(item) for item in found]
    # Its vault's keys sealed (vault_keys.py): its key service kept aside, which the copy (rsync --delete) takes away,
    # to seal the person's stores again with it if they come in today's layout.
    data = moving.read_inventory(base / CONFIG, base).data_dir
    fresh["vault_sealed"] = vault_keys.sealed(data)
    service = vault_keys.space_dir(base) / vault_keys.SPACE_FILES[1]
    if fresh["vault_sealed"] and service.is_file() and not service.is_symlink():
        _write(base / MOVE_IN / KEPT_SERVICE, json.loads(service.read_text(encoding="utf-8")))
    _write(notes, fresh)
    moving.stop(runner, found, base)
    return {"prepared": True, "ports": fresh["ports"]}


def _vault_layout(base: Path, fresh: Dict) -> bool:
    """The source's layout of the vault's keys wins, as in a restore (backup.vault_layout); a fresh place that was
    sealed gets its key service back first (the copy took it away). True: seal again once."""
    from . import backup
    kept = base / MOVE_IN / KEPT_SERVICE
    try:
        data = moving.read_inventory(base / CONFIG, base).data_dir
        space = vault_keys.space_dir(base)
        service = space / vault_keys.SPACE_FILES[1]
        if fresh.get("vault_sealed") and not vault_keys.sealed(data) and kept.is_file() and not service.exists():
            space.mkdir(parents=True, exist_ok=True)
            os.chmod(space, 0o700)
            _write(service, json.loads(kept.read_text(encoding="utf-8")))
        return backup.vault_layout(data, data, bool(fresh.get("vault_sealed")), base)
    finally:
        kept.unlink(missing_ok=True)


def finish(runner, base: Optional[Path] = None, repo: Optional[Path] = None, address: Optional[str] = None) -> Dict:
    """The target, once the person's files are here: settings moved to this place, volumes in podman, migrations,
    services started (the bridge last: it comes back with the person's keys and certificate)."""
    from . import backup, migrations
    base = base or home()
    repo = repo or moving.REPO
    folder = base / MOVE_IN
    fresh = json.loads((folder / "fresh.json").read_text(encoding="utf-8"))
    info = json.loads((folder / "stage" / "manifest.json").read_text(encoding="utf-8"))
    backup.settle(info, base, repo, address, fresh)
    reseal = _vault_layout(base, fresh)
    config = base / ".config" / "bipagents"
    for name in (moving.MOVED, "existing-hermes.json", "setup.json", "restoring.json"):
        (config / name).unlink(missing_ok=True)   # the source's notes of its own stop; claimed: no pairing secret
    staged = base / moving.VOLUMES_STAGE
    exported = folder / "stage" / "volumes"
    filled: List[str] = []
    if exported.is_dir() and any(exported.iterdir()):
        staged.mkdir(parents=True, exist_ok=True)
        for tar in exported.iterdir():
            os.replace(tar, staged / tar.name)
        filled = moving.import_volumes(base)
    for line in migrations.run(runner):
        runner.log.append(line)
    if reseal:   # the person's stores in today's layout over a sealed fresh place: sealed again, once
        vault_keys.enable(None, say=runner.log.append, base=base)
    from .family import bridge_restart
    # What `prepare` stopped starts again, the way `bipagents resume` does (gateways, then the bridge).
    (config / moving.MOVED).write_text(json.dumps({"stopped": fresh.get("services", [])}), encoding="utf-8")
    started = moving.resume(runner, base)
    runner.run(bridge_restart(base), check=False)
    if info.get("browsers"):
        from .rustbridge import cli
        runner.run(cli(base, repo) + ["browser", "add", "--all", "--config", str(config / "bridge.toml")],
                   cwd=repo / "bridge", check=False)
    return {"finished": True, "volumes": filled, "started": started}


def relay(step, expected, move_id, snapshot=None):
    """Run only as the place. The only wire payload is the Restic key.
    No configuration or other path can be requested by the sender."""
    from . import backup, cloud, hermes, migrations
    base = home()
    if not re.fullmatch(r"backup-[a-z0-9-]{1,56}", move_id):
        raise ValueError("invalid move")
    with migrations.update_lock(base):
        settings = backup.settings(base)
        token = settings.get("token")
        if not token or hashlib.sha256(token.encode()).hexdigest() != expected:
            raise ValueError("the installation changed")
        if step == "send":
            if not backup.claimed(base):
                raise ValueError("unclaimed source")
            backup._check_staging(base, backup.STAGE)
            key = settings.get("password", "")
            if not re.fullmatch(r"[a-zA-Z0-9_-]{43}", key):
                raise ValueError("invalid backup settings")
            return {"password": key}
        mount = backup._check_staging(base, backup.RESTORE_TMP)
        if mount is None:
            raise ValueError("protected destination required")
        path = mount / "state" / (".relay-" + move_id)
        if step == "receive":
            key = sys.stdin.read(45)
            if backup.claimed(base) or not re.fullmatch(r"[a-zA-Z0-9_-]{43}", key):
                raise ValueError("invalid relay or destination")
            try:
                fd = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
            except FileExistsError:
                if path.is_symlink() or path.read_text() != key:
                    raise ValueError("different relay already staged") from None
            else:
                with os.fdopen(fd, "w") as stream:
                    stream.write(key)
                    stream.flush()
                    os.fsync(stream.fileno())
            return {"received": True}
        if step != "restore" or not re.fullmatch(r"[0-9a-f]{64}", snapshot or "") or path.is_symlink():
            raise ValueError("invalid protected restore")
        receipt = path.with_suffix(".done")
        identity = {"move": move_id, "backup": expected, "snapshot": snapshot}
        if receipt.is_symlink():
            raise ValueError("invalid restore receipt")
        if receipt.exists():
            if backup.read_json(receipt) != identity:
                raise ValueError("different restore already completed")
            if path.exists():  # interrupted after commit, before final cleanup
                backup.finish_restore(base, hermes.Runner())
                path.unlink()
            return {"restored": True}
        if backup.claimed(base):
            raise ValueError("destination already in use")
        key = path.read_text()
        if not re.fullmatch(r"[a-zA-Z0-9_-]{43}", key):
            raise ValueError("invalid relay")
        backup.write_private(base / backup.MARKER, {"move": move_id})
        backup.restore(key, hermes.Runner(), address=cloud.public_address(), pinned=snapshot,
                       on_restored=lambda: backup.write_private(receipt, identity))
        path.unlink(missing_ok=True)
        return {"restored": True}


def final_backup(expected: str) -> Dict:
    """Hold all writers across reboots. Only a complete snapshot permits takeover."""
    from . import backup, migrations, space
    base = home()
    with migrations.update_lock(base):
        token = backup.settings(base).get("token")
        if not token or hashlib.sha256(token.encode()).hexdigest() != expected or not backup.claimed(base):
            raise ValueError("the place changed")
        mounted = backup._check_staging(base, backup.STAGE) is not None
        units = space._inventory(space.run, mounted=mounted)
        active = [u for u in units if space._active(space.run, u)]
        holds = []
        try:
            for unit in units:
                space._add_guard(unit, space.HOLD, "[Unit]\nConditionPathExists=!/\n", holds)
            space._manager(space.run, "daemon-reload")
            if active:
                space._manager(space.run, "stop", *active)

            def stopped():
                if (space._inventory(space.run, mounted=mounted) != units
                        or any(space._active(space.run, u, held=True) for u in units)):
                    raise ValueError("a service is still running")
                from . import volumes
                tool = volumes.podman()
                if tool:
                    result = space.run([tool, "ps", "-q"])
                    if result.returncode or result.stdout.strip():
                        raise ValueError("cannot confirm containers stopped")

            stopped()
            with backup.one_at_a_time(base, 1800) as (busy, lock_fd):
                if busy == "this place":
                    raise ValueError("a backup is still running")
                saved = backup._backup(base, None, lock_fd, None, complete=True)
                if (not re.fullmatch("[0-9a-f]{64}", saved.get("snapshot") or "")
                        or saved.get("skipped") or saved.get("last_error")):
                    raise ValueError("incomplete backup")
            stopped()
        except Exception:
            errors = space._release(holds, space.run, active, units)
            if errors:
                raise ValueError("backup failed and services need attention") from None
            raise
    return {"backed_up": True, "snapshot": saved["snapshot"], "bytes": saved.get("backed_bytes")}


def main(argv: List[str]) -> int:
    import argparse
    from . import hermes
    parser = argparse.ArgumentParser(prog="bipinstall move-out|move-in", description="A planned move of this place "
                                     "to another server (run by the servers' seat agents)")
    parser.add_argument("side", choices=["move-out", "move-in"])
    parser.add_argument("step", choices=["plan", "stop", "prepare", "finish", "backup", "send", "receive", "restore"])
    parser.add_argument("expected", nargs="?")
    parser.add_argument("move_id", nargs="?")
    parser.add_argument("snapshot", nargs="?")
    args = parser.parse_args(argv)
    runner = hermes.Runner()
    try:
        if (args.side, args.step) in {("move-out", "send"), ("move-in", "receive"), ("move-in", "restore")}:
            try:
                out = relay(args.step, args.expected, args.move_id, args.snapshot)
            except Exception:
                print(json.dumps({"error": "protected relay failed"}), flush=True)
                return 1
        elif args.side == "move-out" and args.step == "backup":
            out = final_backup(args.expected)
        elif args.side == "move-out" and args.step == "plan":
            out = plan()
        elif args.side == "move-out" and args.step == "stop":
            out = stop(runner)
        elif args.side == "move-in" and args.step == "prepare":
            out = prepare(runner)
        elif args.side == "move-in" and args.step == "finish":
            from . import cloud
            out = finish(runner, address=cloud.public_address())
        else:
            parser.error(f"{args.side} has no step {args.step}")
            return 2
    except (OSError, ValueError, KeyError) as exc:
        print(json.dumps({"error": f"{type(exc).__name__}: {exc}"}), flush=True)
        return 1
    print(json.dumps(out), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
