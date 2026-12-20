"""Settings an install made before a change gets when it updates (`bipinstall update`): what a fresh install now
sets itself. Each one is applied once (`~/.local/share/bipagents/migrations.json` keeps the ids done) and can run
again without harm. A Hermes the person had before BipAgents (existing.py) keeps its settings: the update says what
we would change, the person decides.
"""
from __future__ import annotations

import contextlib
import fcntl
import json
import os
import re
import sys
import time
from pathlib import Path
from typing import Callable, Dict, Iterator, List, Optional, Tuple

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
    # B-n2: in cohabitation mode (or on the person's own Hermes), NEVER touch ~/.hermes/config.yaml or restart Hermes!
    if _is_coexist_mode(home) or _is_preexisting_hermes(home):
        return "your own Hermes is kept untouched in side-by-side mode"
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
    # B-n2: in cohabitation mode (or on the person's own Hermes), NEVER touch ~/.hermes/.env or restart Hermes!
    if _is_coexist_mode(home) or _is_preexisting_hermes(home):
        return "your own Hermes is kept untouched in side-by-side mode"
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


def backup_cleanup(runner: hermes.Runner, home: Path) -> str:
    """Replace inline maintenance on existing places, including one still stuck in the old service."""
    from . import backup
    from .__main__ import INSTALLER_PYTHON
    folder = home / ".config/systemd/user"
    if not (folder / f"{backup.UNIT}.service").is_file():
        return "no backups here"
    if backup.read_json(home / backup.STATE).get("thin_started_at") and not (home / backup.THIN_STATE).exists():
        # This marker was written only after recording the successful snapshot.
        runner.run(["systemctl", "--user", "stop", f"{backup.CHECK_UNIT}.service", f"{backup.UNIT}.service"])
    backup.install_timer(runner, REPO, INSTALLER_PYTHON, home)
    return "backups: separate cleanup timer"


def bridge_arenas(runner: hermes.Runner, home: Path) -> str:
    """Apply the bridge's glibc arena limit on upgrades too, keeping local settings."""
    path = home / ".config/systemd/user/bipagents-bridge.service"
    if not path.is_file():
        return "no bridge service here"
    text = path.read_text(encoding="utf-8")
    if re.search(r"^Environment=.*MALLOC_ARENA_MAX=", text, flags=re.M):
        return "bridge allocator already configured"
    new = re.sub(r"^(?=ExecStart=)", "Environment=MALLOC_ARENA_MAX=2\n", text, count=1, flags=re.M)
    if new == text:
        return "no bridge command here"
    runner.log.append(f"write {path}")
    if not runner.dry:
        path.write_text(new, encoding="utf-8")
    runner.run(["systemctl", "--user", "daemon-reload"], check=False)
    return "bridge allocator limited at next start"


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
RUST_ROLLBACK_RETRY_MAX = 3
RUST_ROLLBACK_RETRY_COOLDOWN = 3600
UPDATE_LOCK_PATH = Path(".local") / "state" / "bipagents" / "update.lock"
RUST_SWITCH_MAX_ATTEMPTS = 3
RUST_SWITCH_COOLDOWN_SECONDS = 24 * 3600

# Process-local reentrancy map for `update_lock` so `upgrade.main` -> `migrations.run` -> `switch_to_rust_agent`
# never deadlocks on itself while still blocking any second concurrent process (D7).
_HELD_LOCKS: Dict[str, Tuple[int, int]] = {}  # resolved_path -> (fd, refcount)


@contextlib.contextmanager
def update_lock(home: Optional[Path] = None) -> Iterator[None]:
    """Non-blocking exclusive flock on `~/.local/state/bipagents/update.lock` (D7).

    Reentrant within the same process; raises `NotYet` if another update process holds the lock.
    """
    base = home or Path.home()
    lock_path = base / UPDATE_LOCK_PATH
    try:
        lock_path.parent.mkdir(parents=True, exist_ok=True)
        key = str(lock_path.resolve())
    except OSError:
        key = str(lock_path)

    held = _HELD_LOCKS.get(key)
    if held is not None:
        fd, count = held
        _HELD_LOCKS[key] = (fd, count + 1)
        try:
            yield
        finally:
            cur = _HELD_LOCKS.get(key)
            if cur is not None:
                if cur[1] <= 1:
                    _HELD_LOCKS.pop(key, None)
                    try:
                        os.close(cur[0])
                    except OSError:
                        pass
                else:
                    _HELD_LOCKS[key] = (cur[0], cur[1] - 1)
        return

    try:
        fd = os.open(lock_path, os.O_RDWR | os.O_CREAT, 0o600)
    except OSError as exc:
        raise NotYet(f"update lock unavailable: {exc}") from None
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        os.close(fd)
        raise NotYet("another BipAgents update is already running") from None
    except OSError as exc:
        os.close(fd)
        raise NotYet(f"update lock unavailable: {exc}") from None
    _HELD_LOCKS[key] = (fd, 1)
    try:
        yield
    finally:
        cur = _HELD_LOCKS.pop(key, None)
        try:
            fcntl.flock(fd, fcntl.LOCK_UN)
        except OSError:
            pass
        try:
            os.close(fd)
        except OSError:
            pass
        _ = cur


# Only strip local filesystem paths (home dirs, binaries, temp dirs) — preserve HTTP API routes like `/v1/threads` (N0/D4)
_PATH_TOKEN_RE = re.compile(
    r"(?:/(?:home|Users|opt|tmp|var|private|etc|usr|bin|sbin|root|run|srv|mnt|Volumes)(?:/[A-Za-z0-9._+-]+)+)"
)


def _clean_switch_error(phase: str, exc: BaseException) -> str:
    """Extract a short, path-free root cause for Kerfy (`<phase>: <cause>`, <= 120 chars) (D4)."""
    raw = str(exc or "").strip()
    # `hermes.Runner.run` formats errors as `<full command> failed (N): <stderr/stdout>` -> keep ONLY the cause!
    m = re.search(r"\bfailed\s*\((\d+)\)\s*:\s*(.*)$", raw, flags=re.S)
    if m:
        body = m.group(2).strip() or f"exit code {m.group(1)}"
    else:
        body = raw
    lines = [ln.strip() for ln in body.splitlines() if ln.strip()]
    cause = lines[-1] if lines else (body or type(exc).__name__)
    # Strip leading redundant prefixes like `rust-verify failed:` / `rust-migrate backup failed:`
    cause = re.sub(r"^(?:rust-verify|rust-migrate(?:\s+\w+)?)\s+failed\s*:\s*", "", cause, flags=re.I)
    # Strip any local filesystem paths (home directories, binary paths, config paths)
    cause = _PATH_TOKEN_RE.sub("<path>", cause)
    cause = " ".join(cause.split())
    prefix = f"{phase}: " if phase else ""
    return f"{prefix}{cause}"[:120]


def _read_rust_switch_state(home: Path) -> Dict[str, object]:
    """Read rust-switch.json and migrations.json fallback (N5), returning whichever has the newer `at` timestamp."""
    path = home / RUST_SWITCH_STATE
    primary: Dict[str, object] = {}
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        if isinstance(data, dict):
            primary = data
    except (OSError, ValueError):
        pass
    doc = _read_state_doc()
    fb = doc.get("_rust_switch_fallback") if isinstance(doc, dict) else None
    if not isinstance(fb, dict):
        fb = {}
    if primary and fb:
        p_at = primary.get("at")
        f_at = fb.get("at")
        p_num = float(p_at) if isinstance(p_at, (int, float)) else 0.0
        f_num = float(f_at) if isinstance(f_at, (int, float)) else 0.0
        return fb if f_num > p_num else primary
    return primary or fb


def _release_cap_key() -> str:
    """D4: stable non-empty release key for the 3-attempt switch cap, even outside a `.git` checkout (e.g. aibox)."""
    from . import rustbridge
    k = rustbridge.key(REPO)
    if k:
        return k
    # app_version, not VERSION (not exported: a place reading it fell back to « local »)
    from .app_version import VERSION
    return f"v{VERSION}" if VERSION else "local"


def _write_rust_switch_state(
    home: Path,
    state: str,
    *,
    phase: Optional[str] = None,
    error: Optional[str] = None,
    rolled_back: bool = False,
    backup_dir: Optional[str] = None,
    attempts: Optional[int] = None,
    bridge_release: Optional[str] = None,
    finalized: Optional[bool] = None,
    rollback_retries: Optional[int] = None,
    rollback_retry_at: Optional[int] = None,
) -> None:
    """Record the outcome of the automatic Rust switch (mode 0600, short path-free error for seat-agent/Kerfy).

    N5: if writing `rust-switch.json` fails (e.g. unwritable `.tmp` or full state dir), log clearly to stderr and
    atomically record a fallback note inside `migrations.json` so `seat-agent.py` still alerts Kerfy!
    """
    path = home / RUST_SWITCH_STATE
    payload: Dict[str, object] = {"state": state, "at": int(time.time())}
    if phase:
        payload["phase"] = phase
    if error:
        clean = _PATH_TOKEN_RE.sub("<path>", " ".join(str(error).split()))[:120]
        payload["error"] = clean
    if rolled_back:
        payload["rolled_back"] = True
    if backup_dir:
        payload["backup_dir"] = backup_dir
    if attempts is not None:
        payload["attempts"] = attempts
    if bridge_release:
        payload["bridge_release"] = bridge_release
    if finalized is not None:
        payload["finalized"] = bool(finalized)
    if rollback_retries is not None:
        payload["rollback_retries"] = int(rollback_retries)
    if rollback_retry_at is not None:
        payload["rollback_retry_at"] = int(rollback_retry_at)
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_name(f".{path.name}.{os.getpid()}.tmp")
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            json.dump(payload, fh)
            fh.flush()
            os.fsync(fh.fileno())
        os.chmod(tmp, 0o600)
        os.replace(tmp, path)
    except OSError as exc:
        print(f"bipinstall: could not write {path} ({exc}); state={state} error={payload.get('error')}", file=sys.stderr)
        # N5 fallback: persist short status atomically into migrations.json so seat-agent/Kerfy still sees the failure
        try:
            cur = _read_state_doc()
            cur["_rust_switch_fallback"] = payload
            _write_state_doc(cur)
        except OSError:
            pass
    else:
        # Clear any stale N5 fallback in migrations.json now that rust-switch.json succeeded
        try:
            if STATE.is_file():
                cur = _read_state_doc()
                if "_rust_switch_fallback" in cur:
                    cur.pop("_rust_switch_fallback", None)
                    _write_state_doc(cur)
        except OSError:
            pass


def _run_finalize(
    runner: hermes.Runner,
    home: Path,
    config: Path,
    cli: List[str],
    backup_dir: Optional[str],
    rel_key: str,
) -> bool:
    """Run `bipbridge rust-migrate --finalize` and update `rust-switch.json` `finalized` flag (N4/N9)."""
    fin_args = cli + ["rust-migrate", "--finalize", "--config", str(config)]
    if backup_dir:
        fin_args += ["--backup-dir", backup_dir]
    try:
        runner.run(fin_args, check=True)
        _write_rust_switch_state(home, "ok", attempts=0, bridge_release=rel_key, finalized=True)
        return True
    except Exception as exc:
        print(f"bipinstall: rust-migrate --finalize failed (will retry on next update): {exc}", file=sys.stderr)
        _write_rust_switch_state(
            home,
            "ok",
            backup_dir=backup_dir,
            attempts=0,
            bridge_release=rel_key,
            finalized=False,
        )
        return False


def retry_pending_finalize(runner: hermes.Runner, home: Path) -> bool:
    """Retry `bipbridge rust-migrate --finalize` on every update until it succeeds (N4/N9)."""
    from . import bridgeconf, rustbridge
    config = home / ".config" / "bipagents" / "bridge.toml"
    if not config.is_file() or not bridgeconf.rust_agent_enabled(config):
        return True
    st = _read_rust_switch_state(home)
    if st.get("state") != "ok" or st.get("finalized") is True:
        return True
    # Only retry when `finalized` is explicitly False or temporary backups still linger
    bdir = st.get("backup_dir") if isinstance(st.get("backup_dir"), str) else None
    backups_parent = home / ".local" / "share" / "bipagents" / "backups"
    has_leftover = bool(bdir and Path(bdir).exists()) or (
        backups_parent.is_dir() and any(backups_parent.glob("pre-rust-agent-*"))
    )
    if st.get("finalized") is not False and not has_leftover:
        return True
    cli = rustbridge.cli(home)
    if not cli:
        return False
    rel_key = str(st.get("bridge_release") or _release_cap_key())
    return _run_finalize(runner, home, config, cli, bdir, rel_key)


def verify_rust_switch(
    runner: hermes.Runner,
    home: Path,
    config: Path,
    *,
    check_search: bool = True,
    backup_dir: Optional[str] = None,
) -> str:
    """Post-switch verification (Alex 11/12 + D1/D2/D3): checks live Rust bridge engine probe, conversations,
    vault, tools, and search via `bipbridge rust-verify` (120 s timeout)."""
    from . import rustbridge
    cli = rustbridge.cli(home)
    if not cli:
        raise RuntimeError("bipbridge CLI not found for post-switch verification")
    args = cli + ["rust-verify", "--config", str(config), "--check-search" if check_search else "--skip-search"]
    if backup_dir:
        args += ["--backup-dir", backup_dir]
    return runner.run(args, check=True, timeout=120)


def _parse_backup_dir(stdout: str) -> Optional[str]:
    for line in reversed((stdout or "").splitlines()):
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            doc = json.loads(line)
            if isinstance(doc, dict) and isinstance(doc.get("backup_dir"), str) and doc["backup_dir"].strip():
                return doc["backup_dir"].strip()
        except ValueError:
            continue
    return None


def _is_preexisting_hermes(home: Path) -> bool:
    """True when BipAgents was installed alongside the person's own existing Hermes (`existing-hermes.json`)."""
    rec = home / ".config" / "bipagents" / "existing-hermes.json"
    try:
        return bool(json.loads(rec.read_text(encoding="utf-8")).get("preexisting"))
    except (OSError, ValueError):
        return False


def _is_coexist_mode(home: Path) -> bool:
    """True when BipAgents runs side-by-side in 1.3 cohabitation mode (`coexist_hermes = true`, or Rust + preexisting Hermes)."""
    from . import bridgeconf
    cfg = home / ".config" / "bipagents" / "bridge.toml"
    if bridgeconf.coexist_hermes_enabled(cfg):
        return True
    return bridgeconf.rust_agent_enabled(cfg) and _is_preexisting_hermes(home)


def seed_coexist_memory_baseline(data_dir: Path, profile_dir: Path, agent_name: str) -> None:
    """A-1: fingerprint every existing MEMORY.md and USER.md entry at cohabitation switch/init time so
    everything already present (including what BipAgents 1.2 wrote through Hermes) is trusted, while only
    entries added or modified by Hermes afterwards count as 'read outside'."""
    import hashlib
    safe = "".join(c if (c.isalnum() or c in "-_") else "_" for c in agent_name)
    out_dir = data_dir / "coexist-authored"
    target = out_dir / f"{safe}.json"
    if target.is_file():
        return
    digests = []
    seen = set()
    for fname in ("MEMORY.md", "USER.md"):
        p = profile_dir / "memories" / fname
        if not p.is_file():
            continue
        try:
            text = p.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        for entry in text.split("\n§\n"):
            cleaned = entry.strip()
            if not cleaned:
                continue
            d = hashlib.sha256(cleaned.encode("utf-8")).hexdigest()
            if d not in seen:
                seen.add(d)
                digests.append(d)
    out_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
    tmp = target.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(digests), encoding="utf-8")
    os.chmod(tmp, 0o600)
    os.replace(tmp, target)


def seed_all_coexist_baselines(home: Path, config_path: Path) -> None:
    """Seed A-1 memory trust baselines for every agent configured in `bridge.toml`."""
    from . import bridgeconf
    try:
        doc = bridgeconf.tomllib.loads(config_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return
    data_dir = Path(os.path.expanduser(str(doc.get("data_dir") or (home / ".local" / "share" / "bipagents"))))
    h_cfg = doc.get("hermes") if isinstance(doc.get("hermes"), dict) else {}
    hub_home = Path(os.path.expanduser(str(h_cfg.get("home") or (home / ".hermes"))))
    hub_url = str(h_cfg.get("hub_url") or "").rstrip("/")
    agents = doc.get("agents") if isinstance(doc.get("agents"), dict) else {}
    for name, a_cfg in agents.items():
        if not isinstance(a_cfg, dict):
            continue
        if a_cfg.get("host_home"):
            pdir = Path(os.path.expanduser(str(a_cfg["host_home"])))
        elif a_cfg.get("hermes_home"):
            pdir = Path(os.path.expanduser(str(a_cfg["hermes_home"])))
        elif name == "default" or (hub_url and str(a_cfg.get("hermes_url") or "").rstrip("/") == hub_url):
            pdir = hub_home
        else:
            pdir = hub_home / "profiles" / name
        seed_coexist_memory_baseline(data_dir, pdir, name)


def _prefers_french(home: Path) -> bool:
    """Best-effort UI language detection (FR vs EN) from bridge.toml or locale env.
    Defaults to English when locale env is unset/empty (POSIX/C locale)."""
    cfg = home / ".config" / "bipagents" / "bridge.toml"
    try:
        text = cfg.read_text(encoding="utf-8")
        if re.search(r'(?m)^\s*language\s*=\s*"en\b', text):
            return False
        if re.search(r'(?m)^\s*language\s*=\s*"fr\b', text):
            return True
    except OSError:
        pass
    lang = (os.environ.get("LC_ALL") or os.environ.get("LC_MESSAGES") or os.environ.get("LANG") or "").lower()
    return lang.startswith("fr")


def is_offer_place(home: Path) -> bool:
    """True for any place of the all-included offer — unclaimed (`setup.json` present) OR claimed (`cloud = true` in
    `bridge.toml`, after pairing removes `setup.json`)."""
    from . import search as local_search
    return is_place(home) or local_search.is_offer_place(home)


def _cleanup_empty_default_profile(hermes_home: Path) -> None:
    """B3: remove a ghost empty `~/.hermes/profiles/default` folder if created by an earlier build."""
    import shutil
    import sqlite3

    ghost = hermes_home / "profiles" / "default"
    if not ghost.is_dir() or (ghost / "config.yaml").is_file():
        return
    db_path = ghost / "state.db"
    if db_path.is_file():
        try:
            conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
            try:
                count = conn.execute("SELECT COUNT(*) FROM messages").fetchone()[0]
            finally:
                conn.close()
            if count > 0:
                return
        except Exception:
            return
    # Only remove if no user files remain (allow empty memories/.prompt-day.json or empty state.db)
    allowed_names = {"state.db", "state.db-wal", "state.db-shm", "memories", ".prompt-day.json", "workspace"}
    for child in ghost.rglob("*"):
        if child.is_file() and child.name not in allowed_names:
            return
    shutil.rmtree(ghost, ignore_errors=True)


def switch_rust_keep_hermes(
    runner: hermes.Runner,
    home: Optional[Path] = None,
    *,
    say=print,
) -> str:
    """Explicit opt-in cohabitation switch (`bipagents switch-rust --keep-hermes`, 1.3):
    0. Guardrail C4: refuse on offer places (`cloud = true` / `setup.json`) AND when no preexisting Hermes exists.
    1. Backs up `bridge.toml` + Hermes state FIRST (fail-closed if backup fails).
    2. Ensures local SearXNG is ready.
    3. Cleans BipAgents 1.2's `mcp_servers.bipagents*` additions from `~/.hermes/config.yaml` via
       `existing.clean_profiles` WITHOUT EVER stopping, restarting, or altering the person's own Hermes.
    4. Sets `[hermes] rust_agent = true` and `coexist_hermes = true` in `bridge.toml`.
    5. Restarts ONLY `bipbridge` and verifies live (`rust-verify`); rolls back `bridge.toml` on any error
       while keeping the person's Hermes completely untouched!"""
    import platform
    from . import bridgeconf, drain, existing, rustbridge, search as local_search

    home = home or Path.home()
    config = home / ".config" / "bipagents" / "bridge.toml"
    if not config.is_file():
        return "no bridge config"

    # C4: refuse cohabitation on offer places OR accounts without a preexisting personal Hermes (including --dry-run!).
    if is_offer_place(home):
        raise NotYet(
            "La cohabitation avec un Hermes personnel n'est pas autorisée sur une place de l'offre."
            if _prefers_french(home)
            else "Side-by-side mode (--keep-hermes) is not allowed on an offer place."
        )
    if not _is_preexisting_hermes(home):
        raise NotYet(
            "Aucun Hermes personnel préexistant n'a été trouvé sur ce compte : `--keep-hermes` s'utilise uniquement à côté de ton propre Hermes."
            if _prefers_french(home)
            else "No preexisting personal Hermes found on this account: --keep-hermes is only for installs added alongside your own Hermes."
        )

    if runner.dry:
        local_search.ensure_local_search(home, system_service=False, dry=True, runner=runner, say=lambda _: None)
        runner.log.append(f"bipbridge rust-migrate --config {config}")
        runner.log.append("restore ~/.hermes/config.yaml as before BipAgents (keeping your Hermes running)")
        runner.log.append(f"write {config} (rust_agent = true, coexist_hermes = true)")
        runner.log.append(f"bipbridge rust-verify --config {config}")
        return (
            "Activerait le moteur autonome BipAgents à côté de ton Hermes (ton Hermes reste allumé, ses réglages remis comme avant BipAgents)."
            if _prefers_french(home)
            else "would enable BipAgents standalone engine side by side with your own Hermes (your Hermes stays running, settings restored as before BipAgents)"
        )

    with update_lock(home):
        search_res = local_search.ensure_local_search(
            home, system_service=False, dry=False, runner=runner, say=lambda _: None
        )
        cli = rustbridge.cli(home)
        if not cli:
            raise NotYet("bipbridge CLI not found")

        from . import rust_sandbox
        rust_sandbox.prepare(runner, home, hermes.sandbox_runtime(), say=say, coexist=True)

        # 1. Backup FIRST (fail-closed)
        mig_out = runner.run(cli + ["rust-migrate", "--config", str(config)], check=True)
        backup_dir = _parse_backup_dir(mig_out)

        # 2. Clean 1.2's additions from `~/.hermes/config.yaml` WITHOUT touching or stopping their Hermes process!
        rec_path = home / ".config" / "bipagents" / existing.RECORD
        if rec_path.is_file():
            try:
                rec_data = json.loads(rec_path.read_text(encoding="utf-8"))
                h_home = Path(rec_data.get("home") or (home / ".hermes"))
                snaps = home / ".config" / "bipagents" / existing.SNAPSHOT
                existing.clean_profiles(runner, h_home, rec_data, snaps if snaps.is_dir() else None)
                _cleanup_empty_default_profile(h_home)
            except Exception as exc:
                say(f"note: could not restore older 1.2 config entries ({exc}); leaving your Hermes files as they are")

        # 2.5 (A-1): Capture memory trust baseline at the exact moment of switch into cohabitation so
        # pre-existing entries (including what BipAgents 1.2 wrote) are trusted and only later Hermes edits taint.
        seed_all_coexist_baselines(home, config)

        # 3. Flip bridge.toml to Rust + coexist_hermes (NEVER stopping their Hermes!) and verify live.
        drain.until_quiet(what="bridge")
        try:
            from . import hermes_auto
            hermes_auto.choose(False, runner, home)
            bridgeconf.set_coexist_hermes(config, True)
            bridgeconf.set_rust_agent(config, True)
            rustbridge.restart(home)
            check_search = search_res.get("status") not in ("skipped", "failed")
            verify_rust_switch(runner, home, config, check_search=check_search, backup_dir=backup_dir)
        except Exception as exc:
            try:
                bridgeconf.set_rust_agent(config, False)
                bridgeconf.set_coexist_hermes(config, False)
                rustbridge.restart(home)
            except Exception:
                pass
            raise NotYet(f"cohabitation switch failed and rolled back cleanly ({exc})") from exc
        finally:
            drain.done()

        rel_key = _release_cap_key()
        _write_rust_switch_state(home, "ok", backup_dir=backup_dir, attempts=0, bridge_release=rel_key, finalized=False)
        _run_finalize(runner, home, config, cli, backup_dir, rel_key)
        mark([RUST_AGENT], runner)
        return (
            "BipAgents tourne maintenant avec son moteur autonome à côté de ton Hermes : "
            "ton Hermes n'a pas été arrêté et ses fichiers sur disque ont été remis comme avant BipAgents "
            "(sa passerelle les relira automatiquement à son prochain redémarrage)."
            if _prefers_french(home)
            else "BipAgents now runs its standalone engine side by side with your Hermes: "
                 "your Hermes was never stopped and its files on disk were restored as before BipAgents "
                 "(its gateway will pick them up automatically on its next restart)."
        )


def switch_to_rust_agent(runner: hermes.Runner, home: Path) -> str:
    """Zero-loss, fail-closed automatic switch from Hermes Gateway to BipAgents' single-binary Rust agent runtime
    (Alex 11/12: part of the normal 1.3 update for every offer place and standard home install).

    Guarantees (B1/B2/D1-D7 — never leaves a place half-migrated):
    1. Exclusive update lock (`update_lock`, D7) prevents concurrent updates racing on the switch.
    2. Backup FIRST (`bipbridge rust-migrate`, check=True): if backup/vault merge fails, `bridge.toml` and Hermes
       gateways are untouched, Hermes is aligned to local SearXNG (zero keyless fallback), a short path-free cause
       is recorded in `rust-switch.json` for Kerfy (D4), and `NotYet` is raised so the migration is not marked done.
    3. Records `state="switching"` + `backup_dir` BEFORE flipping `rust_agent = true` (B1): if the process dies
       abruptly (SIGKILL/OOM/Ctrl-C) right after the flip, the next update sees `state != "ok"` and ALWAYS runs
       `rust-verify` (or rolls back if it fails) instead of silently marking the migration done!
    4. Post-switch verification (`verify_rust_switch`, timeout 120 s): checks live Rust bridge `/health` +
       `/v1/engine/probe` (real short turn), non-ghost conversations, vault, tools, and search.
    5. On SUCCESS: calls `bipbridge rust-migrate --finalize` (purges legacy Hermes cards and deletes temporary
       backup directory so no secrets linger — D5/D6) and writes `state="ok"`.
    6. On ANY failure after backup: runs unbreakable `rollback_rust_agent` (re-enables Hermes gateways FIRST,
       each step in its own `try`, NEVER raises — B2), records clean error for Kerfy, and raises `NotYet`."""
    import platform
    from . import bridgeconf, drain, rustbridge, search as local_search

    config = home / ".config" / "bipagents" / "bridge.toml"
    if not config.is_file():
        return "no bridge config"
    if os.environ.get("BIPAGENTS_KEEP_HERMES") == "1":
        raise NotYet("kept on Hermes (BIPAGENTS_KEEP_HERMES=1)")
    if _is_preexisting_hermes(home):
        from .coexist_notice import notice
        raise NotYet(notice(home))

    if runner.dry:
        search_res = local_search.ensure_local_search(
            home, system_service=False, dry=True, runner=runner, say=lambda _: None
        )
        runner.log.append(f"bipbridge rust-migrate --config {config}")
        runner.log.append(f"write {config} (rust_agent = true)")
        _stop_hermes_gateways(runner, home, platform.system(), os.getuid())
        runner.log.append(f"bipbridge rust-verify --config {config} --check-search")
        runner.log.append(f"bipbridge rust-migrate --finalize --config {config}")
        search_note = f"; {search_res['message']}" if search_res.get("message") else ""
        return f"switched to single-binary Rust agent runtime (backup saved, Hermes gateways disabled){search_note}"

    with update_lock(home):
        prev = _read_rust_switch_state(home)
        if prev.get("state") in ("rolling_back", "rolled_back"):
            raise NotYet("The operator requested a return to Hermes. Automatic Rust switch disabled.")
        rel_key = _release_cap_key()
        prev_attempts = int(prev.get("attempts") or 0) if (prev.get("bridge_release") or "") == rel_key else 0
        prev_at = int(prev.get("at") or 0)
        already = bridgeconf.rust_agent_enabled(config)

        # Backoff after repeated failures on the same bridge release (unless recovering an interrupted switch or forced)
        if (
            not already
            and prev.get("state") == "failed"
            and prev_attempts >= RUST_SWITCH_MAX_ATTEMPTS
            and (int(time.time()) - prev_at) < RUST_SWITCH_COOLDOWN_SECONDS
            and os.environ.get("BIPAGENTS_FORCE_RUST_SWITCH") != "1"
        ):
            raise NotYet(
                f"rust switch paused after {prev_attempts} failures ({prev.get('error') or 'see logs'}); "
                "will retry after 24h or on the next bridge release"
            )

        # 1. Ensure local SearXNG BEFORE switching (works on Linux Podman, Linux without Podman, AND macOS!).
        search_res = local_search.ensure_local_search(
            home, system_service=False, dry=False, runner=runner, say=lambda _: None
        )
        offer_place = is_offer_place(home)
        search_ok = search_res.get("status") in local_search.SEARCH_OK_STATUSES
        search_port = search_res.get("port") if isinstance(search_res.get("port"), int) else None
        # D1: on an offer place (claimed OR unclaimed), NEVER switch to Rust unless the shared server-wide SearXNG
        # actually responds (fail closed with NotYet instead of switching with `--skip-search`!).
        search_unhealthy = not search_ok
        if offer_place and search_unhealthy and not already:
            issue = search_res.get("issue") or search_res.get("message") or "server search missing"
            clean = _clean_switch_error("search", RuntimeError(str(issue)))
            _write_rust_switch_state(
                home, "failed", phase="search", error=clean, attempts=prev_attempts + 1, bridge_release=rel_key
            )
            raise NotYet(clean)

        # B1: `already` ONLY skips `rust-verify` if `rust-switch.json` explicitly recorded `state == "ok"`!
        if already and prev.get("state") == "ok":
            _stop_hermes_gateways(runner, home, platform.system(), os.getuid())
            # N4/N9: if previous `--finalize` failed or was interrupted, retry it now!
            retry_pending_finalize(runner, home)
            search_note = f"; {search_res['message']}" if search_res.get("message") else ""
            return f"already on single-binary Rust agent runtime{search_note}"

        cli = rustbridge.cli(home)
        if not cli:
            clean = _clean_switch_error("backup", RuntimeError("bipbridge CLI not found"))
            if search_ok:
                try:
                    local_search.configure_hermes_local_search(home, port=search_port, dry=False, runner=runner)
                except Exception:
                    pass
            _write_rust_switch_state(
                home, "failed", phase="backup", error=clean, attempts=prev_attempts + 1, bridge_release=rel_key
            )
            raise NotYet(clean)

        # Fetch before draining. An unavailable default must not weaken any existing container requirement.
        if not offer_place:
            from . import rust_sandbox
            rust_sandbox.prepare(runner, home, hermes.sandbox_runtime())

        drain.until_quiet(what="gateways")
        drain.until_quiet(what="bridge")
        backup_dir: Optional[str] = prev.get("backup_dir") if isinstance(prev.get("backup_dir"), str) else None
        switched_or_stopped = already
        try:
            if not already:
                # 2. BACKUP FIRST (fail-closed: nothing touched if backup or vault merge fails!)
                try:
                    mig_out = runner.run(cli + ["rust-migrate", "--config", str(config)], check=True)
                    backup_dir = _parse_backup_dir(mig_out)
                except Exception as exc:
                    clean = _clean_switch_error("backup", exc)
                    if search_ok:
                        try:
                            local_search.configure_hermes_local_search(home, port=search_port, dry=False, runner=runner)
                        except Exception:
                            pass
                    _write_rust_switch_state(
                        home, "failed", phase="backup", error=clean, attempts=prev_attempts + 1, bridge_release=rel_key
                    )
                    raise NotYet(clean) from exc

            # 3. Mark `state="switching"` BEFORE flipping config (B1), then flip, stop gateways, restart, and verify!
            try:
                _write_rust_switch_state(
                    home,
                    "switching",
                    phase="switching",
                    backup_dir=backup_dir,
                    attempts=prev_attempts + 1,
                    bridge_release=rel_key,
                )
                switched_or_stopped = True
                if not already:
                    bridgeconf.set_rust_agent(config, True)
                _stop_hermes_gateways(runner, home, platform.system(), os.getuid())
                rustbridge.restart(home)
                # Search is now available everywhere (Podman on Linux, direct Python venv on Mac & Linux without Podman).
                # D1: an offer place (claimed or unclaimed) ALWAYS verifies search — NEVER `--skip-search`!
                check_search = offer_place or search_res.get("status") not in ("skipped", "failed", "shared_system_unhealthy")
                verify_rust_switch(runner, home, config, check_search=check_search, backup_dir=backup_dir)
            except Exception as exc:
                clean = _clean_switch_error("verify", exc)
                rb_ok = True
                if switched_or_stopped:
                    # N5: NEVER write SEARXNG_URL on rollback if local SearXNG was not healthy or failed verify!
                    searx_usable = search_ok and ("searxng" not in str(exc).lower())
                    import inspect
                    if "configure_search" in inspect.signature(rollback_rust_agent).parameters:
                        rollback_rust_agent(runner, home, configure_search=searx_usable, search_port=search_port)
                    else:
                        rollback_rust_agent(runner, home)
                    try:
                        rb_ok = not bridgeconf.rust_agent_enabled(config)
                    except OSError:
                        rb_ok = False
                _write_rust_switch_state(
                    home,
                    "failed",
                    phase="verify" if rb_ok else "rollback",
                    error=clean,
                    rolled_back=rb_ok,
                    backup_dir=backup_dir,
                    attempts=prev_attempts + 1,
                    bridge_release=rel_key,
                )
                if not rb_ok:
                    raise NotYet(f"rollback to Hermes could not be confirmed ({clean})") from exc
                raise NotYet(f"rolled back to Hermes ({clean})") from exc
        finally:
            drain.done()

        # N9 + N4: record `state = "ok", finalized = False` BEFORE `--finalize` deletes temporary backups!
        # That way a crash during `--finalize` NEVER rolls back a verified healthy Rust place, and a failed
        # `--finalize` is automatically retried on every subsequent update until it succeeds.
        _write_rust_switch_state(
            home, "ok", backup_dir=backup_dir, attempts=0, bridge_release=rel_key, finalized=False
        )
        # A later rollback needs Hermes' original environments, dependency locks and plugins.
        _run_finalize(runner, home, config, cli, backup_dir, rel_key)
        search_note = f"; {search_res['message']}" if search_res.get("message") else ""
        return f"switched to single-binary Rust agent runtime (backup saved, verified, Hermes gateways disabled){search_note}"


def _stop_hermes_gateways(runner: hermes.Runner, home: Path, system: str, uid: int) -> None:
    # 1.3 Cohabitation Guardrail #4: NEVER stop the person's own pre-existing Hermes gateways!
    if _is_preexisting_hermes(home):
        return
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


def _restore_space_units(home: Path, config: Path, system: str, warnings: List[str]) -> None:
    """Rust creates a project space without a gateway. Restore only missing managed services.

    Use the *current* agents, not a pre-switch backup. The space root, not its profile, owns
    the gateway port and route (spaces.rs). Existing units and custom launchers stay in charge.
    """
    import shlex
    import tempfile
    from . import stack

    doc = bridgeconf.tomllib.loads(config.read_text(encoding="utf-8"))
    settings = doc.get("hermes", {})
    if (settings.get("rust_agent") or settings.get("coexist_hermes") or _is_preexisting_hermes(home)
            or doc.get("spaces", {}).get("start")):
        return
    binary = Path(settings.get("bin") or home / ".local/bin/hermes").expanduser()
    mac = system == "Darwin"
    folder = home / ("Library/LaunchAgents" if mac else ".config/systemd/user")
    for raw, agent in doc.get("agents", {}).items():
        if not isinstance(agent, dict) or not agent.get("space"):
            continue
        name = raw.strip().lower()
        if not re.fullmatch(r"[a-z0-9][a-z0-9_-]*", name):
            warnings.append("invalid space name")
            continue
        label = f"io.github.bipagents.space.{name}" if mac else f"bipagents-space-{name}"
        path = folder / (label + (".plist" if mac else ".service"))
        # Stage a new LaunchAgent like one disabled by the switch, so the same loop restores both.
        target = path.with_suffix(".plist.disabled-for-rust") if mac else path
        if os.path.lexists(path) or os.path.lexists(target):
            continue
        try:
            space = Path(agent["space"]).expanduser()
            if not space.is_absolute() or not space.is_dir() or not binary.is_absolute() or not binary.is_file():
                warnings.append(f"{name}: space or Hermes executable missing")
                continue
            env = {"HERMES_HOME": str(space), "PYTHONUNBUFFERED": "1",
                   "PATH": f"{home}/.local/bin:" + ("/opt/homebrew/bin:" if mac else "") + "/usr/local/bin:/usr/bin:/bin"}
            if mac:
                log = home / "Library/Logs" / f"bipagents-space-{name}.log"
                log.parent.mkdir(parents=True, exist_ok=True)
                content = stack.launchd_plist(label, [str(binary), "gateway", "run"], space, env, log)
            else:
                if any(c in str(part) for part in (home, space, binary) for c in "\r\n"):
                    raise ValueError("invalid service path")
                exe = shlex.quote(str(binary).replace("%", "%%").replace("$", "$$"))
                env = {k: v.replace("%", "%%").replace(" ", r"\x20") for k, v in env.items()}
                content = stack.systemd_unit(f"BipAgents space of {name} (Hermes gateway)", [exe, "gateway", "run"],
                                             Path(str(space).replace("%", "%%")), env, privileges=False)
            folder.mkdir(parents=True, exist_ok=True)
            # Publish the entire file or nothing, never replace an administrator's service.
            with tempfile.NamedTemporaryFile(dir=folder) as temp:
                temp.write(content.encode())
                temp.flush()
                os.fsync(temp.fileno())
                os.link(temp.name, target)
        except (OSError, ValueError, TypeError) as exc:
            warnings.append(f"space {name}: {exc}")


def rollback_rust_agent(
    runner: hermes.Runner,
    home: Path,
    *,
    configure_search: Optional[bool] = None,
    search_port: Optional[int] = None,
) -> str:
    """Distinguish an operator rollback from recovery of an unsuccessful automatic switch."""
    from . import conversations
    config = home / ".config/bipagents/bridge.toml"
    if runner.dry or not config.is_file():
        return _rollback_engine(runner, home, configure_search, search_port)
    try:
        with update_lock(home):
            offline = conversations.before_engine_rollback(runner, home, config)
            previous = _read_rust_switch_state(home)
            # A failed switch uses its own retry/backoff journal. Only an intentional return
            # from a working engine must survive the next release and an interrupted rollback.
            manual = previous.get("state") in ("ok", "rolling_back", "rolled_back") or offline
            if manual:
                _write_rust_switch_state(home, "rolling_back", phase="operator")
                if _read_rust_switch_state(home).get("state") != "rolling_back":
                    return "Cannot record the requested engine rollback. No engine changed."
            guard = conversations.stopped(config) if offline else contextlib.nullcontext()
            with guard:
                result = _rollback_engine(runner, home, configure_search, search_port, offline=offline)
            if manual and conversations._settings(config).get("hermes", {}).get("rust_agent") is False:
                _write_rust_switch_state(home, "rolled_back", phase="operator", rolled_back=True)
                if _read_rust_switch_state(home).get("state") != "rolled_back":
                    return "Hermes restored. Cannot confirm the rollback journal."
            return result
    except NotYet as exc:
        return f"Engine rollback blocked. {exc}"
    except Exception:
        return "Engine rollback not confirmed. Check the bridge and the switch journal."


def _rollback_engine(runner, home: Path, configure_search, search_port, *, offline=False) -> str:
    """Restore the gateways only after verifying the engine on disk. A migrated place
    requires a successful CLI rollback under bridge exclusion, even on disk-full errors."""
    import platform
    from . import bridgeconf, rustbridge, search as local_search

    config = home / ".config" / "bipagents" / "bridge.toml"
    if not config.is_file():
        return "no bridge config"

    warnings: List[str] = []

    # 1. Flip `rust_agent = false` FIRST atomically (N3: NEVER start Hermes gateways while `bridge.toml`
    #    still says `rust_agent = true`, otherwise TWO engines run and write `state.db` simultaneously!).
    flipped_to_hermes = True
    if not runner.dry:
        try:
            cli = rustbridge.cli(home)
            if cli:
                runner.run(cli + ["rust-migrate", "--rollback", "--config", str(config)], check=True)
        except Exception:
            if offline:
                raise NotYet("The bridge refused the engine rollback.") from None
        # Never treat a missing, invalid or overridden config as a verified flip after migration.
        if offline:
            from .conversations import _settings
            if _settings(config).get("hermes", {}).get("rust_agent") is not False:
                raise NotYet("The bridge did not confirm the engine rollback.")
        # N15 fallback is only for legacy places and failed initial switches.
        try:
            still_rust = bridgeconf.rust_agent_enabled(config)
        except Exception as exc:
            still_rust = True
            warnings.append(f"read bridge.toml: {exc}")
        if still_rust:
            if offline:
                raise NotYet("The Rust engine is still enabled.")
            try:
                bridgeconf.set_rust_agent(config, False)
            except Exception as exc:
                warnings.append(f"bridge.toml: {exc}")
        # Confirm on disk that `rust_agent` is actually False before starting Hermes gateways!
        try:
            flipped_to_hermes = not bridgeconf.rust_agent_enabled(config)
        except Exception as exc:
            flipped_to_hermes = False
            warnings.append(f"verify bridge.toml: {exc}")
        if not flipped_to_hermes:
            warnings.append("rust_agent could not be flipped to false; keeping Hermes gateways stopped")
        # 2. Unmark RUST_AGENT so future updates re-verify or retry
        try:
            unmark([RUST_AGENT])
        except Exception as exc:
            warnings.append(f"unmark: {exc}")
    else:
        runner.log.append(f"write {config} (rust_agent = false)")

    # 3. ONLY IF `rust_agent` is confirmed False: re-enable & start ALL Hermes gateways (B2 + N3).
    #    If flipping failed (e.g. full disk / read-only FS), ensure Hermes gateways stay stopped so two
    #    engines never run side-by-side; the next update sees `state != "ok"` and re-verifies.
    if flipped_to_hermes:
        if not runner.dry:
            try:
                _restore_space_units(home, config, platform.system(), warnings)
            except Exception as exc:
                warnings.append(f"space units: {exc}")
        try:
            if platform.system() == "Darwin":
                agents_dir = home / "Library" / "LaunchAgents"
                if agents_dir.is_dir():
                    for disabled in sorted(agents_dir.glob("io.github.bipagents.*.plist.disabled-for-rust")):
                        plist = disabled.with_name(disabled.name.removesuffix(".disabled-for-rust"))
                        if plist.name.startswith("io.github.bipagents.space.") and os.path.lexists(plist):
                            continue  # preserve an administrator's replacement for the disabled space
                        runner.log.append(f"rename {disabled} -> {plist}")
                        if not runner.dry:
                            try:
                                disabled.rename(plist)
                            except OSError as exc:
                                warnings.append(f"rename {plist.name}: {exc}")
                        try:
                            runner.run(["launchctl", "bootstrap", f"gui/{os.getuid()}", str(plist)], check=False)
                        except Exception as exc:
                            warnings.append(f"bootstrap {plist.name}: {exc}")
            else:
                units_dir = home / ".config" / "systemd" / "user"
                to_start: List[str] = []
                for unit_name in ("hermes-gateway.service", "bipagents-hermes.service"):
                    if (units_dir / unit_name).is_file():
                        to_start.append(unit_name)
                if units_dir.is_dir():
                    to_start += [p.name for p in sorted(units_dir.glob("bipagents-space-*.service"))]
                try:
                    runner.run(["systemctl", "--user", "daemon-reload"], check=False)
                except Exception as exc:
                    warnings.append(f"daemon-reload: {exc}")
                for u in to_start:
                    try:
                        runner.run(["systemctl", "--user", "enable", "--now", u], check=False)
                    except Exception as exc:
                        warnings.append(f"start {u}: {exc}")
        except Exception as exc:
            warnings.append(f"gateways: {exc}")
    else:
        try:
            _stop_hermes_gateways(runner, home, platform.system(), os.getuid())
        except Exception as exc:
            warnings.append(f"stop gateways: {exc}")

    # 4. Align Hermes to local SearXNG with zero keyless fallback ONLY when our local SearXNG actually responds (N5).
    if configure_search is not False:
        try:
            local_search.configure_hermes_local_search(
                home,
                port=search_port,
                dry=runner.dry,
                runner=runner,
                require_healthy=(configure_search is None),
            )
        except Exception as exc:
            warnings.append(f"hermes search config: {exc}")

    # 5. Restart bridge so it talks to Hermes again (only when flip succeeded or dry)
    if not runner.dry and flipped_to_hermes and not offline:
        try:
            rustbridge.restart(home)
        except Exception as exc:
            warnings.append(f"bridge restart: {exc}")

    if warnings:
        return (
            "rolled back to Hermes Gateway with warnings "
            f"({'; '.join(warnings)[:120]})"
        )
    return "rolled back to Hermes Gateway (rust_agent = false, local SearXNG configured, Hermes gateways re-enabled)"


def retry_stuck_rust_rollback(runner: hermes.Runner, home: Path, *, now: Optional[float] = None) -> str:
    """N15: finish a rollback that previously failed to flip `bridge.toml` (e.g. ENOSPC during wave) OR was killed
    mid-rollback after flipping `rust_agent = false` but before re-enabling Hermes gateways and restarting the bridge.
    Capped at `RUST_ROLLBACK_RETRY_MAX` retries per `RUST_ROLLBACK_RETRY_COOLDOWN` window so a permanently
    unwritable disk never loops endlessly every heartbeat round."""
    from . import bridgeconf

    config = home / ".config" / "bipagents" / "bridge.toml"
    if not config.is_file():
        return "no stuck rollback"
    prev = _read_rust_switch_state(home)
    if prev.get("state") != "failed" or prev.get("phase") != "rollback" or prev.get("rolled_back") is True:
        return "no stuck rollback"
    now_ts = int(time.time() if now is None else now)
    prev_retries = int(prev.get("rollback_retries") or 0)
    prev_retry_at = int(prev.get("rollback_retry_at") or 0)
    if prev_retries >= RUST_ROLLBACK_RETRY_MAX and (now_ts - prev_retry_at) < RUST_ROLLBACK_RETRY_COOLDOWN:
        return f"rollback retry paused after {prev_retries} attempts (cooldown {RUST_ROLLBACK_RETRY_COOLDOWN}s)"
    next_retries = 1 if (prev_retries >= RUST_ROLLBACK_RETRY_MAX and (now_ts - prev_retry_at) >= RUST_ROLLBACK_RETRY_COOLDOWN) else prev_retries + 1
    with update_lock(home):
        cur = _read_rust_switch_state(home)
        if cur.get("state") != "failed" or cur.get("phase") != "rollback" or cur.get("rolled_back") is True:
            return "no stuck rollback"
        msg = rollback_rust_agent(runner, home)
        if not bridgeconf.rust_agent_enabled(config):
            _write_rust_switch_state(
                home,
                "failed",
                phase="verify",
                error=str(prev.get("error") or "verify: rolled back on retry"),
                rolled_back=True,
                backup_dir=prev.get("backup_dir") if isinstance(prev.get("backup_dir"), str) else None,
                attempts=int(prev.get("attempts") or 1),
                bridge_release=str(prev.get("bridge_release") or ""),
                rollback_retries=0,
            )
            return f"recovered stuck rollback: {msg}"
        _write_rust_switch_state(
            home,
            "failed",
            phase="rollback",
            error=str(prev.get("error") or "rollback still blocked"),
            rolled_back=False,
            backup_dir=prev.get("backup_dir") if isinstance(prev.get("backup_dir"), str) else None,
            attempts=int(prev.get("attempts") or 1),
            bridge_release=str(prev.get("bridge_release") or ""),
            rollback_retries=next_retries,
            rollback_retry_at=now_ts,
        )
        return f"rollback still blocked ({next_retries}/{RUST_ROLLBACK_RETRY_MAX}): {msg}"


def pocket_on_demand(runner: hermes.Runner, home: Path) -> str:
    """1.3 (Alex 11/12): load Pocket voices only on demand (socket activation + `--idle-exit 300`, 0 MB at rest).
    - Sets `[pocket] on_demand = true` in `bridge.toml` when Pocket uses loopback (so `/health` never wakes Pocket).
    - If this account runs Pocket (`bipagents-pocket.service` on Linux or `io.github.bipagents.pocket.plist` on macOS),
      migrates its unit to socket activation preserving all existing flags (`--onnx`, `--voices`, `--languages`, etc.)."""
    import platform
    import plistlib
    import shlex
    from . import bridgeconf
    from .stack import POCKET_IDLE_EXIT, POCKET_PORT, launchd_plist, pocket_on_demand_unit, pocket_socket, pocket_threads

    config = home / ".config" / "bipagents" / "bridge.toml"
    notes: List[str] = []
    if config.is_file():
        if runner.dry:
            runner.log.append(f"write {config} ([pocket] on_demand = true)")
        else:
            bridgeconf.set_pocket_on_demand(config, True)
        notes.append("bridge.toml on_demand=true")

    def _with_on_demand_flags(argv: List[str]) -> Tuple[List[str], int]:
        out = list(argv)
        port = POCKET_PORT
        if "--port" in out:
            idx = out.index("--port")
            if idx + 1 < len(out) and out[idx + 1].isdigit():
                port = int(out[idx + 1])
        if "--threads" in out:
            idx = out.index("--threads")
            if idx + 1 < len(out):
                out[idx + 1] = str(pocket_threads())
        elif "--onnx" in out:
            out += ["--threads", str(pocket_threads())]
        if "--keep" not in out:
            out += ["--keep", "none"]
        if "--idle-exit" in out:
            idx = out.index("--idle-exit")
            if idx + 1 < len(out):
                out[idx + 1] = str(POCKET_IDLE_EXIT)
        else:
            out += ["--idle-exit", str(POCKET_IDLE_EXIT)]
        return out, port

    if platform.system() == "Darwin":
        plist = home / "Library" / "LaunchAgents" / "io.github.bipagents.pocket.plist"
        if plist.is_file():
            try:
                raw = plistlib.loads(plist.read_bytes())
                prog = [str(x) for x in raw.get("ProgramArguments", [])]
            except Exception:
                prog = []
            if prog and any("pocket_server.py" in a for a in prog):
                new_prog, port = _with_on_demand_flags(prog)
                workdir = Path(str(raw.get("WorkingDirectory") or (REPO / "pocket")))
                env = {str(k): str(v) for k, v in (raw.get("EnvironmentVariables") or {"PYTHONUNBUFFERED": "1"}).items()}
                log_path = Path(str(raw.get("StandardOutPath") or (home / "Library" / "Logs" / "bipagents-pocket.log")))
                content = launchd_plist(
                    "io.github.bipagents.pocket", new_prog, workdir, env, log_path,
                    run_at_load=False, keep_alive=False, socket_port=port,
                )
                runner.log.append(f"write {plist}")
                if not runner.dry:
                    plist.write_text(content, encoding="utf-8")
                runner.run(["launchctl", "bootout", f"gui/{os.getuid()}/io.github.bipagents.pocket"], check=False)
                runner.run(["launchctl", "bootstrap", f"gui/{os.getuid()}", str(plist)], check=False)
                notes.append(f"macOS launchd socket 127.0.0.1:{port} (idle-exit {POCKET_IDLE_EXIT}s)")
    else:
        units_dir = home / ".config" / "systemd" / "user"
        svc = units_dir / "bipagents-pocket.service"
        if svc.is_file():
            text = svc.read_text(encoding="utf-8", errors="ignore")
            exec_line = next((ln.split("=", 1)[1].strip() for ln in text.splitlines() if ln.startswith("ExecStart=")), "")
            workdir_line = next((ln.split("=", 1)[1].strip() for ln in text.splitlines() if ln.startswith("WorkingDirectory=")), str(REPO / "pocket"))
            if "pocket_server.py" in exec_line:
                new_prog, port = _with_on_demand_flags(shlex.split(exec_line))
                sock_label, sock_path, sock_content = pocket_socket(home, port=port)
                svc_content = pocket_on_demand_unit(new_prog, Path(workdir_line))
                runner.log.append(f"write {sock_path}")
                runner.log.append(f"write {svc}")
                if not runner.dry:
                    sock_path.parent.mkdir(parents=True, exist_ok=True)
                    sock_path.write_text(sock_content, encoding="utf-8")
                    svc.write_text(svc_content, encoding="utf-8")
                runner.run(["systemctl", "--user", "daemon-reload"], check=False)
                runner.run(["systemctl", "--user", "disable", "--now", "bipagents-pocket.service"], check=False)
                runner.run(["systemctl", "--user", "enable", "--now", sock_label], check=False)
                notes.append(f"systemd socket 127.0.0.1:{port} (idle-exit {POCKET_IDLE_EXIT}s)")

    return "Pocket on-demand: " + (", ".join(notes) if notes else "nothing to change")


OFFER_CARDS_ON = "2026-11-18-offer-cards-on"
HERMES_AUTO_UPDATE = "2026-12-08-hermes-auto-update"
BRIDGE_ARENAS = "2026-12-20-bridge-arenas"
BRIDGE_DOOR = "2026-12-09-bridge-door"
BACKUP_CLEANUP = "2026-12-17-backup-cleanup"
BACKUP_SLICE = "2026-12-09-backup-slice"
BACKUP_START_TIMEOUT = "2026-12-01-backup-start-timeout"
RUST_AGENT = "2026-12-10-rust-agent"
POCKET_ON_DEMAND = "2026-12-11-pocket-on-demand"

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
    (POCKET_ON_DEMAND, pocket_on_demand),
    (RUST_AGENT, switch_to_rust_agent),
    (BACKUP_CLEANUP, backup_cleanup),
    (BRIDGE_ARENAS, bridge_arenas),
]

# BipAgents' own settings (bridge.toml, its backup units, its service), never the person's Hermes: applied on an
# install over their own Hermes too.
BRIDGE_ONLY = {"2026-11-04-push-relay-service", "2026-11-12-push-service-everywhere", "2026-11-18-offer-cards-on",
               BACKUP_START_TIMEOUT, "2026-12-01-podman-units", HERMES_AUTO_UPDATE, BRIDGE_DOOR, BACKUP_SLICE,
               POCKET_ON_DEMAND, BACKUP_CLEANUP, BRIDGE_ARENAS}


def _read_state_doc() -> Dict[str, object]:
    try:
        doc = json.loads(STATE.read_text(encoding="utf-8"))
        return doc if isinstance(doc, dict) else {}
    except (OSError, ValueError):
        return {}


def _write_state_doc(doc: Dict[str, object]) -> None:
    """Atomically write `migrations.json` (tmp + fsync + replace) so ENOSPC never truncates `done` (N5)."""
    STATE.parent.mkdir(parents=True, exist_ok=True)
    tmp = STATE.with_name(f".{STATE.name}.{os.getpid()}.tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o644)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(json.dumps(doc, indent=2) + "\n")
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp, STATE)
    except BaseException:
        try:
            tmp.unlink(missing_ok=True)
        except OSError:
            pass
        raise


def done() -> List[str]:
    return list(_read_state_doc().get("done", []))


def mark(ids: List[str], runner: hermes.Runner) -> None:
    runner.log.append(f"write {STATE}")
    if runner.dry:
        return
    doc = _read_state_doc()
    doc["done"] = sorted(set(doc.get("done", [])) | set(ids))
    _write_state_doc(doc)


def unmark(ids: List[str]) -> None:
    """These ids to do again at the next update (a restore that couldn't apply what one sets: backup.py settle)."""
    if not STATE.is_file():
        return
    doc = _read_state_doc()
    doc["done"] = sorted(set(doc.get("done", [])) - set(ids))
    _write_state_doc(doc)


def pending() -> List[str]:
    finished = set(done())
    return [mid for mid, _ in MIGRATIONS if mid not in finished]


def run_steps(
    runner: hermes.Runner, home: Optional[Path] = None, own_hermes: bool = True
) -> List[Tuple[str, str]]:
    """The pending migrations, applied (or, on the person's own Hermes, only described).
    Returns a list of `(status, message)` tuples where `status` is `'ok'`, `'skipped'`, or `'failed'`."""
    home = home or Path.home()
    coexist = _is_coexist_mode(home)
    preexisting = _is_preexisting_hermes(home)
    steps: List[Tuple[str, str]] = []
    if coexist:
        # Repair existing 1.3 installs too, including a previous explicit "on".
        from . import hermes_auto
        if hermes_auto._read(home).get(hermes_auto.KEY) is not False:
            hermes_auto.choose(False, runner, home)
    warned_hermes_only = False
    for mid, apply in MIGRATIONS:
        if mid not in pending():
            continue
        if mid == RUST_AGENT and _read_rust_switch_state(home).get("state") == "rolled_back":
            steps.append(("skipped", "Hermes retained after operator rollback."))
            continue
        # B-n2 + C-n5: in cohabitation mode, NEVER propose or apply Hermes-only migrations (even if
        # `--apply-to-my-hermes` was passed!) and NEVER print the repeated Hermes-only notice.
        if coexist and (mid not in BRIDGE_ONLY or mid == HERMES_AUTO_UPDATE):
            continue
        if (not own_hermes or preexisting) and mid not in BRIDGE_ONLY:
            if mid == RUST_AGENT:
                from .coexist_notice import notice
                doc = _read_state_doc()
                if not doc.get("coexist_suggested"):
                    steps.append(("skipped", notice(home)))
                    if not runner.dry:
                        doc["coexist_suggested"] = True
                        _write_state_doc(doc)
            elif not warned_hermes_only:
                warned_hermes_only = True
                steps.append((
                    "skipped",
                    "Un réglage réservé à Hermes n'a pas été appliqué à ton propre Hermes."
                    if _prefers_french(home)
                    else "A Hermes-only setting was not applied to your own Hermes.",
                ))
            continue
        try:
            text = apply(runner, home)
        except NotYet as exc:
            steps.append(("failed", f"{mid}: {exc}"))
            continue
        mark([mid], runner)
        steps.append(("ok", text))
    # N4: even when RUST_AGENT is already marked done, retry `--finalize` on every update until it succeeds!
    if not runner.dry and RUST_AGENT in done():
        try:
            retry_pending_finalize(runner, home)
        except Exception:
            pass
    return steps


def run(runner: hermes.Runner, home: Optional[Path] = None, own_hermes: bool = True) -> List[str]:
    """The pending ones, applied (or, on the person's own Hermes, only described). Returns what each did."""
    return [text for _status, text in run_steps(runner, home=home, own_hermes=own_hermes)]


if __name__ == "__main__":
    if "--retry-rust-rollback" in sys.argv[1:]:
        print(retry_stuck_rust_rollback(hermes.Runner(), Path.home()))
