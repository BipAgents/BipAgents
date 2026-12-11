"""Settings an install made before a change gets when it updates (`bipinstall update`): what a fresh install now
sets itself. Each one is applied once (`~/.local/share/bipagents/migrations.json` keeps the ids done) and can run
again without harm. A Hermes the person had before BipAgents (existing.py) keeps its settings: the update says what
we would change, the person decides.
"""
from __future__ import annotations

import json
import os
import re
import time
from pathlib import Path
from typing import Callable, List, Optional, Tuple

from . import bridgeconf, hermes

STATE = Path.home() / ".local" / "share" / "bipagents" / "migrations.json"
REPO = Path(__file__).resolve().parents[2]


class NotYet(Exception):
    """A migration that couldn't be applied this time (safe to show): not marked done, tried at the next update."""


def is_place(home: Path) -> bool:
    """A place of the all-included offer (its account is the person's alone: its caches are ours to empty)."""
    return (home / ".config" / "bipagents" / "setup.json").is_file()


GATEWAY_UNITS = ("hermes-gateway.service", "bipagents-hermes.service")
SANDBOXES_DROPIN = "60-bipagents-sandboxes.conf"
SANDBOXES_TEXT = """# BipAgents (installer/bipinstall/migrations.py): the agents' sandboxes this gateway started die with it (their
# fuse-overlayfs mounts live in its cgroup) and Hermes would keep the dead containers: every terminal and file tool then
# fails (« transport endpoint is not connected », bench of 2026-10-31). Removed before it starts; Hermes makes them
# again at their next use (the agents' files are in their volumes, kept).
[Service]
ExecStartPre=-/bin/sh -c 'podman ps -a --format "{{.Names}}" | grep "^hermes-" | xargs -r podman rm -f >/dev/null 2>&1; exit 0'
"""


def sandboxes_at_gateway_start(runner: hermes.Runner, home: Path) -> str:
    """The gateway removes the agents' dead sandboxes before it starts (2026-10-31): a drop-in for each name its unit
    may have (written even before the unit exists: systemd reads it when it does). Linux only."""
    import sys
    if sys.platform == "darwin":
        return "macOS: the gateway's sandboxes left as they are"
    units = home / ".config" / "systemd" / "user"
    for unit in GATEWAY_UNITS:
        path = units / (unit + ".d") / SANDBOXES_DROPIN
        runner.log.append(f"write {path}")
        if not runner.dry:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(SANDBOXES_TEXT, encoding="utf-8")
    runner.run(["systemctl", "--user", "daemon-reload"], check=False)
    return "the gateway removes the agents' dead sandboxes before it starts (from its next start)"


INSTALLS_OFF_DROPIN = "70-bipagents-hermes-installs-off.conf"
INSTALLS_OFF_TEXT = """# BipAgents (installer/bipinstall/migrations.py): Hermes fetches and installs nothing by itself (its live catalog's
# default plugins, packages on demand), from the gateway's very first start (10/12).
[Service]
Environment=HERMES_DISABLE_LAZY_INSTALLS=1
"""


def installs_off_at_gateway(runner: hermes.Runner, home: Path) -> str:
    """Hermes' gateway starts with its installs off (hermes.py LAZY_OFF): a drop-in for each name its unit may have,
    as sandboxes_at_gateway_start. Before the move to Hermes 0.23.6, whose first start read its live plugin catalog and
    built the place a Python environment of its own for `hermes-mobile-app-connector` (1.2.1's battery, 9/12)."""
    import sys
    if sys.platform == "darwin":
        return "macOS: our own gateway service carries it (stack.py hermes_service)"
    units = home / ".config" / "systemd" / "user"
    for unit in GATEWAY_UNITS:
        path = units / (unit + ".d") / INSTALLS_OFF_DROPIN
        runner.log.append(f"write {path}")
        if not runner.dry:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(INSTALLS_OFF_TEXT, encoding="utf-8")
    runner.run(["systemctl", "--user", "daemon-reload"], check=False)
    return "Hermes' gateway installs nothing by itself (from its next start)"


def push_relay_service(runner: hermes.Runner, home: Path) -> str:
    """The relay between bridges retired (2026-11-04): an install that sent its notifications through another
    person's bridge (`[push] relay_url`, `relay_key`: Chi through Alex's) sends them through the publisher's relay
    (`[push] service_url`), and a bridge that relayed for others loses its `[relay]` table (its `relay-clients` file
    goes). Waits (NotYet) while this version doesn't know the relay's address."""
    from .family import bridge_restart
    from .stack import PUSH_SERVICE_URL
    config = home / ".config" / "bipagents" / "bridge.toml"
    if not config.is_file():
        return "no bridge here"
    text = config.read_text(encoding="utf-8")
    member = re.search(r"^\s*relay_(url|key)\s*=", text, re.M)
    serving = re.search(r"^\[relay(\.clients)?\]\s*$", text, re.M)
    if not member and not serving:
        return "no relay between bridges here"
    if member and not PUSH_SERVICE_URL:
        raise NotYet("the publisher's push relay has no address in this version yet: notifications still go through "
                     "the other bridge")

    def changed(text: str) -> str:
        kept, skipping = [], False
        for line in text.splitlines():
            header = line.strip()
            if header.startswith("[") and header.endswith("]"):
                skipping = header in ("[relay]", "[relay.clients]")
            if skipping or re.match(r"\s*relay_(url|key)(_file)?\s*=", line):
                continue
            kept.append(line)
        out = "\n".join(kept).rstrip("\n") + "\n"
        if member and not re.search(r"^\s*service_url\s*=", out, re.M):
            line = f'service_url = "{PUSH_SERVICE_URL}"'
            out = (re.sub(r"^\[push\]\s*$", f"[push]\n{line}", out, count=1, flags=re.M)
                   if re.search(r"^\[push\]\s*$", out, re.M) else out + f"\n[push]\n{line}\n")
        return out
    runner.log.append(f"write {config}")
    if not runner.dry:
        bridgeconf.update(config, changed)
        (config.parent / "relay-clients").unlink(missing_ok=True)
        from . import drain
        drain.until_quiet(config, "bridge")   # the turns going on end first (drain.py)
    runner.run(bridge_restart(home), check=False)
    return ("notifications now go through the publisher's push relay" if member
            else "this bridge no longer relays other installs' notifications") + " (bridge restarted)"


def push_service_everywhere(runner: hermes.Runner, home: Path) -> str:
    """Every install sends its notifications through the publisher's relay (`[push] service_url`), not only the ones
    that relayed through another bridge (2026-11-12: the offer's places and the installs made before 2026-11-04 18:31,
    when PUSH_SERVICE_URL was still empty, had none; their bridge answered `push_relay: false`, the phones registered
    a token it could never send to, and no notification ever left). An install with an Apple key of its own gets it
    too (Alex 2026-11-12: every install through the relay; the bridge prefers it as soon as `service_url` is set, its
    `[apns]` and .p8 are left for the person to remove). A `service_url` already given is kept; an empty one is filled. Then the
    bridge restarts (its turns first, drain.py), and the phones take a relay token at their next launch."""
    from .family import bridge_restart
    from .stack import PUSH_SERVICE_URL
    config = home / ".config" / "bipagents" / "bridge.toml"
    if not config.is_file():
        return "no bridge here"
    if not PUSH_SERVICE_URL:
        raise NotYet("the publisher's push relay has no address in this version yet")
    line = f'service_url = "{PUSH_SERVICE_URL}"'

    def has_one(text: str) -> bool:
        return bool(re.search(r'^\s*service_url\s*=\s*"[^"\s]+"', _push_table(text), re.M))

    if has_one(config.read_text(encoding="utf-8")):
        return "notifications already go through the publisher's push relay"

    def changed(text: str) -> str:
        if has_one(text):
            return text
        out, inside, put = [], False, False
        for row in text.splitlines():
            header = row.strip()
            if header.startswith("[") and header.endswith("]"):
                inside = header == "[push]"
                out.append(row)
                if inside and not put:
                    out.append(line)
                    put = True
                continue
            if inside and re.match(r"\s*service_url\s*=", row):
                continue   # an empty one, replaced by the line above
            out.append(row)
        body = "\n".join(out).rstrip("\n") + "\n"
        return body if put else body + f"\n[push]\n{line}\n"
    runner.log.append(f"write {config}")
    if not runner.dry:
        bridgeconf.update(config, changed)
        from . import drain
        drain.until_quiet(config, "bridge")   # the turns going on end first (drain.py)
    runner.run(bridge_restart(home), check=False)
    said = "notifications now go through the publisher's push relay (bridge restarted; phones follow at their next launch)"
    key = re.search(r'^\s*p8_path\s*=\s*"([^"]+)"', config.read_text(encoding="utf-8"), re.M)
    if key:
        # Alex 2026-11-12: his own install too. Its [apns] stays for now: a phone still known by its APNs token is sent
        # to directly until its next launch gives a relay token (bridge-rs app.rs push_mode), so none is missed.
        said += (f"; the Apple key {key.group(1)} is no longer needed once every phone moved (the bridge's log says "
                 "« same phone's other token dropped »): remove the [apns] table and that file yourself")
    return said


def _push_table(text: str) -> str:
    """The lines of `[push]` (empty when there is none)."""
    out, inside = [], False
    for line in text.splitlines():
        header = line.strip()
        if header.startswith("[") and header.endswith("]"):
            inside = header == "[push]"
            continue
        if inside:
            out.append(line)
    return "\n".join(out)


def clarify_hour(runner: hermes.Runner, home: Path) -> str:
    """A question waits an hour for its answer (2026-11-10, before Hermes 0.23: it waits 90 s, and its config migration
    v53 lowers an hour to that): the hub of each Hermes of this account (~/.hermes, each space's), the profile every
    agent is cloned from, gets both keys (hermes.CLARIFY_WAIT). The agents' own profiles are the bridge's, at each of
    its starts (tool_diet.rs `with_clarify`). A second run writes the same values."""
    roots = [home / ".hermes"] + sorted((home / ".local" / "share" / "bipagents" / "spaces").glob("*"))
    count, env = 0, runner.env
    for root in roots:
        if not (root / "config.yaml").is_file():
            continue
        runner.env = {**env, "HERMES_HOME": str(root)}
        for key, value in hermes.CLARIFY_WAIT:
            runner.run([hermes.hermes_bin(), "config", "set", key, value], check=False)
        count += 1
    runner.env = env
    return f"a question waits an hour for your answer ({count} Hermes)"


def _hub_roots(home: Path) -> List[Path]:
    """The hub of each Hermes of this account: ~/.hermes and each space's, those with a config.yaml."""
    roots = [home / ".hermes"] + sorted((home / ".local" / "share" / "bipagents" / "spaces").glob("*"))
    return [root for root in roots if (root / "config.yaml").is_file()]


def _runs_cap(root: Path) -> Optional[int]:
    """The hub's `gateway.api_server.max_concurrent_runs` as Hermes reads it (None: absent or unreadable)."""
    import yaml
    try:
        data = yaml.safe_load((root / "config.yaml").read_text(encoding="utf-8")) or {}
        value = data["gateway"]["api_server"]["max_concurrent_runs"]
    except (OSError, ValueError, yaml.YAMLError, KeyError, TypeError):
        return None
    if isinstance(value, bool):
        return None
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def hub_runs(runner: hermes.Runner, home: Path) -> str:
    """The hub takes 16 runs at once (2026-11-24, hermes.HUB_RUNS): Hermes answers 429 past its
    `gateway.api_server.max_concurrent_runs` (10 by default) and the hub serves all of the person's agents, their five
    background tasks, the Live and the routines together. Written through Hermes' own `config set` (that one key: every
    other setting stays) where it is absent or lower; a cap turned off (0) or set higher is left. Hermes reads it when
    its gateway starts: the running gateways restart once, their turns ended first, only when a hub changed."""
    key, value = hermes.HUB_RUNS
    changed, env = [], runner.env
    for root in _hub_roots(home):
        cap = _runs_cap(root)
        if cap is not None and (cap == 0 or cap >= int(value)):
            continue
        runner.env = {**env, "HERMES_HOME": str(root)}
        runner.run([hermes.hermes_bin(), "config", "set", key, value], check=False)
        changed.append(root)
    runner.env = env
    if not changed:
        return f"the hub already takes {value} runs at once"
    _gateways_try_restart(runner)
    return f"the hub takes {value} runs at once ({len(changed)} Hermes; gateways restarted)"


def _gateways_try_restart(runner: hermes.Runner) -> None:
    """Every gateway that runs restarted to read its config again, its turns ended first (drain.py); one stopped (a
    restore, a move: they start it themselves afterwards) stays stopped."""
    import os
    from . import drain
    from .update import gateway_units
    if not runner.dry:
        drain.until_quiet(what="gateways")
    for how, name in gateway_units():
        if how == "systemd":
            runner.run(["systemctl", "--user", "try-restart", name], check=False)
        elif how == "launchd":
            runner.run(["launchctl", "kickstart", "-k", f"gui/{os.getuid()}/{name}"], check=False)
        else:
            runner.run([hermes.hermes_bin(), "gateway", "restart"], check=False)
    if not runner.dry:
        drain.done()


def hub_key(runner: hermes.Runner, home: Path) -> str:
    """The hub's own key again (2026-11-13): an install made between 10/11 and 13/11 got « clarify.timeout » as its
    hub's API_SERVER_KEY (setup_hub's clarify loop reused the name `key`), which Hermes 0.23 refuses (shorter than
    16): its API server never started, so none of its agents was ever served (a claim answered 502 « the setup could
    not finish »). Such a key, or none, is replaced by a new random one in ~/.hermes/.env, then the gateway restarted
    to listen. Nothing else reads the hub's key (the agents have their own); a good key is left as it is."""
    env = home / ".hermes" / ".env"
    if not (home / ".hermes" / "config.yaml").is_file():
        return "no Hermes of its own here: nothing to do"
    current = ""
    if env.is_file():
        for line in env.read_text(encoding="utf-8", errors="replace").splitlines():
            name, _, value = line.partition("=")
            if name.strip().removeprefix("export ").strip() == "API_SERVER_KEY":
                current = value.strip().strip("'\"")
    if len(current) >= 16 and current not in {name for name, _ in hermes.CLARIFY_WAIT}:
        return "the hub's key is its own already"
    hermes.write_env_file(runner, env, "API_SERVER_KEY", hermes.new_key())
    for unit in GATEWAY_UNITS:
        runner.run(["systemctl", "--user", "try-restart", unit], check=False)
    return "the hub's key made again: its agents are served (gateway restarted)"


def on_offer(home: Path) -> bool:
    """A place of the all-included offer, as the bridge tells it (bridge-rs handover.rs `on_offer`,
    agent_email.rs `place_token`): the guichet's address and this place's token in backup.json, both non-empty."""
    from . import backup
    data = backup.read_json(home / backup.SETTINGS)
    return all(isinstance(data.get(k), str) and data[k].strip() for k in ("url", "token"))


# A table's header, comments and spaces allowed (`[payments]  # Kerfy`, `[ payments ]`); `[[x]]` an array's.
_HEADER = re.compile(r"^\s*(\[\[?)\s*([^\[\]#]+?)\s*\]\]?\s*(#.*)?$")
_INLINE = re.compile(r"^(\s*payments\s*=\s*\{)(.*)(\}\s*(#.*)?)$")


def _offer_cards(text: str) -> bool:
    """`[payments] offer_cards = true` in this text (False when it doesn't parse)."""
    try:
        payments = bridgeconf.tomllib.loads(text).get("payments")
    except ValueError:
        return False
    return isinstance(payments, dict) and payments.get("offer_cards") is True


def _with_offer_cards(text: str) -> str:
    """`offer_cards = true` put in `[payments]` (its table, its inline table at the top, or a new table at the end),
    a false one replaced; every other line as it is."""
    out, section, put = [], "", False
    for row in text.splitlines():
        header = _HEADER.match(row)
        if header:
            section = ("[[" if header.group(1) == "[[" else "") + header.group(2).strip()
            out.append(row)
            if section == "payments" and not put:
                out.append("offer_cards = true")
                put = True
            continue
        if section == "payments" and re.match(r"\s*offer_cards\s*=", row):
            continue   # a false one, replaced by the line above
        inline = _INLINE.match(row) if section == "" and not put else None
        if inline:
            inner = inline.group(2)
            if re.search(r"\boffer_cards\s*=", inner):
                inner = re.sub(r"\boffer_cards\s*=\s*\w+", "offer_cards = true", inner, count=1)
            else:
                inner = " offer_cards = true" + ("," if inner.strip() else " ") + inner
            row, put = inline.group(1) + inner + inline.group(3), True
        out.append(row)
    body = "\n".join(out).rstrip("\n") + "\n"
    return body if put else body + "\n[payments]\noffer_cards = true\n"


def offer_cards_on(runner: hermes.Runner, home: Path) -> str:
    """Agent card payments open on the offer's places (Alex 18/11; « expérimental » since 27/10): `[payments]
    offer_cards = true` in bridge.toml when it is absent or false, the rest of the file kept, then the bridge restarted
    (its turns first, drain.py) to read it. Nothing turns on by itself: each person still turns « Paiements par tes
    agents » on in the app after its warning and adds a capped virtual card whose numbers stay on the phone (cards.rs).
    A self-hosted install is never touched (it follows `[vault] cards`); a bridge.toml that doesn't parse is left as it
    is, said in the update's output and tried again at the next one. Off again everywhere: `offer_cards = false` and a wave (no remote switch yet)."""
    from .family import bridge_restart
    config = home / ".config" / "bipagents" / "bridge.toml"
    if not on_offer(home):
        return "not a place of the all-included offer: card payments left as they are"
    if not config.is_file():
        return "no bridge here"
    try:
        bridgeconf.tomllib.loads(config.read_text(encoding="utf-8"))
    except (ValueError, OSError) as exc:
        message = f"bridge.toml doesn't parse ({exc}): card payments left off, the file as it is; tried again next update"
        runner.log.append(f"offer-cards-on: {message}")
        raise NotYet(message)
    if _offer_cards(config.read_text(encoding="utf-8")):
        return "card payments already open on this place"

    def changed(text: str) -> str:
        if _offer_cards(text):
            return text
        body = _with_offer_cards(text)
        if not _offer_cards(body):   # a shape this edit doesn't know (dotted keys…): the file left as it is
            raise NotYet("bridge.toml's [payments] has a shape this update can't change safely: card payments left "
                         "off, the file as it is; tried again next update")
        return body
    runner.log.append(f"write {config}")
    if runner.dry:
        return "card payments would open on this place (dry run)"
    try:
        if not bridgeconf.update(config, changed):
            return "card payments already open on this place"
    except (NotYet, bridgeconf.BridgeConfigError) as exc:
        message = str(exc) if isinstance(exc, NotYet) else f"{exc}; tried again next update"
        runner.log.append(f"offer-cards-on: {message}")
        raise NotYet(message) from exc
    from . import drain
    drain.until_quiet(config, "bridge")   # the turns going on end first (drain.py)
    runner.run(bridge_restart(home), check=False)
    return ("card payments open on this place: each person may turn them on in the app, with a capped virtual card "
            "kept on their phone (bridge restarted)")


def podman_units(runner: hermes.Runner, home: Path) -> str:
    """The bridge's service makes podman's user namespace before it starts (stack.PODMAN_NAMESPACE, test and review of
    1/12, G7): with NoNewPrivileges its podman couldn't make it, so whenever podman's pause process wasn't there (a
    person's own Hermes after a reboot, our gateway's pre-start losing the race, the pause process gone) the bridge
    couldn't start the sandboxes' proxy or the browsers. NoNewPrivileges stays (put back where a first version of this
    change took it out). Our own gateway's service, when Hermes couldn't install its own, goes without it, as Hermes'
    own. From the service's next start (the next restart of the bridge or of the machine)."""
    from .stack import PODMAN_NAMESPACE
    units = home / ".config" / "systemd" / "user"
    changed = 0
    for name, wanted in (("bipagents-bridge.service", True), ("bipagents-hermes.service", False)):
        path = units / name
        try:
            text = path.read_text(encoding="utf-8")
        except OSError:
            continue
        new = text
        if wanted:
            if PODMAN_NAMESPACE not in new:
                new = re.sub(r"^(?=ExecStart=)", lambda _: PODMAN_NAMESPACE + "\n", new, count=1, flags=re.M)
            if not re.search(r"^NoNewPrivileges=true$", new, flags=re.M):
                new = re.sub(r"^(UMask=.*)$", r"\1\nNoNewPrivileges=true", new, count=1, flags=re.M)
        else:
            new = re.sub(r"^NoNewPrivileges=true\n", "", new, flags=re.M)
        if new != text:
            runner.log.append(f"write {path}")
            if not runner.dry:
                path.write_text(new, encoding="utf-8")
            changed += 1
    if changed:
        runner.run(["systemctl", "--user", "daemon-reload"], check=False)
    return f"sandboxes start after a reboot ({changed} service(s))" if changed else "sandboxes already start after a reboot"


def backup_start_timeout(runner: hermes.Runner, home: Path) -> str:
    """The backup units get TimeoutStartSec=3h (2026-12-01, backup.py `units`): a backup stuck anywhere never keeps
    the server's backup lock. Written again with the daemon reloaded, which also stops a look already stuck for longer
    than that (place 6 of server 2, since 30/11 22:27: checked with systemd 257). A place without backups: nothing."""
    if not (home / ".config" / "systemd" / "user" / "bipagents-backup.service").is_file():
        return "no backups here"
    from . import backup
    from .__main__ import INSTALLER_PYTHON
    backup.install_timer(runner, REPO, INSTALLER_PYTHON, home)
    return "backups: stopped after 3 hours if anything ever holds them up"


def backup_slice(runner: hermes.Runner, home: Path) -> str:
    """The backup and its look run in their own slice (backup.BACKUP_SLICE, 09/12): units written again. A place
    without backups: nothing."""
    if not (home / ".config" / "systemd" / "user" / "bipagents-backup.service").is_file():
        return "no backups here"
    from . import backup
    from .__main__ import INSTALLER_PYTHON
    backup.install_timer(runner, REPO, INSTALLER_PYTHON, home)
    return "backups: in their own slice, beside the agents' memory"


def bridge_door(runner: hermes.Runner, home: Path) -> str:
    """The bridge runs in its own slice, out of the MemoryHigh its agents get (09/12: a place full of agents slowed its
    bridge with it and the apps said « offline »; stack.DOOR_SLICE, seat-agent.py `door_settings`). From the bridge's
    next start (an update restarts it). A Linux install without our bridge's service: nothing."""
    from .stack import DOOR_MEMORY, DOOR_SLICE, DOOR_SLICE_UNIT
    units = home / ".config" / "systemd" / "user"
    path = units / "bipagents-bridge.service"
    try:
        text = path.read_text(encoding="utf-8")
    except OSError:
        return "no bridge service here"
    new = text
    if not re.search(r"^Slice=", new, flags=re.M):
        new = re.sub(r"^(?=ExecStart=)", lambda _: f"Slice={DOOR_SLICE}\n{DOOR_MEMORY}", new, count=1, flags=re.M)
    slice_path = units / DOOR_SLICE
    try:
        slice_ok = slice_path.read_text(encoding="utf-8") == DOOR_SLICE_UNIT
    except OSError:
        slice_ok = False
    if new == text and slice_ok:
        return "the bridge already has its own slice"
    for where, content in ((slice_path, DOOR_SLICE_UNIT), (path, new)):
        runner.log.append(f"write {where}")
        if not runner.dry:
            where.write_text(content, encoding="utf-8")
    runner.run(["systemctl", "--user", "daemon-reload"], check=False)
    return "the bridge gets its own slice at its next start"


def hermes_auto_update(runner: hermes.Runner, home: Path) -> str:
    """Hermes follows BipAgents (Alex 08/12, hermes_auto.py): on for the installs made before, unless chosen."""
    from . import hermes_auto
    return hermes_auto.migrate(runner, home)


RUST_SWITCH_STATE = Path(".local") / "state" / "bipagents" / "rust-switch.json"


def _write_rust_switch_state(
    home: Path,
    state: str,
    *,
    phase: Optional[str] = None,
    error: Optional[str] = None,
    rolled_back: bool = False,
) -> None:
    """Record the outcome of the automatic Rust switch (mode 0600, short privacy-safe error for seat-agent/Kerfy)."""
    path = home / RUST_SWITCH_STATE
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        payload = {"state": state, "at": int(time.time())}
        if phase:
            payload["phase"] = phase
        if error:
            # Short, single-line, no secrets or full home paths
            clean = " ".join(str(error).split())[:120]
            payload["error"] = clean
        if rolled_back:
            payload["rolled_back"] = True
        tmp = path.with_suffix(".json.tmp")
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            json.dump(payload, fh)
        os.chmod(tmp, 0o600)
        os.replace(tmp, path)
    except OSError:
        pass


def verify_rust_switch(
    runner: hermes.Runner,
    home: Path,
    config: Path,
    *,
    check_search: bool = True,
) -> str:
    """Post-switch verification (Alex 11/12): checks conversations, vault, tools, and FR/EN search via `bipbridge rust-verify`."""
    from . import rustbridge
    cli = rustbridge.cli(home)
    if not cli:
        raise RuntimeError("bipbridge CLI not found for post-switch verification")
    args = cli + ["rust-verify", "--config", str(config), "--check-search" if check_search else "--skip-search"]
    return runner.run(args, check=True, timeout=60)


def switch_to_rust_agent(runner: hermes.Runner, home: Path) -> str:
    """Zero-loss, fail-closed automatic switch from Hermes Gateway to BipAgents' single-binary Rust agent runtime
    (Alex 11/12: part of the normal 1.3 update for every offer place and standard home install).

    Guarantees (never leaves a place half-migrated):
    1. Backup FIRST (`bipbridge rust-migrate`, check=True): if backup/vault merge fails, `bridge.toml` and Hermes
       gateways are untouched, Hermes is aligned to local SearXNG (zero keyless fallback), failure is recorded in
       `rust-switch.json` for Kerfy, and `NotYet` is raised so the migration is not marked done.
    2. Switches `[hermes] rust_agent = true` (keeping `hermes_url` intact for rollback), stops & disables Hermes
       gateways cleanly (never `mask`), keeps `~/.hermes/shared` intact, restarts `bipbridge`.
    3. Post-switch verification (`verify_rust_switch`): checks conversations, vault, tools, and FR/EN search.
       If ANY step after backup fails, automatically rolls back to Hermes 0.23.6 (`rust_agent = false`, Hermes
       re-enabled with local SearXNG and zero keyless fallback, bridge restarted), records the failure for Kerfy,
       and raises `NotYet` so the place stays 100% on Hermes."""
    import platform
    from . import bridgeconf, drain, rustbridge, search as local_search

    config = home / ".config" / "bipagents" / "bridge.toml"
    if not config.is_file():
        return "no bridge config"
    if os.environ.get("BIPAGENTS_KEEP_HERMES") == "1":
        raise NotYet("kept on Hermes (BIPAGENTS_KEEP_HERMES=1)")

    already = bridgeconf.rust_agent_enabled(config)
    search_res: dict = {}

    if runner.dry:
        if platform.system() == "Linux":
            search_res = local_search.ensure_local_search(
                home, system_service=False, dry=True, runner=runner, say=lambda _: None
            )
        runner.log.append(f"bipbridge rust-migrate --config {config}")
        runner.log.append(f"write {config} (rust_agent = true)")
        _stop_hermes_gateways(runner, home, platform.system(), os.getuid())
        runner.log.append(f"bipbridge rust-verify --config {config} --check-search")
        search_note = f"; {search_res['message']}" if search_res.get("message") else ""
        return f"switched to single-binary Rust agent runtime (backup saved, Hermes gateways disabled){search_note}"

    # 1. Ensure local SearXNG on Linux BEFORE switching (never modifies bridge.toml or Hermes).
    if platform.system() == "Linux":
        search_res = local_search.ensure_local_search(
            home, system_service=False, dry=False, runner=runner, say=lambda _: None
        )

    if already:
        # Finish disabling any leftover Hermes gateways so two engines can never run simultaneously.
        _stop_hermes_gateways(runner, home, platform.system(), os.getuid())
        _write_rust_switch_state(home, "ok")
        search_note = f"; {search_res['message']}" if search_res.get("message") else ""
        return f"already on single-binary Rust agent runtime{search_note}"

    cli = rustbridge.cli(home)
    if not cli:
        reason = "bipbridge CLI not found; kept on Hermes"
        local_search.configure_hermes_local_search(home, dry=False, runner=runner)
        _write_rust_switch_state(home, "failed", phase="backup", error=reason)
        raise NotYet(reason)

    # 2. Drain active turns, then BACKUP FIRST (fail-closed: nothing touched if backup fails!).
    drain.until_quiet(what="gateways")
    drain.until_quiet(what="bridge")
    switched_or_stopped = False
    try:
        try:
            runner.run(cli + ["rust-migrate", "--config", str(config)], check=True)
        except Exception as exc:
            reason = f"backup failed: {exc}"
            local_search.configure_hermes_local_search(home, dry=False, runner=runner)
            _write_rust_switch_state(home, "failed", phase="backup", error=reason)
            raise NotYet(f"backup failed, kept on Hermes ({exc})") from exc

        # 3. Flip config, stop Hermes gateways, restart bridge, and verify!
        # Any error here triggers a full automatic rollback back to Hermes 0.23.6.
        try:
            switched_or_stopped = True
            bridgeconf.set_rust_agent(config, True)
            _stop_hermes_gateways(runner, home, platform.system(), os.getuid())
            rustbridge.restart(home)
            # On every offer place and on Linux with SearXNG available, FR/EN search is mandatory.
            # On non-Linux or a home install without Podman, skip live search only when SearXNG was skipped.
            check_search = is_place(home) or (
                platform.system() == "Linux" and search_res.get("status") != "skipped"
            )
            verify_rust_switch(runner, home, config, check_search=check_search)
        except Exception as exc:
            if switched_or_stopped:
                try:
                    rollback_rust_agent(runner, home)
                except Exception as rb_exc:
                    _write_rust_switch_state(
                        home, "failed", phase="rollback", error=f"verify: {exc}; rollback: {rb_exc}", rolled_back=False
                    )
                    raise
            _write_rust_switch_state(home, "failed", phase="verify", error=str(exc), rolled_back=True)
            raise NotYet(f"post-switch verification failed, rolled back to Hermes ({exc})") from exc
    finally:
        drain.done()

    _write_rust_switch_state(home, "ok")
    search_note = f"; {search_res['message']}" if search_res.get("message") else ""
    return f"switched to single-binary Rust agent runtime (backup saved, verified, Hermes gateways disabled){search_note}"


def _stop_hermes_gateways(runner: hermes.Runner, home: Path, system: str, uid: int) -> None:
    if system == "Darwin":
        agents_dir = home / "Library" / "LaunchAgents"
        for plist in sorted([agents_dir / "io.github.bipagents.hermes.plist",
                             *agents_dir.glob("io.github.bipagents.space.*.plist")]):
            if plist.exists():
                runner.run(["launchctl", "bootout", f"gui/{uid}", str(plist)], check=False)
                disabled = plist.with_suffix(".plist.disabled-for-rust")
                runner.log.append(f"rename {plist} -> {disabled}")
                if not runner.dry:
                    plist.rename(disabled)
    else:
        units_dir = home / ".config" / "systemd" / "user"
        to_stop = ["hermes-gateway.service", "bipagents-hermes.service"]
        if units_dir.is_dir():
            to_stop += [p.name for p in sorted(units_dir.glob("bipagents-space-*.service"))]
        for u in to_stop:
            runner.run(["systemctl", "--user", "disable", "--now", u], check=False)
        runner.run(["systemctl", "--user", "daemon-reload"], check=False)


def rollback_rust_agent(runner: hermes.Runner, home: Path) -> str:
    """Real, non-destructive rollback from Rust agent runtime back to Hermes Gateway:
    1. Flips `rust_agent = false` in-place via `bipbridge rust-migrate --rollback` (keeps agents created since!),
    2. Configures Hermes to use local SearXNG with zero keyless fallback (never Exa/Parallel/Firecrawl/Keenable),
    3. Re-enables and starts Hermes 0.23.6 gateways (and restores macOS `.disabled-for-rust` LaunchAgents),
    4. Unmarks `RUST_AGENT` in `migrations.json` if present,
    5. Restarts `bipbridge`."""
    import platform
    from . import bridgeconf, rustbridge, search as local_search
    config = home / ".config" / "bipagents" / "bridge.toml"
    if not config.is_file():
        return "no bridge config"
    if not runner.dry:
        cli = rustbridge.cli(home)
        rolled = False
        if cli:
            try:
                runner.run(cli + ["rust-migrate", "--rollback", "--config", str(config)], check=True)
                rolled = True
            except Exception:
                rolled = False
        if not rolled:
            bridgeconf.set_rust_agent(config, False)
        unmark([RUST_AGENT])
    else:
        runner.log.append(f"write {config} (rust_agent = false)")
    # A place rolled back to Hermes must also use local SearXNG and disable Hermes' keyless ring!
    local_search.configure_hermes_local_search(home, dry=runner.dry, runner=runner)
    if platform.system() == "Darwin":
        agents_dir = home / "Library" / "LaunchAgents"
        for disabled in sorted(agents_dir.glob("io.github.bipagents.*.plist.disabled-for-rust")):
            plist = disabled.with_name(disabled.name.removesuffix(".disabled-for-rust"))
            runner.log.append(f"rename {disabled} -> {plist}")
            if not runner.dry:
                disabled.rename(plist)
            runner.run(["launchctl", "bootstrap", f"gui/{os.getuid()}", str(plist)], check=False)
    else:
        units_dir = home / ".config" / "systemd" / "user"
        to_start = []
        if (units_dir / "hermes-gateway.service").is_file():
            to_start.append("hermes-gateway.service")
        elif (units_dir / "bipagents-hermes.service").is_file():
            to_start.append("bipagents-hermes.service")
        if units_dir.is_dir():
            to_start += [p.name for p in sorted(units_dir.glob("bipagents-space-*.service"))]
        runner.run(["systemctl", "--user", "daemon-reload"], check=False)
        for u in to_start:
            runner.run(["systemctl", "--user", "enable", "--now", u], check=False)
    if not runner.dry:
        rustbridge.restart(home)
    return "rolled back to Hermes Gateway (rust_agent = false, local SearXNG configured, Hermes gateways re-enabled)"


OFFER_CARDS_ON = "2026-11-18-offer-cards-on"
HERMES_AUTO_UPDATE = "2026-12-08-hermes-auto-update"
BRIDGE_DOOR = "2026-12-09-bridge-door"
BACKUP_SLICE = "2026-12-09-backup-slice"
BACKUP_START_TIMEOUT = "2026-12-01-backup-start-timeout"
RUST_AGENT = "2026-12-10-rust-agent"

# In order; an id never changes once released. The ones from 2026-10-15 to 2026-11-02 left on 2026-11-04 (every
# install had them from that day's release): their code is in git history.
MIGRATIONS: List[Tuple[str, Callable[[hermes.Runner, Path], str]]] = [
    ("2026-11-04-push-relay-service", push_relay_service),
    ("2026-11-10-clarify-hour", clarify_hour),
    ("2026-11-12-push-service-everywhere", push_service_everywhere),
    ("2026-11-13-hub-key", hub_key),
    (OFFER_CARDS_ON, offer_cards_on),
    ("2026-11-24-hub-runs-16", hub_runs),
    (BACKUP_START_TIMEOUT, backup_start_timeout),
    ("2026-12-01-podman-units", podman_units),
    (HERMES_AUTO_UPDATE, hermes_auto_update),
    (BRIDGE_DOOR, bridge_door),
    (BACKUP_SLICE, backup_slice),
    ("2026-12-10-hermes-installs-off", installs_off_at_gateway),
    (RUST_AGENT, switch_to_rust_agent),
]

# BipAgents' own settings (bridge.toml, its backup units, its service), never the person's Hermes: applied on an
# install over their own Hermes too.
BRIDGE_ONLY = {"2026-11-04-push-relay-service", "2026-11-12-push-service-everywhere", "2026-11-18-offer-cards-on",
               BACKUP_START_TIMEOUT, "2026-12-01-podman-units", HERMES_AUTO_UPDATE, BRIDGE_DOOR, BACKUP_SLICE}


def done() -> List[str]:
    try:
        return list(json.loads(STATE.read_text(encoding="utf-8")).get("done", []))
    except (OSError, ValueError):
        return []


def mark(ids: List[str], runner: hermes.Runner) -> None:
    runner.log.append(f"write {STATE}")
    if runner.dry:
        return
    STATE.parent.mkdir(parents=True, exist_ok=True)
    STATE.write_text(json.dumps({"done": sorted(set(done()) | set(ids))}, indent=2) + "\n", encoding="utf-8")


def unmark(ids: List[str]) -> None:
    """These ids to do again at the next update (a restore that couldn't apply what one sets: backup.py settle)."""
    if not STATE.is_file():
        return
    STATE.write_text(json.dumps({"done": sorted(set(done()) - set(ids))}, indent=2) + "\n", encoding="utf-8")


def pending() -> List[str]:
    finished = set(done())
    return [mid for mid, _ in MIGRATIONS if mid not in finished]


def run(runner: hermes.Runner, home: Optional[Path] = None, own_hermes: bool = True) -> List[str]:
    """The pending ones, applied (or, on the person's own Hermes, only described). Returns what each did."""
    home = home or Path.home()
    said: List[str] = []
    for mid, apply in MIGRATIONS:
        if mid not in pending():
            continue
        if not own_hermes and mid not in BRIDGE_ONLY:
            said.append(f"{mid}: not applied to your own Hermes (run `install.sh update --apply-to-my-hermes` "
                        "to apply it)")
            continue
        try:
            said.append(apply(runner, home))
        except NotYet as exc:
            said.append(f"{mid}: {exc}")
            continue
        mark([mid], runner)
    return said
