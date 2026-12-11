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


def test_rust_agent_is_in_automatic_migrations() -> None:
    """Alex 11/12 (`retours-mesures-etape3e.md`): Rust switch is part of the normal 1.3 update for every offer place
    and standard home install, while respecting preexisting personal Hermes (`BRIDGE_ONLY`)."""
    assert migrations.RUST_AGENT in [m for m, _ in migrations.MIGRATIONS]
    assert migrations.RUST_AGENT not in migrations.BRIDGE_ONLY


def _load_seat_agent():
    seat_path = Path(__file__).resolve().parents[1] / "cloud" / "seat-agent.py"
    spec = importlib.util.spec_from_file_location("seat_agent_mod", seat_path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def test_switch_backup_failure_keeps_hermes_and_notifies_kerfy(tmp_path: Path, monkeypatch) -> None:
    """If pre-switch backup fails: nothing is touched, place stays on Hermes with local SearXNG, Kerfy is notified."""
    import pytest
    import yaml
    from bipinstall import drain, rustbridge, search

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    monkeypatch.delenv("BIPAGENTS_KEEP_HERMES", raising=False)
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    cfg = cfg_dir / "bridge.toml"
    hermes_dir = tmp_path / ".hermes"
    hermes_dir.mkdir()
    (hermes_dir / "config.yaml").write_text("model:\n  default: glm\n", encoding="utf-8")
    cfg.write_text(
        f'bridge_key = "k"\n[hermes]\nhome = "{hermes_dir}"\n[agents.a]\nhermes_url = "http://127.0.0.1:8642/p/a"\n',
        encoding="utf-8",
    )
    shared = tmp_path / "opt-shared"
    shared.mkdir()
    (hermes_dir / "shared").symlink_to(shared)

    stopped = []
    monkeypatch.setattr(drain, "until_quiet", lambda **k: "")
    monkeypatch.setattr(drain, "done", lambda *a, **k: None)
    monkeypatch.setattr(rustbridge, "restart", lambda home: None)
    monkeypatch.setattr(rustbridge, "cli", lambda home: ["/bin/sh", "-c", "exit 2", "bipbridge"])
    monkeypatch.setattr(migrations, "_stop_hermes_gateways", lambda *a, **k: stopped.append(True))
    monkeypatch.setattr(search, "ensure_local_search", lambda *a, **k: {"status": "shared_system"})

    runner = hermes.Runner(dry=False)
    with pytest.raises(migrations.NotYet, match="backup failed"):
        migrations.switch_to_rust_agent(runner, tmp_path)
    assert not bridgeconf.rust_agent_enabled(cfg), "must NOT enable rust_agent when backup failed"
    assert stopped == [], "must NOT stop Hermes gateways when backup failed"
    assert (hermes_dir / "shared").is_symlink(), "must NEVER unlink ~/.hermes/shared"
    assert migrations.RUST_AGENT not in migrations.done(), "must NOT mark migration done"

    # Hermes configured for local SearXNG with zero keyless fallback
    hcfg = yaml.safe_load((hermes_dir / "config.yaml").read_text(encoding="utf-8"))
    assert hcfg["web"]["keyless_fallback"] is False
    assert hcfg["web"]["keyless_rescue"] is False
    assert "SEARXNG_URL=http://127.0.0.1:8888" in (hermes_dir / ".env").read_text(encoding="utf-8")

    # seat-agent.py reports rust_switch_failed to Kerfy
    seat_mod = _load_seat_agent()
    err = seat_mod.rust_switch_failed(str(tmp_path))
    assert err is not None and "backup failed" in err


def test_switch_post_verify_failure_rolls_back_to_hermes_with_local_searxng(tmp_path: Path, monkeypatch) -> None:
    """If post-switch verification fails (conversations/vault/tools/search), automatic rollback restores Hermes 0.23.6
    with rust_agent = false, configures local SearXNG without keyless fallback, and notifies Kerfy."""
    import pytest
    import yaml
    from bipinstall import drain, rustbridge, search

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    monkeypatch.delenv("BIPAGENTS_KEEP_HERMES", raising=False)
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    hermes_dir = tmp_path / ".hermes"
    prof_dir = hermes_dir / "profiles" / "a"
    prof_dir.mkdir(parents=True)
    (hermes_dir / "config.yaml").write_text("model:\n  default: glm\n", encoding="utf-8")
    (prof_dir / "config.yaml").write_text("model:\n  default: glm\n", encoding="utf-8")
    cfg = cfg_dir / "bridge.toml"
    cfg.write_text(
        f'bridge_key = "k"\n[hermes]\nhome = "{hermes_dir}"\n[agents.a]\nhermes_url = "http://127.0.0.1:8642/p/a"\n',
        encoding="utf-8",
    )

    restarts = []
    rolled_back = []
    monkeypatch.setattr(drain, "until_quiet", lambda **k: "")
    monkeypatch.setattr(drain, "done", lambda *a, **k: None)
    monkeypatch.setattr(rustbridge, "restart", lambda home: restarts.append(home))
    # Fake bipbridge: rust-migrate succeeds, rust-verify fails (simulating failed search/vault/tools check)
    monkeypatch.setattr(
        rustbridge,
        "cli",
        lambda home: [
            "/bin/sh",
            "-c",
            'if [ "$1" = "rust-verify" ]; then echo "web_search (fr-FR) failed" >&2; exit 1; fi; exit 0',
            "bipbridge",
        ],
    )
    monkeypatch.setattr(migrations, "_stop_hermes_gateways", lambda *a, **k: None)
    monkeypatch.setattr(search, "ensure_local_search", lambda *a, **k: {"status": "shared_system"})
    orig_rb = migrations.rollback_rust_agent

    def spy_rb(runner, home):
        rolled_back.append(home)
        # Avoid calling real systemctl on macOS/test hosts during rollback unit test
        monkeypatch.setattr(runner, "run", lambda args, **kw: "" if args and args[0] == "systemctl" else "")
        bridgeconf.set_rust_agent(cfg, False)
        search.configure_hermes_local_search(home, dry=False, runner=runner)
        rustbridge.restart(home)
        return "rolled back"

    monkeypatch.setattr(migrations, "rollback_rust_agent", spy_rb)
    assert orig_rb is not None

    runner = hermes.Runner(dry=False)
    with pytest.raises(migrations.NotYet, match="rolled back to Hermes"):
        migrations.switch_to_rust_agent(runner, tmp_path)

    assert len(rolled_back) == 1, "must automatically roll back when post-switch verify fails"
    assert not bridgeconf.rust_agent_enabled(cfg), "must be back on rust_agent = false"
    assert len(restarts) == 2, "restarted after switch AND after rollback"
    assert migrations.RUST_AGENT not in migrations.done()

    # Both hub and agent profile configured for local SearXNG with keyless_fallback/rescue disabled
    for d in (hermes_dir, prof_dir):
        doc = yaml.safe_load((d / "config.yaml").read_text(encoding="utf-8"))
        assert doc["web"]["keyless_fallback"] is False
        assert doc["web"]["keyless_rescue"] is False
        assert "SEARXNG_URL=http://127.0.0.1:8888" in (d / ".env").read_text(encoding="utf-8")

    # Kerfy notified via seat-agent.py
    seat_mod = _load_seat_agent()
    err = seat_mod.rust_switch_failed(str(tmp_path))
    assert err is not None and "rust-verify" in err


def test_configure_hermes_local_search_keeps_user_keys_and_disables_keyless(tmp_path: Path) -> None:
    """User's own search API key (Brave, Tavily, custom SEARXNG_URL) is preserved while keyless fallback is off."""
    import yaml
    from bipinstall import search

    home = tmp_path / "home"
    hub = home / ".hermes"
    p_default = hub / "profiles" / "default_agent"
    p_brave = hub / "profiles" / "brave_agent"
    p_custom = hub / "profiles" / "custom_searx"
    for d in (hub, p_default, p_brave, p_custom):
        d.mkdir(parents=True)
        (d / "config.yaml").write_text("model:\n  default: glm\n", encoding="utf-8")

    (p_brave / ".env").write_text(
        "SEARXNG_URL=http://127.0.0.1:8888\nBRAVE_SEARCH_API_KEY=brv_user_secret\n",
        encoding="utf-8",
    )
    (p_custom / ".env").write_text("SEARXNG_URL=https://searx.myhome.example\n", encoding="utf-8")

    n = search.configure_hermes_local_search(home)
    assert n >= 3

    # Default agent: loopback SEARXNG_URL set + keyless off
    assert "SEARXNG_URL=http://127.0.0.1:8888" in (p_default / ".env").read_text(encoding="utf-8")
    assert yaml.safe_load((p_default / "config.yaml").read_text())["web"] == {
        "keyless_fallback": False,
        "keyless_rescue": False,
    }

    # Brave agent: user key kept, auto loopback SEARXNG_URL removed so Brave wins in Hermes _autodetect_backend
    brave_env = (p_brave / ".env").read_text(encoding="utf-8")
    assert "BRAVE_SEARCH_API_KEY=brv_user_secret" in brave_env
    assert "SEARXNG_URL=" not in brave_env
    assert yaml.safe_load((p_brave / "config.yaml").read_text())["web"]["keyless_fallback"] is False

    # Custom SearXNG agent: custom URL preserved
    assert "SEARXNG_URL=https://searx.myhome.example" in (p_custom / ".env").read_text(encoding="utf-8")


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
    assert any("rust-verify" in entry for entry in runner.log)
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


def test_seat_agent_detects_rust_agent_and_switch_failure(tmp_path: Path) -> None:
    mod = _load_seat_agent()

    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    cfg = cfg_dir / "bridge.toml"
    cfg.write_text("[hermes]\nrust_agent = false\n", encoding="utf-8")
    assert not mod._rust_agent_enabled(str(tmp_path))

    cfg.write_text("[hermes]\nrust_agent = true\n", encoding="utf-8")
    assert mod._rust_agent_enabled(str(tmp_path))

    assert mod.rust_switch_failed(str(tmp_path)) is None
    migrations._write_rust_switch_state(tmp_path, "failed", phase="verify", error="vault check failed", rolled_back=True)
    assert mod.rust_switch_failed(str(tmp_path)) == "vault check failed"
    migrations._write_rust_switch_state(tmp_path, "ok")
    assert mod.rust_switch_failed(str(tmp_path)) is None
