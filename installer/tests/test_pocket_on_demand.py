"""Tests for 1.3 on-demand Pocket (socket activation on Linux & macOS, migration, seat-agent & place-move rules)."""
from __future__ import annotations

import importlib.util
import plistlib
import types
from pathlib import Path

from bipinstall import bridgeconf, hermes, migrations, stack, upgrade

ROOT = Path(__file__).resolve().parents[2]


def _load(rel: str, name: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def test_pocket_service_generates_socket_activated_units_linux_and_macos(tmp_path):
    from bipinstall.ports import Ports
    inst = stack.Install(repo=tmp_path / "BipAgents", home=tmp_path, ports=Ports(8640), tailnet_name=None, lan_address=None)
    # Linux: systemd socket + service with --idle-exit 300 and Requires=bipagents-pocket.socket
    s_label, s_path, s_body = stack.pocket_socket(tmp_path)
    assert s_label == "bipagents-pocket.socket"
    assert s_path == tmp_path / ".config/systemd/user/bipagents-pocket.socket"
    assert "ListenStream=127.0.0.1:8098" in s_body and "Accept=no" in s_body and "WantedBy=sockets.target" in s_body

    label, path, body = stack.pocket_service(inst, "linux", "fr,en", packages=tmp_path / "voices")
    assert label == "bipagents-pocket"
    assert "Requires=bipagents-pocket.socket" in body
    assert "WantedBy=default.target" not in body
    assert "--idle-exit 300" in body and "--keep none" in body

    # macOS: launchd plist with Sockets (127.0.0.1:8098), RunAtLoad=false, KeepAlive=false, --idle-exit 300
    m_label, m_path, m_body = stack.pocket_service(inst, "macos", "fr,en")
    assert m_label == "io.github.bipagents.pocket"
    doc = plistlib.loads(m_body.encode("utf-8"))
    assert doc["RunAtLoad"] is False
    assert doc["KeepAlive"] is False
    assert doc["Sockets"]["Listeners"]["SockNodeName"] == "127.0.0.1"
    assert doc["Sockets"]["Listeners"]["SockServiceName"] == "8098"
    assert "--idle-exit" in doc["ProgramArguments"] and "300" in doc["ProgramArguments"]

    # bridge.toml sets on_demand = true for loopback Pocket
    toml = stack.bridge_toml(inst)
    assert "[pocket]\nurl = \"http://127.0.0.1:8098\"\ndefault_voice = \"pocket:colibri\"\non_demand = true" in toml


def test_pocket_on_demand_migration_converts_linux_and_macos_and_updates_bridge_toml(tmp_path, monkeypatch):
    import platform

    cfg = tmp_path / ".config" / "bipagents" / "bridge.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text('bridge_key = "k"\n\n[pocket]\nurl = "http://127.0.0.1:8098"\ndefault_voice = "pocket:colibri"\n')

    # Linux always-on unit -> socket-activated unit + bipagents-pocket.socket + bridge.toml on_demand=true
    units = tmp_path / ".config" / "systemd" / "user"
    units.mkdir(parents=True)
    svc = units / "bipagents-pocket.service"
    svc.write_text(
        "[Unit]\nDescription=Pocket\n\n[Service]\n"
        "WorkingDirectory=/home/bip/BipAgents/pocket\n"
        "ExecStart=/home/bip/BipAgents/pocket/.venv/bin/python /home/bip/BipAgents/pocket/pocket_server.py "
        "--onnx /home/bip/.local/share/bipagents/voices --keep none --idle-unload 120 --threads 2 --port 8098\n"
        "\n[Install]\nWantedBy=default.target\n"
    )
    ran = []
    monkeypatch.setattr(platform, "system", lambda: "Linux")
    monkeypatch.setattr(hermes.Runner, "run", lambda self, cmd, **kw: (ran.append(cmd), "")[1])

    monkeypatch.setattr("os.cpu_count", lambda: 2)
    note = migrations.pocket_on_demand(hermes.Runner(), tmp_path)
    assert "on_demand=true" in note and "systemd socket" in note
    assert "on_demand = true" in cfg.read_text()
    assert (units / "bipagents-pocket.socket").is_file()
    assert "--idle-exit 300" in svc.read_text() and "--onnx /home/bip/.local/share/bipagents/voices" in svc.read_text()
    assert "Nice=10\n" in svc.read_text() and "CPUWeight=20\n" in svc.read_text()
    assert "--threads 1 " in svc.read_text() and "--idle-unload 120" in svc.read_text()
    assert "WantedBy=default.target" not in svc.read_text()
    assert ["systemctl", "--user", "disable", "--now", "bipagents-pocket.service"] in ran
    assert ["systemctl", "--user", "enable", "--now", "bipagents-pocket.socket"] in ran

    # upgrade.pocket_restart stops without eagerly waking a socket-activated Pocket
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    assert upgrade.pocket_restart() == ["systemctl", "--user", "stop", "bipagents-pocket"]

    # macOS LaunchAgent migration
    mac_home = tmp_path / "mac"
    (mac_home / "Library" / "LaunchAgents").mkdir(parents=True)
    plist = mac_home / "Library" / "LaunchAgents" / "io.github.bipagents.pocket.plist"
    plist.write_text(
        stack.launchd_plist(
            "io.github.bipagents.pocket",
            ["/x/python", "/x/pocket_server.py", "--voices", "/x/voices", "--languages", "fr,en", "--port", "8098"],
            Path("/x"), {"PYTHONUNBUFFERED": "1"}, mac_home / "pocket.log",
        )
    )
    ran.clear()
    monkeypatch.setattr(platform, "system", lambda: "Darwin")
    note_mac = migrations.pocket_on_demand(hermes.Runner(), mac_home)
    assert "macOS launchd socket" in note_mac
    doc = plistlib.loads(plist.read_bytes())
    assert doc["RunAtLoad"] is False and doc["KeepAlive"] is False
    assert doc["Sockets"]["Listeners"]["SockServiceName"] == "8098"
    assert "--idle-exit" in doc["ProgramArguments"] and "300" in doc["ProgramArguments"]


def test_runs_pocket_and_protected_units_hold_when_pocket_is_stopped_idle(tmp_path, monkeypatch):
    """When Pocket is idle/stopped (no bipagents-pocket.service cgroup!), place 1 owning bipagents-pocket.socket
    still counts as running Pocket for seat-agent memory shares, unstick protection, and place-move manager_off."""
    agent = _load("installer/cloud/seat-agent.py", "seat_agent_pocket_od")
    pm = _load("installer/cloud/place-move.py", "place_move_pocket_od")

    assert "bipagents-pocket.socket" in agent.PROTECTED_UNITS
    assert "bipagents-pocket.socket" in pm.KEEP_RUNNING

    seat1 = tmp_path / "bip"
    (seat1 / ".config" / "systemd" / "user").mkdir(parents=True)
    (seat1 / ".config" / "systemd" / "user" / "bipagents-pocket.socket").write_text("[Socket]\nListenStream=127.0.0.1:8098\n")
    seat2 = tmp_path / "bip2"
    seat2.mkdir()

    # Empty cgroup root: bipagents-pocket.service is STOPPED (idle = 0 MB)!
    cgroup_root = tmp_path / "cgroups"
    cgroup_root.mkdir()

    users = {
        1000: types.SimpleNamespace(pw_dir=str(seat1), pw_uid=1000),
        1001: types.SimpleNamespace(pw_dir=str(seat2), pw_uid=1001),
    }
    monkeypatch.setattr(agent.pwd, "getpwuid", lambda uid: users[uid])
    monkeypatch.setattr(pm.pwd, "getpwuid", lambda uid: users[uid])

    assert agent.runs_pocket(1000, root=str(cgroup_root)) is True
    assert agent.runs_pocket(1001, root=str(cgroup_root)) is False
    assert pm.runs_pocket(1000, root=str(cgroup_root)) is True
    assert pm.runs_pocket(1001, root=str(cgroup_root)) is False
