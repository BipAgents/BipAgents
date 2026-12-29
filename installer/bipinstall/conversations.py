"""Managed places only. Run after the verified Rust switch, outside generic restore/import migrations."""
from __future__ import annotations

import argparse
import contextlib
import json
import os
import platform
import re
import subprocess
import time
from pathlib import Path

import httpx

from . import account, app_version, bridgeconf, drain, hermes, migrations, rustbridge

BRIDGE = "bipagents-bridge.service"


class Deferred(migrations.NotYet):
    """The old state is known safe and an update can retry later."""


class _Refused(migrations.NotYet):
    """The bridge command ran but did not complete successfully."""


def _settings(config: Path) -> dict:
    try:
        return bridgeconf.tomllib.loads(config.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise migrations.NotYet("Cannot check the bridge configuration.") from exc


def _managed(home: Path, config: Path, doc: dict) -> bool:
    if (platform.system() != "Linux" or config != home / ".config/bipagents/bridge.toml"
            or doc.get("cloud") is not True):
        return False
    settings = doc.get("hermes", {})
    if not isinstance(settings, dict) or settings.get("coexist_hermes", False) is not False:
        return False
    try:
        record = json.loads(config.with_name("existing-hermes.json").read_text(encoding="utf-8"))
    except FileNotFoundError:
        return True
    except (OSError, ValueError) as exc:
        raise migrations.NotYet("Cannot check who manages Hermes.") from exc
    return isinstance(record, dict) and record.get("preexisting", False) is False


def _command(runner, home: Path, config: Path, action: str) -> str:
    if os.environ.get("BIPAGENTS_LAB_REFONTE") or os.environ.get("BIPAGENTS_RUST_AGENT"):
        raise migrations.NotYet("Remove engine and lab overrides before migrating conversations.")
    cli = rustbridge.cli(home)
    if not cli or cli != rustbridge.program(home)[:-1]:
        raise migrations.NotYet("The bridge of this release is required for conversations.")
    try:
        return runner.run(cli + ["conversations", action, "--config", str(config)], check=True)
    except (OSError, RuntimeError) as exc:
        # CLI failures may carry paths from the account. Never forward their contents.
        failure = _Refused if action == "activate" and isinstance(exc, RuntimeError) else migrations.NotYet
        raise failure(f"Conversation {action} failed. Check the bridge before continuing.") from exc


def _status(runner, home: Path, config: Path) -> dict:
    try:
        doc = json.loads(_command(runner, home, config, "status"))
    except (TypeError, ValueError) as exc:
        raise migrations.NotYet("Cannot read the conversation state.") from exc
    valid = ("inactive", "active", "preparing", "rolling_back", "rolled_back")
    if (not isinstance(doc, dict) or doc.get("state") not in valid
            or type(doc.get("generation")) is not int or doc["generation"] < 0
            or type(doc.get("dirty")) is not bool
            or doc["state"] == "active" and not doc["generation"]
            or doc["state"] != "active" and doc["dirty"]):
        raise migrations.NotYet("Unrecognized conversation state.")
    return doc


def before_engine_rollback(runner, home: Path, config: Path) -> bool:
    """The legacy Python config fallback must never bypass the bridge's refusal."""
    if _settings(config).get("cloud") is True:
        doc = _status(runner, home, config)
        if doc["state"] not in ("inactive", "rolled_back") or doc["dirty"]:
            raise migrations.NotYet("Cannot switch engines. Roll back conversations first, before any write.")
        return doc["state"] == "rolled_back"
    return False


def _system(args):
    return subprocess.run(args, text=True, capture_output=True, env={**os.environ, **account.session_env(os.getuid())},
                          check=False)


def _manager(*args: str) -> str:
    result = _system(["systemctl", "--user", *args, BRIDGE])
    if result.returncode:
        raise OSError(f"systemctl {args[0]} failed ({result.returncode})")
    return result.stdout


def _running() -> bool:
    """is-active's nonzero exit also means a failed bus call: an unambiguous answer, or none."""
    out = _manager("show", "--all", "--property=Id,LoadState,ActiveState,SubState,Job,MainPID,ControlPID,KillMode")
    props = dict(line.split("=", 1) for line in out.splitlines() if "=" in line)
    if (props.get("Id") == BRIDGE and props.get("LoadState") == "loaded" and props.get("Job") in ("", "0")
            and props.get("KillMode") in ("control-group", "mixed")):
        state, pid = (props.get("ActiveState"), props.get("SubState")), props.get("MainPID", "")
        if state == ("inactive", "dead") and pid == props.get("ControlPID") == "0":
            return False
        if state == ("active", "running") and pid.isdigit() and int(pid) > 0:
            return True
    raise OSError("the bridge's service is busy or its state uncertain")


def _wait_for_rust(config: Path) -> None:
    """The switch journal alone cannot prove which service is running after an update."""
    deadline = time.monotonic() + drain.ANSWER_WAIT
    try:
        base, _ = drain.address(config)
    except (OSError, ValueError, TypeError) as exc:
        raise migrations.NotYet("Cannot read the bridge address.") from exc
    with httpx.Client(timeout=3, trust_env=False) as client:
        while True:
            try:
                reply = client.get(f"{base}/health")
                data = reply.json() if reply.status_code == 200 else {}
                if isinstance(data, dict) and data.get("engine") == "rust" and data.get("engine_ready") is True:
                    return
            except (ValueError, httpx.HTTPError):
                pass
            if time.monotonic() >= deadline:
                raise migrations.NotYet("Rust engine readiness not confirmed by the running bridge.")
            time.sleep(1)


def _quiet(config: Path) -> None:
    # A normal update may continue after a timeout. Never do so for a data migration.
    try:
        base, key = drain.address(config)
        seconds = drain.seconds_left()
        with httpx.Client(timeout=seconds + 60, trust_env=False) as client:
            response = client.post(f"{base}/v1/update/drain", headers={"Authorization": f"Bearer {key}"},
                                   json={"seconds": seconds, "what": "bridge"})
            if response.status_code == 200:
                drained = response.json().get("drained")
                if drained is True:
                    return
                if drained is False:
                    raise Deferred("A turn is still running. Try again when idle.")
    except (OSError, ValueError, AttributeError, httpx.HTTPError):
        pass
    raise migrations.NotYet("Cannot confirm that bridge turns have ended. Try again when idle.")


@contextlib.contextmanager
def stopped(config: Path, *, resuming=False):
    """Interrupted migrations cannot serve. Drain a healthy service before its first stop."""
    try:
        if not resuming:
            if not _running():
                raise migrations.NotYet("Start the bridge before changing conversations.")
            try:
                _quiet(config)
            except migrations.NotYet:
                drain.done(config)
                raise
        try:
            _manager("stop")
            if resuming:
                # A failed start may retain the failed state and the start-rate limit after stop.
                _manager("reset-failed")
            if _running():
                raise migrations.NotYet("The bridge is still running.")
            yield
        finally:
            _manager("start")
            if not _running():
                raise migrations.NotYet("Bridge restart not confirmed.")
    except OSError as exc:
        raise migrations.NotYet("Cannot confirm the bridge service state. Check systemd.") from exc


def _change(runner, home: Path, config: Path, action: str) -> dict:
    before = _status(runner, home, config)
    if action == "activate" and before["state"] in ("active", "rolled_back"):
        if before["state"] == "active":
            _wait_for_rust(config)
        return before
    if action == "rollback":
        if before["dirty"]:
            raise migrations.NotYet("Cannot roll back conversations after the first write.")
        if before["state"] in ("rolled_back", "inactive"):
            return before
        if before["state"] not in ("active", "rolling_back"):
            raise migrations.NotYet("Finish the conversation migration before rolling back.")
    elif before["state"] == "rolling_back":
        raise migrations.NotYet("Complete the interrupted rollback with bipagents conversations rollback.")
    resuming = before["state"] in ("preparing", "rolling_back")
    if action == "activate" and not resuming:
        _wait_for_rust(config)
    with stopped(config, resuming=resuming):
        # Even after a successful drain, a last request could have written data.
        if _status(runner, home, config) != before:
            raise migrations.NotYet("Conversation state changed during shutdown. Check status again.")
        _command(runner, home, config, action)
        after = _status(runner, home, config)
        expected = "active" if action == "activate" else "rolled_back"
        if after["state"] != expected or after["dirty"]:
            raise migrations.NotYet(f"Conversation {action} not confirmed.")
    if action == "activate":
        _wait_for_rust(config)
    return after


def activate_if_managed(runner, home: Path, config: Path, *, upgrading=False) -> None:
    if runner.dry or os.environ.get("BIPAGENTS_KEEP_HERMES") == "1":
        return
    doc = _settings(config)
    if not _managed(home, config, doc):
        return
    # app_version, never VERSION: that file is not exported, and a place installs from the public repository
    match = re.fullmatch(r"(\d+)\.(\d+)(?:\.\d+)?", app_version.VERSION)
    if not match:
        raise migrations.NotYet("Unrecognized release version.")
    if tuple(map(int, match.groups())) < (1, 3):
        return
    switch = migrations._read_rust_switch_state(home)
    # A failed switch can leave Hermes serving this wave. Do not mask an
    # incomplete rollback, contradictory journals or an unreadable database.
    phase = switch.get("phase")
    # An offer place can pair on Hermes while the server provisions search.
    # The pending engine migration will run again on the next update.
    if (switch.get("state") == "failed" and phase in ("search", "backup", "verify")
            and (upgrading or (phase == "search" and migrations.is_place(home)))
            and (phase != "verify" or switch.get("rolled_back") is True)
            and doc.get("hermes", {}).get("rust_agent", False) is False
            and migrations.RUST_AGENT not in migrations.done()
            and _status(runner, home, config)["state"] == "inactive"):
        if phase == "search":
            return  # run_steps already reported provisioning of server-wide search
        raise Deferred(f"Rust switch failed during {phase}. Keeping Hermes until a later update.")
    if switch.get("state") == "rolled_back" and not doc.get("hermes", {}).get("rust_agent"):
        return
    if (doc.get("hermes", {}).get("rust_agent") is not True or switch.get("state") != "ok"
            or switch.get("rolled_back") or migrations.RUST_AGENT not in migrations.done()):
        raise migrations.NotYet("The Rust engine switch must be verified first.")
    try:
        _change(runner, home, config, "activate")
    except _Refused as exc:
        # A profile outside the supported layout can block preflight. Only
        # defer a refused activation if the old timeline is still usable.
        if not upgrading or _status(runner, home, config)["state"] != "inactive":
            raise
        _wait_for_rust(config)
        raise Deferred("The bridge refused activation. The previous timeline is still active.") from exc


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="bipagents conversations")
    parser.add_argument("action", choices=("status", "rollback"))
    parser.add_argument("--hermes", action="store_true", help="also restore the Hermes engine")
    args = parser.parse_args(argv)
    if args.hermes and args.action != "rollback":
        parser.error("--hermes requires rollback")
    home = Path.home()
    config = home / ".config/bipagents/bridge.toml"
    runner = hermes.Runner()
    try:
        with migrations.update_lock(home):
            if not _managed(home, config, _settings(config)):
                raise migrations.NotYet("Only available on managed cloud places.")
            if args.action == "status":
                print(json.dumps(_status(runner, home, config)))
            else:
                result = _change(runner, home, config, "rollback")
                print(json.dumps(result))
                if args.hermes:
                    engine = migrations._read_rust_switch_state(home)
                    if _settings(config).get("hermes", {}).get("rust_agent") is True:
                        _wait_for_rust(config)
                    elif engine.get("state") == "rolled_back":
                        return 0
                    elif engine.get("state") != "rolling_back":
                        raise migrations.NotYet("The Rust engine is not enabled.")
                    print(migrations.rollback_rust_agent(runner, home))
                    if (migrations._read_rust_switch_state(home).get("state") != "rolled_back"
                            or _settings(config).get("hermes", {}).get("rust_agent")):
                        raise migrations.NotYet("Hermes rollback not confirmed.")
    except migrations.NotYet as exc:
        print(str(exc))
        return 1
    return 0
