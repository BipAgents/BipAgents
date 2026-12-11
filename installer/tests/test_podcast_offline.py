"""Tests for 1.2.2 podcast-offline server throttling (Nice=10, CPUWeight=20, --threads max(1, vcpu-1))."""
from __future__ import annotations

from pathlib import Path

from bipinstall.ports import Ports
from bipinstall.stack import Install, pocket_service, pocket_threads


def test_pocket_threads_leaves_one_vcpu_free_for_bridge_and_hermes():
    assert pocket_threads(1) == 1
    assert pocket_threads(2) == 1
    assert pocket_threads(4) == 2
    assert pocket_threads(8) == 2
    assert pocket_threads(32) == 2


def test_pocket_service_linux_runs_in_background_priority(tmp_path, monkeypatch):
    monkeypatch.setattr("os.cpu_count", lambda: 2)
    inst = Install(repo=tmp_path / "repo", home=tmp_path / "home", ports=Ports(base=0), tailnet_name=None, lan_address=None)
    _, _, unit = pocket_service(inst, "linux", "fr", packages=tmp_path / "voices")
    assert "Nice=10\n" in unit, unit
    assert "CPUWeight=20\n" in unit, unit
    assert "--threads 1 " in unit, unit
    assert "--threads 2 " not in unit, unit


def test_ensure_background_priority_updates_existing_pocket_unit(tmp_path, monkeypatch):
    from bipinstall import hermes, pocketunit

    monkeypatch.setattr("os.cpu_count", lambda: 2)
    unit_file = tmp_path / "bipagents-pocket.service"
    raw = (
        "[Unit]\nDescription=BipAgents voices\n\n[Service]\nType=simple\n"
        "ExecStart=/home/bip/BipAgents/pocket/.venv/bin/python /home/bip/BipAgents/pocket/pocket_server.py "
        "--onnx /home/bip/voices --keep none --idle-unload 120 --threads 2 --port 8098\n"
        "Restart=on-failure\n"
    )
    unit_file.write_text(raw, encoding="utf-8")
    unit = pocketunit.Unit(path=unit_file, text=raw, home=tmp_path)
    runner = hermes.Runner(dry=False)
    monkeypatch.setattr(pocketunit, "_systemctl", lambda r, *a: None)
    assert pocketunit.ensure_background_priority(unit, runner) is True
    updated = unit_file.read_text(encoding="utf-8")
    assert "Nice=10\n" in updated
    assert "CPUWeight=20\n" in updated
    assert "--threads 1 " in updated
    # Idempotent on second call
    assert pocketunit.ensure_background_priority(unit, runner) is False
