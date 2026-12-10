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


def test_rust_agent_is_not_in_automatic_migrations() -> None:
    """Blocker #1: Rust switch stays strictly opt-in / manual and NEVER auto-runs on `bipagents update`."""
    assert migrations.RUST_AGENT not in [m for m, _ in migrations.MIGRATIONS]


def test_switch_aborts_cleanly_when_rust_migrate_fails(tmp_path: Path, monkeypatch) -> None:
    """Blocker #2: if `bipbridge rust-migrate` fails (e.g. old binary exit 2), nothing is changed."""
    import subprocess
    import pytest
    from bipinstall import drain, rustbridge

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    monkeypatch.delenv("BIPAGENTS_KEEP_HERMES", raising=False)
    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    cfg = cfg_dir / "bridge.toml"
    cfg.write_text('bridge_key = "k"\n[hermes]\nhome = "/tmp/h"\n[agents.a]\nhermes_url = "http://127.0.0.1:8642/p/a"\n',
                   encoding="utf-8")
    shared = tmp_path / "opt-shared"
    shared.mkdir()
    (tmp_path / ".hermes").mkdir()
    (tmp_path / ".hermes" / "shared").symlink_to(shared)

    monkeypatch.setattr(drain, "until_quiet", lambda **k: "")
    monkeypatch.setattr(drain, "done", lambda *a, **k: None)
    monkeypatch.setattr(rustbridge, "restart", lambda home: None)
    monkeypatch.setattr(rustbridge, "cli", lambda home: ["/bin/sh", "-c", "exit 2", "bipbridge"])

    runner = hermes.Runner(dry=False)
    with pytest.raises(RuntimeError):
        migrations.switch_to_rust_agent(runner, tmp_path)
    assert not bridgeconf.rust_agent_enabled(cfg), "must NOT enable rust_agent when backup/migrate failed"
    assert (tmp_path / ".hermes" / "shared").is_symlink(), "must NEVER unlink ~/.hermes/shared"


def test_switch_to_rust_agent_disables_never_masks_and_keeps_shared(tmp_path: Path, monkeypatch) -> None:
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
    # Blocker #3: NEVER unlinks ~/.hermes/shared!
    assert not any(f"unlink {shared_link}" in entry for entry in runner.log)
    assert shared_link.is_symlink()

    # High #9: rollback_rust_agent dry-run flips rust_agent = false and re-enables Hermes
    rb_runner = hermes.Runner(dry=True)
    rb_msg = migrations.rollback_rust_agent(rb_runner, tmp_path)
    assert "rolled back" in rb_msg
    assert any("rust_agent = false" in entry for entry in rb_runner.log)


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
