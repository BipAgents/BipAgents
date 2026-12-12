"""Tests for the zero-loss migration to BipAgents' single-binary Rust agent runtime (Step 3)."""
from __future__ import annotations

import importlib.util
import json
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
    with pytest.raises(migrations.NotYet, match="backup: exit code 2"):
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
    assert err is not None and "backup: exit code 2" in err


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

    # Kerfy notified via seat-agent.py with clean short path-free cause (D4)
    seat_mod = _load_seat_agent()
    err = seat_mod.rust_switch_failed(str(tmp_path))
    assert err is not None and "web_search (fr-FR) failed" in err and str(tmp_path) not in err


def test_b1_crash_after_flip_still_verifies_and_rolls_back_on_next_update(tmp_path: Path, monkeypatch) -> None:
    """B1 fix: if update dies (SIGKILL / KeyboardInterrupt) right after flipping rust_agent=true,
    the next update MUST run rust-verify and roll back on failure — NEVER mark done without verifying!"""
    import json
    import pytest
    from bipinstall import drain, rustbridge, search

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    monkeypatch.delenv("BIPAGENTS_KEEP_HERMES", raising=False)
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    hd = tmp_path / ".hermes"
    (hd / "profiles" / "a").mkdir(parents=True)
    (hd / "config.yaml").write_text("model:\n  default: glm\n", encoding="utf-8")
    cfg = cfg_dir / "bridge.toml"
    cfg.write_text(f'bridge_key = "k"\n[hermes]\nhome = "{hd}"\n[agents.a]\nhermes_url = "http://127.0.0.1:8642/p/a"\n')
    monkeypatch.setattr(drain, "until_quiet", lambda **k: "")
    monkeypatch.setattr(drain, "done", lambda *a, **k: None)
    monkeypatch.setattr(search, "ensure_local_search", lambda *a, **k: {"status": "shared_system"})
    monkeypatch.setattr(migrations, "_stop_hermes_gateways", lambda *a, **k: None)
    migrations.mark([m for m, _ in migrations.MIGRATIONS if m != migrations.RUST_AGENT], hermes.Runner())

    calls_log = tmp_path / "calls"
    monkeypatch.setattr(
        rustbridge,
        "cli",
        lambda home: [
            "/bin/sh",
            "-c",
            f'echo "$1" >> {calls_log}; [ "$1" = rust-verify ] && {{ echo "engine probe failed" >&2; exit 1; }}; exit 0',
            "bipbridge",
        ],
    )
    monkeypatch.setattr(rustbridge, "restart", lambda home: (_ for _ in ()).throw(KeyboardInterrupt("killed")))
    with pytest.raises(KeyboardInterrupt):
        migrations.switch_to_rust_agent(hermes.Runner(), tmp_path)
    assert bridgeconf.rust_agent_enabled(cfg)
    st_mid = json.loads((tmp_path / ".local/state/bipagents/rust-switch.json").read_text())
    assert st_mid["state"] == "switching"

    # Next update recovers: runs rust-verify, sees failure, rolls back cleanly, does NOT mark done!
    monkeypatch.setattr(rustbridge, "restart", lambda home: None)
    orig_rb = migrations.rollback_rust_agent
    monkeypatch.setattr(
        migrations,
        "rollback_rust_agent",
        lambda r, h: (bridgeconf.set_rust_agent(cfg, False), "rolled back")[1],
    )
    assert orig_rb is not None
    migrations.run(hermes.Runner(), tmp_path)
    calls = calls_log.read_text().split()
    assert "rust-verify" in calls, "B1: next update MUST run rust-verify after crash!"
    assert migrations.RUST_AGENT not in migrations.done(), "B1: must NOT mark done when verify failed"
    assert not bridgeconf.rust_agent_enabled(cfg), "B1: must roll back to Hermes"
    st = json.loads((tmp_path / ".local/state/bipagents/rust-switch.json").read_text())
    assert st["state"] == "failed" and "engine probe failed" in st["error"]


def test_b2_disk_full_during_rollback_never_escapes_and_restarts_both_gateways(tmp_path: Path, monkeypatch) -> None:
    """B2 fix: even if ENOSPC hits `configure_hermes_local_search` during rollback, `rollback_rust_agent` never
    raises, BOTH `hermes-gateway.service` and `bipagents-hermes.service` are re-enabled FIRST, and `migrations.run`
    completes cleanly without aborting `upgrade.main` or `cloud_install`."""
    from bipinstall import drain, rustbridge, search

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    monkeypatch.delenv("BIPAGENTS_KEEP_HERMES", raising=False)
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    units_dir = tmp_path / ".config" / "systemd" / "user"
    units_dir.mkdir(parents=True)
    (units_dir / "hermes-gateway.service").write_text("[Unit]\n", encoding="utf-8")
    (units_dir / "bipagents-hermes.service").write_text("[Unit]\n", encoding="utf-8")
    cfg = cfg_dir / "bridge.toml"
    cfg.write_text('bridge_key = "k"\n[hermes]\nhome = "/tmp/h"\n[agents.a]\nhermes_url = "http://127.0.0.1:8642/p/a"\n')
    monkeypatch.setattr(drain, "until_quiet", lambda **k: "")
    monkeypatch.setattr(drain, "done", lambda *a, **k: None)
    monkeypatch.setattr(search, "ensure_local_search", lambda *a, **k: {"status": "shared_system"})
    monkeypatch.setattr(migrations, "_stop_hermes_gateways", lambda *a, **k: None)
    monkeypatch.setattr("platform.system", lambda: "Linux")
    migrations.mark([m for m, _ in migrations.MIGRATIONS if m != migrations.RUST_AGENT], hermes.Runner())

    started_units = []
    orig_run = hermes.Runner.run

    def fake_run(self, args, **kw):
        if isinstance(args, list) and args and args[0] == "systemctl":
            if "enable" in args:
                started_units.append(args[-1])
            return ""
        return orig_run(self, args, **kw)

    monkeypatch.setattr(hermes.Runner, "run", fake_run)
    monkeypatch.setattr(
        rustbridge,
        "cli",
        lambda home: [
            "/bin/sh",
            "-c",
            '[ "$1" = rust-verify ] && { echo "vault unreachable" >&2; exit 1; }; [ "$2" = --rollback ] && exit 1; exit 0',
            "bipbridge",
        ],
    )
    monkeypatch.setattr(rustbridge, "restart", lambda home: None)
    monkeypatch.setattr(
        search,
        "configure_hermes_local_search",
        lambda *a, **k: (_ for _ in ()).throw(OSError("No space left on device")),
    )

    # MUST NOT raise OSError!
    said = migrations.run(hermes.Runner(), tmp_path)
    assert any("rolled back" in line for line in said)
    assert not bridgeconf.rust_agent_enabled(cfg), "rust_agent must be back to false"
    assert "hermes-gateway.service" in started_units and "bipagents-hermes.service" in started_units
    assert migrations.RUST_AGENT not in migrations.done()


def test_d4_error_sent_to_kerfy_has_cause_and_zero_paths(tmp_path: Path, monkeypatch) -> None:
    """D4 fix: `rust-switch.json` error contains ONLY the short phase + root cause, NEVER home or binary paths."""
    import json
    import pytest
    from bipinstall import drain, rustbridge, search

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    monkeypatch.delenv("BIPAGENTS_KEEP_HERMES", raising=False)
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    cfg = cfg_dir / "bridge.toml"
    cfg.write_text('bridge_key = "k"\n[hermes]\nhome = "/tmp/h"\n[agents.a]\nhermes_url = "http://127.0.0.1:8642/p/a"\n')
    p = tmp_path / ".local/share/bipagents/bridge/0123456789ab/bipbridge"
    p.parent.mkdir(parents=True)
    p.write_text('#!/bin/sh\n[ "$1" = rust-verify ] && { echo "agent a lost conversations: 3 < pre-switch 5" >&2; exit 1; }\nexit 0\n')
    p.chmod(0o755)
    monkeypatch.setattr(drain, "until_quiet", lambda **k: "")
    monkeypatch.setattr(drain, "done", lambda *a, **k: None)
    monkeypatch.setattr(search, "ensure_local_search", lambda *a, **k: {"status": "shared_system"})
    monkeypatch.setattr(migrations, "_stop_hermes_gateways", lambda *a, **k: None)
    monkeypatch.setattr(rustbridge, "cli", lambda home: [str(p)])
    monkeypatch.setattr(rustbridge, "restart", lambda home: None)
    monkeypatch.setattr(migrations, "rollback_rust_agent", lambda r, h: (bridgeconf.set_rust_agent(cfg, False), "rolled back")[1])

    with pytest.raises(migrations.NotYet):
        migrations.switch_to_rust_agent(hermes.Runner(), tmp_path)
    st = json.loads((tmp_path / ".local/state/bipagents/rust-switch.json").read_text())
    assert "lost conversations: 3 < pre-switch 5" in st["error"], st["error"]
    assert str(tmp_path) not in st["error"], st["error"]
    assert st["error"].startswith("verify: ")


def test_d7_update_lock_blocks_second_process_and_allows_reentrant_same_process(tmp_path: Path) -> None:
    """D7 fix: update_lock is reentrant in-process and blocks a concurrent process cleanly."""
    import subprocess
    import sys

    with migrations.update_lock(tmp_path):
        # Reentrant inside same process must succeed
        with migrations.update_lock(tmp_path):
            # Another process trying to acquire the same lock must get NotYet!
            code = (
                "import pathlib, sys\n"
                "from bipinstall import migrations\n"
                f"h = pathlib.Path({str(tmp_path)!r})\n"
                "try:\n"
                "  with migrations.update_lock(h): sys.exit(99)\n"
                "except migrations.NotYet: sys.exit(0)\n"
            )
            res = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True)
            assert res.returncode == 0, res.stderr


def test_b3_seat_agent_rust_engine_ready_checks_health_endpoint(tmp_path: Path, monkeypatch) -> None:
    """B3 fix: `_rust_engine_ready` verifies `/health` declares `engine == 'rust'` and `engine_ready == True`."""
    import http.server
    import json
    import threading

    mod = _load_seat_agent()
    payload = {"ok": True, "engine": "rust", "engine_ready": True}

    class H(http.server.BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def do_GET(self):
            body = json.dumps(payload).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(body)

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
    port = srv.server_address[1]
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    try:
        cfg_dir = tmp_path / ".config" / "bipagents"
        cfg_dir.mkdir(parents=True)
        (cfg_dir / "bridge.toml").write_text(f"port = {port}\n[hermes]\nrust_agent = true\n", encoding="utf-8")
        monkeypatch.setattr(mod, "running", lambda uid, names: True)
        assert mod._rust_engine_ready(str(tmp_path), 1000) is True
        payload["engine_ready"] = False
        assert mod._rust_engine_ready(str(tmp_path), 1000) is False
        payload["engine"] = "hermes"
        payload["engine_ready"] = True
        assert mod._rust_engine_ready(str(tmp_path), 1000) is False
    finally:
        srv.shutdown()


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


def test_home_can_restart_hermes_after_a_finalized_rust_switch(tmp_path, monkeypatch):
    """Hermes 0.23 needs the original dependency lock, environment and plugins to restart."""
    import platform
    from bipinstall import drain, rustbridge, search

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    monkeypatch.delenv("BIPAGENTS_KEEP_HERMES", raising=False)
    monkeypatch.setattr(platform, "system", lambda: "Linux")
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    monkeypatch.setattr(drain, "until_quiet", lambda **kw: "")
    monkeypatch.setattr(drain, "done", lambda: None)
    monkeypatch.setattr(rustbridge, "restart", lambda _: None)
    monkeypatch.setattr(rustbridge, "cli", lambda _: ["bipbridge"])
    monkeypatch.setattr(search, "ensure_local_search", lambda *a, **kw: {"status": "unchanged"})
    home = tmp_path / ".hermes"
    cfg = tmp_path / ".config/bipagents/bridge.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text(f'[hermes]\nhome = "{home}"\n[agents.lea]\nhermes_url = "http://127.0.0.1:8642/p/lea"\n')
    service = tmp_path / ".config/systemd/user/hermes-gateway.service"
    service.parent.mkdir(parents=True)
    service.touch()
    env = home / "installs/main/environments/current"
    plugin = "plugins/hermes-mobile-app-connector/plugin.yaml"
    files = [env / "venv/pyvenv.cfg", env / "requirements.lock", home / plugin, home / "profiles/lea" / plugin]
    for path in files:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(str(path))

    commands = []
    runner = hermes.Runner()
    monkeypatch.setattr(runner, "run", lambda args, **kw: commands.append(args) or "")
    migrations.switch_to_rust_agent(runner, tmp_path)
    assert bridgeconf.rust_agent_enabled(cfg)
    assert migrations._read_rust_switch_state(tmp_path)["finalized"] is True
    migrations.rollback_rust_agent(runner, tmp_path, configure_search=False)
    assert not bridgeconf.rust_agent_enabled(cfg)
    assert ["systemctl", "--user", "enable", "--now", service.name] in commands
    for path in files:
        assert path.read_text() == str(path)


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


def test_seat_agent_emits_all_guichet_watch_fields_and_n8_port_default(tmp_path: Path, monkeypatch) -> None:
    """B3 + N5 + N8: seat-agent emits exact Guichet watch.rs fields, defaults port to 8643,
    and reads migrations.json fallback when rust-switch.json cannot be written."""
    import http.server
    import pwd
    import threading

    mod = _load_seat_agent()

    # N8: default bridge port is 8643 (matches bridge-rs DEFAULT_PORT), never 8765
    assert mod._bridge_port(str(tmp_path)) == 8643

    # Serve a real local HTTP /health returning the exact Rust bridge payload
    class _H(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            body = json.dumps({
                "ok": True,
                "engine": "rust",
                "engine_ready": True,
                "engine_checked_at": 1765400500.0,
                "last_turn_at": 1765400490.0,
                "last_turn_ok": True,
            }).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _H)
    port = srv.server_address[1]
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    try:
        cfg_dir = tmp_path / ".config" / "bipagents"
        cfg_dir.mkdir(parents=True)
        (cfg_dir / "bridge.toml").write_text(f"port = {port}\n[hermes]\nrust_agent = true\n", encoding="utf-8")

        # N5 fallback: read failure from .local/share/bipagents/migrations.json when rust-switch.json is absent
        share_dir = tmp_path / ".local" / "share" / "bipagents"
        share_dir.mkdir(parents=True)
        (share_dir / "migrations.json").write_text(
            json.dumps({
                "_rust_switch_fallback": {
                    "state": "failed",
                    "phase": "verify",
                    "error": "verify failed: /v1/threads HTTP 500",
                    "rolled_back": True,
                    "at": 1765400000,
                }
            }),
            encoding="utf-8",
        )
        fb = mod.rust_switch_beat_fields(str(tmp_path))
        assert fb["rust_switch_failed"] == "verify failed: /v1/threads HTTP 500"
        assert fb["rust_switch_at"] == 1765400000.0
        assert fb["rust_rolled_back"] is True

        # N5: stuck `switching` state is ALSO reported to Guichet
        st_dir = tmp_path / ".local" / "state" / "bipagents"
        st_dir.mkdir(parents=True)
        (st_dir / "rust-switch.json").write_text(
            json.dumps({"state": "switching", "phase": "switching", "at": 1765400123}),
            encoding="utf-8",
        )
        sw = mod.rust_switch_beat_fields(str(tmp_path))
        assert "interrupted" in sw["rust_switch_failed"]
        assert sw["rust_switch_at"] == 1765400123.0

        # B3: seat-agent.health() exposes all 6 Guichet watch.rs fields for Rust seats
        def fake_getpwnam(name):
            if name == "bip":
                return pwd.struct_passwd(("bip", "x", 1000, 1000, "", str(tmp_path), "/bin/bash"))
            raise KeyError(name)

        monkeypatch.setattr(mod.pwd, "getpwnam", fake_getpwnam)
        monkeypatch.setattr(mod, "door_open", lambda p: p == 443)
        monkeypatch.setattr(mod, "running", lambda uid, words: uid == 1000 and words == ("bipbridge",))
        h = mod.health()["1"]
        assert h["up"] is True
        assert h["hermes"] is True
        assert h["engine"] == "rust"
        assert h["engine_ok"] is True
        assert h["engine_checked_at"] == 1765400500.0
        assert "interrupted" in h["rust_switch_failed"]
        assert h["rust_switch_at"] == 1765400123.0
    finally:
        srv.shutdown()
        srv.server_close()


def test_n3_n4_n5_n7_n9_regressions(tmp_path: Path, monkeypatch) -> None:
    """Permanent regression checks for N3 (no dual engine + last-good updated), N4/N9 (finalize retried on next
    update without unmark), N5 (fallback into migrations.json), and N7 (update.lock error -> NotYet + upgrade exit 75)."""
    from bipinstall import drain, rustbridge, search, upgrade

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    monkeypatch.delenv("BIPAGENTS_KEEP_HERMES", raising=False)
    monkeypatch.delenv("BIPAGENTS_FORCE_RUST_SWITCH", raising=False)
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    monkeypatch.setattr("platform.system", lambda: "Linux")

    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    units = tmp_path / ".config" / "systemd" / "user"
    units.mkdir(parents=True)
    (units / "hermes-gateway.service").write_text("[Unit]\n", encoding="utf-8")
    hd = tmp_path / ".hermes"
    (hd / "profiles" / "a").mkdir(parents=True)
    (hd / "config.yaml").write_text("model:\n  default: glm\n", encoding="utf-8")
    cfg = cfg_dir / "bridge.toml"
    cfg.write_text(
        f'bridge_key = "k"\n[hermes]\nhome = "{hd}"\n[agents.a]\nhermes_url = "http://127.0.0.1:8642/p/a"\n',
        encoding="utf-8",
    )
    monkeypatch.setattr(drain, "until_quiet", lambda **k: "")
    monkeypatch.setattr(drain, "done", lambda *a, **k: None)
    monkeypatch.setattr(search, "ensure_local_search", lambda *a, **k: {"status": "shared_system"})
    monkeypatch.setattr(search, "configure_hermes_local_search", lambda *a, **k: None)
    monkeypatch.setattr(rustbridge, "restart", lambda _h: None)

    systemctl_calls = []
    orig_run = hermes.Runner.run

    def fake_run(self, args, **kw):
        if isinstance(args, list) and args and args[0] in ("systemctl", "launchctl"):
            systemctl_calls.append(" ".join(args[1:]))
            return ""
        return orig_run(self, args, **kw)

    monkeypatch.setattr(hermes.Runner, "run", fake_run)
    migrations.mark([m for m, _ in migrations.MIGRATIONS if m != migrations.RUST_AGENT], hermes.Runner())

    # N4/N9: --finalize fails on first pass -> state="ok", finalized=False -> retried on next migrations.run WITHOUT unmark!
    fin_flag = tmp_path / "fin_should_fail"
    fin_flag.write_text("1", encoding="utf-8")
    calls = tmp_path / "calls"
    monkeypatch.setattr(
        rustbridge,
        "cli",
        lambda _h: [
            "/bin/sh",
            "-c",
            f'echo "$*" >> {calls}; '
            f'[ "$1" = rust-migrate ] && [ "$2" = --finalize ] && [ -f {fin_flag} ] && exit 1; '
            'echo \'{"backup_dir": "/x/backups/pre-rust-agent-1"}\'; exit 0',
            "bipbridge",
        ],
    )
    migrations.run(hermes.Runner(), tmp_path)
    st1 = json.loads((tmp_path / migrations.RUST_SWITCH_STATE).read_text(encoding="utf-8"))
    assert st1["state"] == "ok" and st1["finalized"] is False
    # N3: bridge.toml.last-good stays in sync with bridge.toml on bridgeconf.update
    assert "rust_agent = true" in (cfg_dir / "bridge.toml.last-good").read_text(encoding="utf-8")

    # Next update retries --finalize automatically even though RUST_AGENT is already marked done!
    calls.write_text("", encoding="utf-8")
    fin_flag.unlink()
    migrations.run(hermes.Runner(), tmp_path)
    assert "--finalize" in calls.read_text(encoding="utf-8")
    st2 = json.loads((tmp_path / migrations.RUST_SWITCH_STATE).read_text(encoding="utf-8"))
    assert st2["state"] == "ok" and st2["finalized"] is True

    # D4: _clean_switch_error preserves API routes like `/v1/threads` while stripping home paths
    cleaned = migrations._clean_switch_error("verify", RuntimeError("/home/alice/.config/bipagents: GET /v1/threads HTTP 422"))
    assert "/v1/threads" in cleaned
    assert "/home/alice" not in cleaned

    # N7: upgrade.main returns non-zero (75) when update_lock is busy
    def _busy_lock(_home):
        from contextlib import contextmanager
        @contextmanager
        def _cm():
            raise migrations.NotYet("another update is already running")
            yield
        return _cm()

    monkeypatch.setattr(migrations, "update_lock", _busy_lock)
    assert upgrade.main([]) == 75


def test_n13_n5_n15_switching_grace_newest_fallback_and_stuck_rollback_recovery(tmp_path, monkeypatch):
    """Regression N13 + N5 + N15:
    - N13: recent `switching` (<= 300 s) or held `update.lock` is NOT reported as failed.
    - N5: newer `_rust_switch_fallback` in migrations.json wins over stale rust-switch.json.
    - N15: rollback that failed to flip bridge.toml (ENOSPC) preserves `backup_dir`, runs Python fallback
      even if CLI exited 0 without flipping, and is automatically retried by `seat-agent.py` on the next round."""
    import fcntl
    import importlib.util
    import platform
    import time
    import types
    from bipinstall import drain, rustbridge, search as local_search

    repo_root = Path(__file__).resolve().parents[2]
    spec = importlib.util.spec_from_file_location("seat_agent_n15", repo_root / "installer" / "cloud" / "seat-agent.py")
    agent = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(agent)

    # 1. N13: recent switching (< 300s) and held update.lock are not failures
    now = time.time()
    sw = tmp_path / agent.RUST_SWITCH_STATE
    sw.parent.mkdir(parents=True)
    sw.write_text(json.dumps({"state": "switching", "phase": "switching", "at": now - 30}))
    assert agent.rust_switch_beat_fields(str(tmp_path), now=now) == {}

    sw.write_text(json.dumps({"state": "switching", "phase": "switching", "at": now - 600}))
    lock = tmp_path / agent.RUST_SWITCH_LOCK
    lock.write_text("")
    with open(lock, "r+") as fh:
        fcntl.flock(fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        try:
            assert agent.rust_switch_beat_fields(str(tmp_path), now=now) == {}
        finally:
            fcntl.flock(fh.fileno(), fcntl.LOCK_UN)
    assert agent.rust_switch_beat_fields(str(tmp_path), now=now).get("rust_switch_failed") == (
        "switching: interrupted before verification"
    )

    # 2. N5: newer fallback overrides stale rust-switch.json
    sw.write_text(json.dumps({"state": "ok", "at": 100}))
    mig_path = tmp_path / agent.MIGRATIONS_STATE
    mig_path.parent.mkdir(parents=True, exist_ok=True)
    mig_path.write_text(json.dumps({
        "done": [],
        "_rust_switch_fallback": {"state": "failed", "error": "verify: boom", "at": 200, "rolled_back": True},
    }))
    fb = agent.rust_switch_beat_fields(str(tmp_path), now=now)
    assert fb["rust_switch_failed"] == "verify: boom"
    assert fb["rust_switch_at"] == 200.0
    assert fb["rust_rolled_back"] is True

    # 3. N15: ENOSPC during rollback -> backup_dir preserved -> seat-agent retries & recovers once space returns!
    seat_home = tmp_path / "seat1"
    cfg_dir = seat_home / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    cfg = cfg_dir / "bridge.toml"
    cfg.write_text('bridge_key = "k"\n[hermes]\nrust_agent = false\n', encoding="utf-8")
    (seat_home / ".config" / "systemd" / "user").mkdir(parents=True)
    (seat_home / ".config" / "systemd" / "user" / "hermes-gateway.service").write_text("[Unit]\n", encoding="utf-8")

    monkeypatch.setattr(platform, "system", lambda: "Linux")
    monkeypatch.setattr(migrations, "STATE", seat_home / ".local" / "share" / "bipagents" / "migrations.json")
    monkeypatch.setattr(drain, "until_quiet", lambda **kw: None)
    monkeypatch.setattr(drain, "done", lambda: None)
    monkeypatch.setattr(local_search, "ensure_local_search", lambda *a, **k: {"status": "ok", "message": "ok"})
    monkeypatch.setattr(local_search, "configure_hermes_local_search", lambda *a, **k: None)
    monkeypatch.setattr(rustbridge, "restart", lambda _h: None)
    monkeypatch.setattr(rustbridge, "key", lambda _r: "rel-n15")
    # CLI exits 0 on --rollback WITHOUT flipping bridge.toml (tests N15 CLI-noop fallback too!)
    monkeypatch.setattr(
        rustbridge,
        "cli",
        lambda _h: [
            "/bin/sh",
            "-c",
            '[ "$1" = rust-verify ] && { echo "engine dead" >&2; exit 1; }; '
            'echo \'{"backup_dir": "/x/backups/pre-rust-agent-n15"}\'; exit 0',
            "bipbridge",
        ],
    )
    systemctl_calls = []
    real_run = hermes.Runner.run

    def fake_run(self, cmd, **kw):
        if cmd and cmd[0] == "systemctl":
            systemctl_calls.append(" ".join(cmd))
            return ""
        return real_run(self, cmd, **kw)

    monkeypatch.setattr(hermes.Runner, "run", fake_run)
    migrations.mark([m for m, _ in migrations.MIGRATIONS if m != migrations.RUST_AGENT], hermes.Runner())

    disk_full = {"on": True}
    real_set = bridgeconf.set_rust_agent

    def guarded_set(path, on):
        if not on and disk_full["on"]:
            raise OSError(28, "No space left on device")
        return real_set(path, on)

    monkeypatch.setattr(bridgeconf, "set_rust_agent", guarded_set)
    migrations.run(hermes.Runner(), seat_home)

    # Stuck in phase="rollback" with rust_agent=true, backup_dir preserved, Hermes gateways NOT started!
    assert bridgeconf.rust_agent_enabled(cfg) is True
    assert not any("enable --now hermes-gateway" in c for c in systemctl_calls)
    st_stuck = json.loads((seat_home / migrations.RUST_SWITCH_STATE).read_text(encoding="utf-8"))
    assert st_stuck["state"] == "failed" and st_stuck["phase"] == "rollback"
    assert st_stuck.get("backup_dir") == "/x/backups/pre-rust-agent-n15"

    # Seat-agent detects stuck rollback on next round and triggers retry_stuck_rust_rollback!
    disk_full["on"] = False
    monkeypatch.setattr(
        agent.pwd,
        "getpwnam",
        lambda u: types.SimpleNamespace(pw_dir=str(seat_home), pw_uid=1001, pw_gid=1001)
        if u == "bip"
        else (_ for _ in ()).throw(KeyError(u)),
    )
    ran_cmds = []

    def fake_seat_run(cmd, **kw):
        ran_cmds.append(cmd)
        assert "--retry-rust-rollback" in cmd
        migrations.retry_stuck_rust_rollback(hermes.Runner(), seat_home)
        return types.SimpleNamespace(returncode=0, stdout="", stderr="")

    retried = agent.retry_stuck_rust_rollbacks(runner=fake_seat_run, repo=str(repo_root))
    assert retried == [(1, 0)]
    assert len(ran_cmds) == 1
    # Now flipped back to Hermes, gateways restarted, rolled_back=True!
    assert bridgeconf.rust_agent_enabled(cfg) is False
    assert any("enable --now hermes-gateway.service" in c for c in systemctl_calls)
    st_fixed = json.loads((seat_home / migrations.RUST_SWITCH_STATE).read_text(encoding="utf-8"))
    assert st_fixed["state"] == "failed" and st_fixed["phase"] == "verify" and st_fixed["rolled_back"] is True
    assert st_fixed.get("backup_dir") == "/x/backups/pre-rust-agent-n15"
