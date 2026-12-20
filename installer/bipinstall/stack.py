"""The rest of one person's install around Hermes: the bridge (its config and service) and the Bips' voices (Pocket,
one server per machine, shared: the first install brings it up, the next ones reuse it)."""
from __future__ import annotations

import json
import secrets
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional
from xml.sax.saxutils import escape

from .hermes import LAZY_OFF, Model, agent_url, profile_dir
from .ports import Ports, browser_ports

POCKET_PORT = 8098


@dataclass
class AgentEntry:
    name: str            # profile name (= key in the bridge config)
    display_name: str
    key: str             # its API_SERVER_KEY
    voice: Optional[str] = None
    root: bool = False   # the gateway's main profile (an existing Hermes), served at its root, not /p/<name>


# The publisher's push relay (relay/README.md, online since 11/2026, APNs + FCM): every install sends through it.
PUSH_SERVICE_URL = "https://push.bipagents.com"


@dataclass
class Install:
    repo: Path                       # the BipAgents checkout
    home: Path                       # this person's home
    ports: Ports
    tailnet_name: Optional[str]      # e.g. "box.tail1234.ts.net"
    lan_address: Optional[str]
    agents: List[AgentEntry] = field(default_factory=list)
    model: Optional[Model] = None
    # The publisher's push relay (relay/): the app registers there and gives this bridge a relay token.
    push_service_url: Optional[str] = None
    bridge_key: str = field(default_factory=lambda: secrets.token_urlsafe(32))
    pocket_url: str = f"http://127.0.0.1:{POCKET_PORT}"
    # The person's own voice model (voice_server.py): the bridge's `[voice_server]` lines, none for the Bips only.
    voice_server: List[str] = field(default_factory=list)
    # The agents' tools run in a sandbox: they cannot read the bridge's files, so it may keep credentials.
    isolated: bool = False
    # Each agent gets a visible browser of its own, in a container (browser/, bridge-rs/src/browsers.rs).
    browser: bool = False
    # An existing Hermes keeps its own API port (default: this install's block).
    hermes_port: Optional[int] = None
    # A server the app created (`--cloud`, cloud.py): the door on the Internet at `lan_address`:443, the pairing secret
    # and the progress the bridge shows the app until it is claimed.
    cloud: bool = False
    door_port: int = 443
    setup_file: Optional[Path] = None
    progress_file: Optional[Path] = None
    # 1.3 (Alex): brand-new personal installs run directly on BipAgents' standalone Rust engine without Hermes Python.
    rust_agent: bool = False
    # 1.3 (B-n3): fresh installs alongside an existing Hermes run directly in cohabitation mode (never touching ~/.hermes).
    coexist_hermes: bool = False

    @property
    def hub_port(self) -> int:
        return self.hermes_port or self.ports.hermes

    @property
    def config_dir(self) -> Path:
        return self.home / ".config" / "bipagents"

    @property
    def data_dir(self) -> Path:
        return self.home / ".local" / "share" / "bipagents"

    @property
    def bridge_config(self) -> Path:
        return self.config_dir / "bridge.toml"

    def public(self, port: int) -> Optional[str]:
        return f"https://{self.tailnet_name}:{port}" if self.tailnet_name else None


def _q(value: str) -> str:
    return json.dumps(value, ensure_ascii=False)   # a TOML basic string is a JSON string for these values


def bridge_toml(inst: Install) -> str:
    """The bridge's config for this install: its agents behind the person's multiplex gateway."""
    hub_local = f"http://127.0.0.1:{inst.hub_port}"
    hub_public = inst.public(inst.hub_port)
    lines = [
        "# Written by the BipAgents installer. Keys here: chmod 600.",
        f"bridge_key = {_q(inst.bridge_key)}",
        'host = "127.0.0.1"',
        f"port = {inst.ports.bridge}",
        f"data_dir = {_q(str(inst.data_dir))}",
    ]
    if inst.cloud and inst.lan_address:
        door_url = f"https://{inst.lan_address}" + ("" if inst.door_port == 443 else f":{inst.door_port}")
        lines += ["cloud = true", f"public_url = {_q(door_url)}"]
    elif inst.public(inst.ports.bridge):
        lines.append(f"public_url = {_q(inst.public(inst.ports.bridge))}")
    lines += ["", "[pocket]", f"url = {_q(inst.pocket_url)}", 'default_voice = "pocket:colibri"']
    if "127.0.0.1" in inst.pocket_url or "localhost" in inst.pocket_url or "[::1]" in inst.pocket_url:
        lines.append("on_demand = true")
    if inst.voice_server:
        lines += [""] + inst.voice_server
    lines += ["", "[cron]", "watch = true"]
    # The person's own Hermes (or BipAgents' standalone Rust engine on 1.3 fresh installs):
    # only write `[hermes] bin` when Hermes is actually used or installed on disk (N1: never point at a nonexistent CLI).
    hermes_bin_path = inst.home / ".local" / "bin" / "hermes"
    shared_hermes_linked = (inst.home / ".hermes" / "shared").is_symlink()
    lines += ["", "[hermes]"]
    if not inst.rust_agent or hermes_bin_path.exists() or shared_hermes_linked:
        lines.append(f"bin = {_q(str(hermes_bin_path))}")
    lines += [f"home = {_q(str(inst.home / '.hermes'))}", f"hub_url = {_q(hub_local)}"]
    if hub_public:
        lines.append(f"public_hub_url = {_q(hub_public)}")
    if shared_hermes_linked:   # the server's shared Hermes (shared_hermes.py)
        from .shared_hermes import bridge_lines
        lines += bridge_lines(inst.home / ".hermes")
    if inst.isolated:
        lines.append("isolated = true")
    if inst.rust_agent:
        lines.append("rust_agent = true")
    if inst.coexist_hermes:
        lines.append("coexist_hermes = true")
    if inst.browser:
        first, count = browser_ports(inst.ports.base)
        lines += ["", "[browser]", "enabled = true", f"first_port = {first}", f"ports = {count}"]
    media = inst.home / ".hermes" / "media"
    lines += ["", "[media.roots]", f"{_q(str(media))} = {_q(str(media))}"]   # native Hermes: same path both sides
    push = []
    if inst.push_service_url:
        push.append(f"service_url = {_q(inst.push_service_url)}")
    if push:
        lines += ["", "[push]"] + push
    if inst.model and inst.model.base_url:
        lines += ["", "[model]", f"health_url = {_q(inst.model.base_url.rstrip('/') + '/models')}"]
        if inst.model.api_key:
            lines.append(f"health_key = {_q(inst.model.api_key)}")
    door = inst.door_port if inst.cloud else inst.ports.lan
    lines += ["", "[lan]", f"enabled = {'true' if inst.lan_address else 'false'}", f"port = {door}"]
    if inst.lan_address:
        lines.append(f"address = {_q(inst.lan_address)}")
    if inst.cloud:   # agent card payments on the offer's places, numbers on the phone (Alex 18/11; migrations.py)
        lines += ["", "[payments]", "offer_cards = true"]
    if inst.cloud and inst.setup_file and inst.progress_file:
        lines += ["", "[setup]", f"file = {_q(str(inst.setup_file))}", f"progress = {_q(str(inst.progress_file))}"]
    if not inst.cloud:
        lines += ["", "[search]", f"url = {_q(f'http://127.0.0.1:{inst.ports.search}')}"]
    for agent in inst.agents:
        uploads = profile_dir(agent.name) / "uploads"
        local = hub_local if agent.root else agent_url(hub_local, agent.name)
        lines += ["", f"[agents.{agent.name}]", f"display_name = {_q(agent.display_name)}",
                  f"hermes_url = {_q(local)}", f"hermes_key = {_q(agent.key)}",
                  f"upload_dir_host = {_q(str(uploads))}", f"upload_dir_container = {_q(str(uploads))}"]
        if hub_public:
            lines.append(f"public_url = {_q(hub_public if agent.root else agent_url(hub_public, agent.name))}")
        if agent.voice:
            lines.append(f"voice = {_q(agent.voice)}")
    return "\n".join(lines) + "\n"


# Seconds the bridge gets to stop before systemd / launchd kill it (systemd waits 90 s by default). The bridge itself
# exits within about 5 s of SIGTERM (bridge-rs main_cli.rs STOP_HARD): this is only the backstop, so an update or a
# move never leaves the person's app without its server for a minute and a half (seen 2026-10-26).
BRIDGE_STOP_SECONDS = 15


def launchd_plist(label: str, program: List[str], workdir: Path, env: Dict[str, str], log: Path,
                  stop_seconds: Optional[int] = None, *, run_at_load: bool = True, keep_alive: bool = True,
                  socket_port: Optional[int] = None) -> str:
    args = "".join(f"<string>{escape(a)}</string>" for a in program)
    envs = "".join(f"<key>{escape(k)}</key><string>{escape(v)}</string>" for k, v in env.items())
    exit_timeout = f"\n  <key>ExitTimeOut</key><integer>{stop_seconds}</integer>" if stop_seconds else ""
    sockets = ""
    if socket_port is not None:
        sockets = (
            "\n  <key>Sockets</key><dict><key>Listeners</key><dict>"
            "<key>SockNodeName</key><string>127.0.0.1</string>"
            f"<key>SockServiceName</key><string>{int(socket_port)}</string>"
            "<key>SockType</key><string>stream</string></dict></dict>"
        )
    run_tag = "<true/>" if run_at_load else "<false/>"
    keep_tag = "<true/>" if keep_alive else "<false/>"
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{escape(label)}</string>
  <key>ProgramArguments</key><array>{args}</array>
  <key>WorkingDirectory</key><string>{escape(str(workdir))}</string>
  <key>EnvironmentVariables</key><dict>{envs}</dict>
  <key>RunAtLoad</key>{run_tag}
  <key>KeepAlive</key>{keep_tag}
  <key>ThrottleInterval</key><integer>10</integer>{exit_timeout}{sockets}
  <key>StandardOutPath</key><string>{escape(str(log))}</string>
  <key>StandardErrorPath</key><string>{escape(str(log))}</string>
</dict>
</plist>
"""


# Rootless podman makes its user namespace with the setuid newuidmap, which NoNewPrivileges makes useless (« newuidmap:
# write to uid_map failed: Operation not permitted », test of 1/12, G7). The bridge's service keeps NoNewPrivileges and
# makes that namespace before it starts, with this one line run with full privileges (« + », systemd ≥ 231): its
# podman then joins it (review of 1/12, measured on Debian 13 over 4 reboots). Gone since, the bridge makes it again
# the same way (sandbox_sites.rs `namespace_again`).
PODMAN_NAMESPACE = "ExecStartPre=+/bin/sh -c 'command -v podman >/dev/null && podman unshare true; exit 0'"


# The place's door (09/12): the bridge runs in its own user slice, out of the MemoryHigh its agents get (seat-agent.py
# `door_settings`), and kept from reclaim. A place full of agents used to slow its own bridge with it: the TLS door
# stalled and the apps said « offline » (server 1, 09/12). Elsewhere (an install of one's own) nothing sets those
# limits and the slice changes nothing.
DOOR_SLICE = "bipagents_door.slice"   # no dash: systemd nests « a-b.slice » under « a.slice » (seen on the lab)
DOOR_MEMORY = "MemoryMin=128M\nMemoryLow=192M\n"
DOOR_SLICE_UNIT = f"""[Unit]
Description=BipAgents: the place's door (its bridge), out of its agents' memory share

[Slice]
{DOOR_MEMORY}"""


def systemd_unit(description: str, program: List[str], workdir: Path, env: Dict[str, str],
                 stop_seconds: Optional[int] = None, pre: Optional[str] = None, privileges: bool = True,
                 door: bool = False, nice: Optional[int] = None, cpu_weight: Optional[int] = None) -> str:
    """A user unit; `pre`: a line before ExecStart (PODMAN_NAMESPACE); `privileges` False: without NoNewPrivileges
    (our own service of Hermes' gateway, whose sandboxes are podman's, as Hermes' own service); `door`: in the door's
    slice (DOOR_SLICE, the bridge); `nice` / `cpu_weight`: background scheduling priority (e.g. Pocket)."""
    environment = "".join(f"Environment={k}={v}\n" for k, v in env.items())
    stop = f"TimeoutStopSec={stop_seconds}\n" if stop_seconds else ""
    before = f"{pre}\n" if pre else ""
    no_new = "NoNewPrivileges=true\n" if privileges else ""
    if door:
        no_new += f"Slice={DOOR_SLICE}\n{DOOR_MEMORY}"
    if nice is not None:
        no_new += f"Nice={nice}\n"
    if cpu_weight is not None:
        no_new += f"CPUWeight={cpu_weight}\n"
    return f"""[Unit]
Description={description}
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory={workdir}
{environment}{before}ExecStart={" ".join(program)}
Restart=on-failure
RestartSec=5
{stop}UMask=0027
{no_new}
[Install]
WantedBy=default.target
"""


def bridge_service(inst: Install, system: str) -> tuple[str, Path, str]:
    """(file name, path, content) of the bridge's service for this person."""
    from .rustbridge import program as bridge_program
    program = bridge_program(inst.home, inst.repo)   # this checkout's binary (rustbridge.py)
    # BIPAGENTS_REPO: the checkout whose installer the bridge runs (`place import`, restores), its binary being elsewhere.
    env = {"BRIDGE_CONFIG": str(inst.bridge_config), "BIPAGENTS_REPO": str(inst.repo)}
    if system == "macos":
        path = inst.home / "Library" / "LaunchAgents" / "io.github.bipagents.bridge.plist"
        return "io.github.bipagents.bridge", path, launchd_plist(
            "io.github.bipagents.bridge", program, inst.repo / "bridge", env, inst.home / "Library" / "Logs" / "bipagents-bridge.log",
            stop_seconds=BRIDGE_STOP_SECONDS)
    # FUSE worker threads are short-lived. Bound the glibc arenas that retain their buffers.
    env["MALLOC_ARENA_MAX"] = "2"
    path = inst.home / ".config" / "systemd" / "user" / "bipagents-bridge.service"
    # TODO(security audit 2026-10-27, H1 defense in depth): ProtectHome=read-only + ReadWritePaths= is NOT set, on
    # purpose. In a user unit (`systemctl --user`) systemd implies PrivateUsers=yes for every mount-namespace option
    # (ProtectHome, ReadWritePaths, ProtectSystem…): the bridge would run in a user namespace mapping only this account
    # and root, where the rootless podman it starts (sandboxes, browsers, the egress proxy) can no longer map its
    # subordinate ids (newuidmap fails), and the encrypted space it mounts (space.rs) would only exist in its own mount
    # namespace. What it writes, for the day this moves to a system unit or a dedicated helper: its data dir
    # (`[outbox] db_path`'s folder, ~/.local/share/hermes-bridge), its config dir (bridge.toml, its lock and last-good
    # copy, ~/.config/hermes-ios), ~/.config/bipagents and ~/.local/state/bipagents (backups, credit, import, sleep),
    # the Hermes home (~/.hermes: profiles, config.yaml/.env through `hermes config set`, skills, crons), podman's
    # storage and settings (~/.local/share/containers, ~/.config/containers, $XDG_RUNTIME_DIR), the spaces root
    # (~/.local/share/bipagents/space), ~/.ssh/authorized_keys (ssh_keys.rs), ~/.config/systemd/user (units of the
    # browsers and of `place import`/restores run from this checkout) and this checkout itself. The share and volume
    # file work is done through folder descriptors instead (bridge-rs/src/beneath.rs).
    return "bipagents-bridge", path, systemd_unit("BipAgents bridge", program, inst.repo / "bridge", env,
                                                  stop_seconds=BRIDGE_STOP_SECONDS, pre=PODMAN_NAMESPACE, door=True)


def door_slice(inst: Install) -> tuple[Path, str]:
    """(path, content) of the door's slice (DOOR_SLICE), written before the bridge's service (Linux)."""
    return inst.home / ".config" / "systemd" / "user" / DOOR_SLICE, DOOR_SLICE_UNIT


def zram_commands(package_manager: str) -> List[str]:
    """Compressed memory for a small rented server (as root): half the memory as a zstd-compressed swap, which lets
    it hold about 1.5× more before slowing down (systemd's zram-generator). As the offer's cloud-init does
    (installer/cloud/user-data.yaml): Ubuntu's cloud kernels keep the module in linux-modules-extra (without it the
    device never comes and `systemctl start` waited 90 s for nothing, Hetzner Ubuntu 24.04, 12/11), and the swap on
    the device is its own unit."""
    install = {"apt": "apt-get install -y systemd-zram-generator", "dnf": "dnf install -y zram-generator"}[package_manager]
    module = ['modprobe zram || apt-get install -y "linux-modules-extra-$(uname -r)"'] if package_manager == "apt" else []
    return module + ["modprobe zram", install,
                     "printf '[zram0]\\nzram-size = ram / 2\\ncompression-algorithm = zstd\\nswap-priority = 100\\n' "
                     "> /etc/systemd/zram-generator.conf",
                     "systemctl daemon-reload", "systemctl restart systemd-zram-setup@zram0.service",
                     "systemctl start dev-zram0.swap"]


def bip_languages(locale: Optional[str] = None) -> str:
    """All of Pocket's languages, this machine's first (the one Pocket keeps loaded): « fr,en,es,de,nl »,
    « en,fr,es,de,nl »…"""
    import os

    first = (locale if locale is not None else os.environ.get("LC_ALL") or os.environ.get("LANG") or "")[:2].lower()
    order = ["fr", "en", "es", "de", "nl"]
    return ",".join([first] + [code for code in order if code != first] if first in order else order)


# Background scheduling for Pocket TTS (11/12 podcast-offline): podcasts must never starve Hermes, the bridge or
# the TLS door on a 2-vCPU server, and never hog extra threads on larger servers/home machines (`min(2, max(1, vcpus - 1))`).
POCKET_NICE = 10
POCKET_CPU_WEIGHT = 20


def pocket_threads(cpus: Optional[int] = None) -> int:
    """ONNX thread count for Pocket: leave one vCPU free for Hermes, the bridge and the door, capped at 2."""
    import os
    count = cpus if cpus is not None else (os.cpu_count() or 2)
    return min(2, max(1, count - 1))


POCKET_IDLE_EXIT = 300   # seconds idle before socket-activated Pocket exits cleanly (0 MB RAM at rest)


def pocket_socket(home: Path, port: int = POCKET_PORT) -> tuple[str, Path, str]:
    """Linux systemd --user socket unit activating `bipagents-pocket.service` on first audio request (1.3)."""
    path = home / ".config" / "systemd" / "user" / "bipagents-pocket.socket"
    content = f"""[Unit]
Description=BipAgents voices socket (Pocket TTS, on-demand on 127.0.0.1:{int(port)})

[Socket]
ListenStream=127.0.0.1:{int(port)}
Accept=no

[Install]
WantedBy=sockets.target
"""
    return "bipagents-pocket.socket", path, content


def pocket_service(inst: Install, system: str, languages: str, packages: Optional[Path] = None,
                   on_demand: bool = True) -> tuple[str, Path, str]:
    """The Bips' voices: Pocket's own models, or with `packages` the phones' 8-bit ones (voices.py).
    In 1.3 (`on_demand=True`), socket-activated on first audio request and exits cleanly after `POCKET_IDLE_EXIT` s
    of silence (0 MB RAM at rest on Linux via `bipagents-pocket.socket` and on macOS via launchd `Sockets`)."""
    python = inst.repo / "pocket" / ".venv" / "bin" / "python"
    idle_args = ["--idle-exit", str(POCKET_IDLE_EXIT)] if on_demand else []
    if packages is not None:
        program = [str(python), str(inst.repo / "pocket" / "pocket_server.py"), "--onnx", str(packages),
                   "--keep", "none", "--idle-unload", "120", "--threads", str(pocket_threads()),
                   "--port", str(POCKET_PORT), *idle_args]
    else:
        keep_args = ["--keep", "none"] if on_demand else []
        program = [str(python), str(inst.repo / "pocket" / "pocket_server.py"), "--voices", str(inst.repo / "voices"),
                   "--languages", languages, "--port", str(POCKET_PORT), *keep_args, *idle_args]
    env = {"PYTHONUNBUFFERED": "1"}
    if system == "macos":
        path = inst.home / "Library" / "LaunchAgents" / "io.github.bipagents.pocket.plist"
        return "io.github.bipagents.pocket", path, launchd_plist(
            "io.github.bipagents.pocket", program, inst.repo / "pocket", env,
            inst.home / "Library" / "Logs" / "bipagents-pocket.log",
            run_at_load=not on_demand, keep_alive=not on_demand,
            socket_port=POCKET_PORT if on_demand else None,
        )
    path = inst.home / ".config" / "systemd" / "user" / "bipagents-pocket.service"
    if on_demand:
        return "bipagents-pocket", path, pocket_on_demand_unit(program, inst.repo / "pocket")
    return "bipagents-pocket", path, systemd_unit(
        "BipAgents voices (Pocket TTS)", program, inst.repo / "pocket", env,
        nice=POCKET_NICE, cpu_weight=POCKET_CPU_WEIGHT)


def pocket_on_demand_unit(program: List[str], workdir: Path) -> str:
    """The same scheduling and socket activation for new and upgraded Linux installations."""
    return f"""[Unit]
Description=BipAgents voices (Pocket TTS, on-demand)
Requires=bipagents-pocket.socket
After=bipagents-pocket.socket network-online.target

[Service]
Type=simple
WorkingDirectory={workdir}
Environment=PYTHONUNBUFFERED=1
ExecStart={" ".join(program)}
Restart=on-failure
RestartSec=5
UMask=0027
NoNewPrivileges=true
Nice={POCKET_NICE}
CPUWeight={POCKET_CPU_WEIGHT}
"""


def hermes_service(inst: Install, system: str, hermes: str, hermes_home: Path) -> tuple[str, Path, str]:
    """Our own service for Hermes' gateway (`hermes gateway run`), when Hermes refuses to install its own (inside a
    container, or a service manager it does not handle)."""
    program = [hermes, "gateway", "run"]
    env = {"HERMES_HOME": str(hermes_home), "PATH": f"{inst.home}/.local/bin:/usr/local/bin:/usr/bin:/bin",
           "PYTHONUNBUFFERED": "1", **LAZY_OFF}   # (Linux: also migrations.py `installs_off_at_gateway`)
    if system == "macos":
        path = inst.home / "Library" / "LaunchAgents" / "io.github.bipagents.hermes.plist"
        return "io.github.bipagents.hermes", path, launchd_plist(
            "io.github.bipagents.hermes", program, inst.home, env, inst.home / "Library" / "Logs" / "bipagents-hermes.log")
    path = inst.home / ".config" / "systemd" / "user" / "bipagents-hermes.service"
    return "bipagents-hermes", path, systemd_unit("Hermes gateway (BipAgents)", program, inst.home, env, privileges=False)


def tailscale_commands(cli: str, ports: Ports, desk: bool = False, hermes_port: Optional[int] = None) -> List[str]:
    """What publishes this install on the tailnet (HTTPS with the tailnet's certificate), never on the Internet. The
    agents' desk only when it is installed; an existing Hermes on its own port."""
    published = [hermes_port or ports.hermes] + [p for p in ports.tailnet if p != ports.hermes and (desk or p != ports.desk)]
    return [f"{cli} serve --bg --https={p} http://127.0.0.1:{p}" for p in published]
