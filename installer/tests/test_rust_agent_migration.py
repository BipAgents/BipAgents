"""Tests for the zero-loss migration to BipAgents' single-binary Rust agent runtime (Step 3)."""
from __future__ import annotations

import importlib.util
from pathlib import Path

from bipinstall import bridgeconf, hermes, migrations, update


def test_bridgeconf_rust_agent_roundtrip_keeps_agents_for_rollback(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    cfg = tmp_path / "bridge.toml"
    cfg.write_text(
        'bridge_key = "secret-key-123"\n'
        "[hermes]\n"
        'home = "/home/bip/.hermes"\n'
        'hub_url = "http://127.0.0.1:8642"\n'
        "\n[agents.agent]\n"
        'hermes_url = "http://127.0.0.1:8642/p/agent"\n'
        'hermes_key = "k"\n',
        encoding="utf-8",
    )
    assert not bridgeconf.rust_agent_enabled(cfg)
    assert bridgeconf.set_rust_agent(cfg, True)
    assert bridgeconf.rust_agent_enabled(cfg)
    text = cfg.read_text(encoding="utf-8")
    assert "rust_agent = true" in text
    assert 'hermes_url = "http://127.0.0.1:8642/p/agent"' in text
    assert bridgeconf.set_rust_agent(cfg, False)
    assert not bridgeconf.rust_agent_enabled(cfg)


def test_gateway_units_empty_when_rust_agent_enabled(tmp_path: Path, monkeypatch) -> None:
    cfg = tmp_path / "bridge.toml"
    cfg.write_text('bridge_key = "k"\n[hermes]\nrust_agent = true\n', encoding="utf-8")
    monkeypatch.setenv("BRIDGE_CONFIG", str(cfg))
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    assert update.gateway_units() == []


def test_switch_to_rust_agent_disables_never_masks_and_unlinks_shared(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    monkeypatch.delenv("BIPAGENTS_KEEP_HERMES", raising=False)
    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    cfg = cfg_dir / "bridge.toml"
    cfg.write_text(
        'bridge_key = "k"\n[hermes]\nhome = "/tmp/h"\n[agents.a]\nhermes_url = "http://127.0.0.1:8642/p/a"\n',
        encoding="utf-8",
    )
    shared_target = tmp_path / "shared-1.2"
    shared_target.mkdir()
    hermes_dir = tmp_path / ".hermes"
    hermes_dir.mkdir()
    shared_link = hermes_dir / "shared"
    shared_link.symlink_to(shared_target)

    runner = hermes.Runner(dry=True)
    msg = migrations.switch_to_rust_agent(runner, tmp_path)
    assert "Rust agent runtime" in msg
    # Never uses `mask` (which would fail place_check.py with /dev/null symlink!)
    assert not any("mask" in entry for entry in runner.log)
    assert any(f"unlink {shared_link}" in entry for entry in runner.log)


def test_seat_agent_detects_rust_agent_in_bridge_toml(tmp_path: Path) -> None:
    seat_path = Path(__file__).resolve().parents[1] / "cloud" / "seat-agent.py"
    spec = importlib.util.spec_from_file_location("seat_agent_mod", seat_path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)

    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    cfg = cfg_dir / "bridge.toml"
    cfg.write_text("[hermes]\nrust_agent = false\n", encoding="utf-8")
    assert not mod._rust_agent_enabled(str(tmp_path))

    cfg.write_text("[hermes]\nrust_agent = true\n", encoding="utf-8")
    assert mod._rust_agent_enabled(str(tmp_path))
