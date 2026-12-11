"""Tests for 1.3 verification fixes (D1, N15) and Hermes cohabitation (`coexist_hermes = true`)."""
from __future__ import annotations

import importlib.util
import io
import json
import os
import subprocess
import types
from pathlib import Path

from bipinstall import bridgeconf, existing, hermes, migrations, search

ROOT = Path(__file__).resolve().parents[2]


def _seat_agent():
    spec = importlib.util.spec_from_file_location("seat_agent_13e", ROOT / "installer" / "cloud" / "seat-agent.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_d1_pretest_ensures_server_wide_searxng(tmp_path, monkeypatch):
    agent = _seat_agent()
    ran = []
    monkeypatch.setattr(
        agent.subprocess,
        "run",
        lambda argv, **kw: ran.append(" ".join(argv)) or subprocess.CompletedProcess(argv, 0, "", ""),
    )
    repo = tmp_path / "repo-pretest"
    (repo / ".git").mkdir(parents=True)
    monkeypatch.setattr(agent, "PRETEST_REPO", str(repo))
    monkeypatch.setattr(agent, "shared_on", lambda: True)
    monkeypatch.setattr(agent, "log", lambda *a: None)
    monkeypatch.setattr(agent, "open", lambda *a, **k: io.StringIO(), raising=False)
    agent.prepare_pretest("b" * 40)
    assert any("bipinstall.search ensure --system" in c for c in ran), ran


def test_d1_leftover_user_unit_removed_once_system_unit_exists(tmp_path):
    user_unit = tmp_path / ".config" / "systemd" / "user" / search.SERVICE_NAME
    user_unit.parent.mkdir(parents=True)
    user_unit.write_text("[Service]\n")
    system_unit = tmp_path / "etc" / search.SERVICE_NAME
    system_unit.parent.mkdir(parents=True)
    system_unit.write_text("[Service]\n")
    ran = []
    res = search.ensure_local_search(
        tmp_path,
        system_service=False,
        system_os="Linux",
        system_unit=system_unit,
        say=lambda m: None,
        health_check=lambda url: True,
        run_cmd=lambda argv: ran.append(argv) or subprocess.CompletedProcess(argv, 0, "", ""),
    )
    assert res["status"] == "shared_system"
    assert res["cleaned_user_unit"] is True
    assert not user_unit.exists()
    assert ["systemctl", "--user", "disable", "--now", search.SERVICE_NAME] in ran


def test_d1_offer_place_never_installs_its_own_searxng(tmp_path):
    (tmp_path / ".config" / "bipagents").mkdir(parents=True)
    (tmp_path / ".config" / "bipagents" / "setup.json").write_text('{"seat": 1}\n')
    missing_system = tmp_path / "etc" / search.SERVICE_NAME
    ran = []
    res = search.ensure_local_search(
        tmp_path,
        system_service=False,
        system_os="Linux",
        system_unit=missing_system,
        say=lambda m: None,
        health_check=lambda url: False,
        run_cmd=lambda argv: ran.append(argv) or subprocess.CompletedProcess(argv, 0, "", ""),
    )
    assert res["status"] == "failed"
    assert res["reason"] == "shared_system_missing"
    assert not (tmp_path / ".config" / "systemd" / "user" / search.SERVICE_NAME).exists()
    assert ran == []


def test_n15_seat_agent_timeout_isolated_and_prefers_place_installer(tmp_path, monkeypatch):
    agent = _seat_agent()
    p1 = tmp_path / "p1"
    p2 = tmp_path / "p2"
    for p in (p1, p2):
        (p / ".config" / "bipagents").mkdir(parents=True)
        (p / ".config" / "bipagents" / "bridge.toml").write_text("[hermes]\nrust_agent = true\n")
        st = p / agent.RUST_SWITCH_STATE
        st.parent.mkdir(parents=True)
        st.write_text(json.dumps({"state": "failed", "phase": "rollback", "at": 1}))
    (p2 / "BipAgents" / "installer").mkdir(parents=True)

    monkeypatch.setattr(agent, "MAX_SEATS", 2)
    monkeypatch.setattr(agent, "account", lambda n: f"p{n}")
    monkeypatch.setattr(
        agent.pwd,
        "getpwnam",
        lambda u: types.SimpleNamespace(pw_dir=str(p1 if u == "p1" else p2), pw_uid=os.getuid()),
    )
    monkeypatch.setattr(agent, "log", lambda *a: None)
    seen = []

    def runner(argv, **kw):
        seen.append((argv, kw.get("timeout")))
        if "p1" in argv:
            raise subprocess.TimeoutExpired(argv, 45)
        return subprocess.CompletedProcess(argv, 0, "", "")

    res = agent.retry_stuck_rust_rollbacks(runner=runner, repo=str(tmp_path / "shared"))
    assert res == [(1, -1), (2, 0)], f"timeout on seat 1 must not skip seat 2: {res}"
    # Seat 2 MUST use its own `BipAgents/installer` in PYTHONPATH rather than SHARED_REPO!
    assert any(f"PYTHONPATH={p2 / 'BipAgents' / 'installer'}" in a for a in seen[1][0])
    assert seen[1][1] == 45


def test_n15_retry_respects_cap_and_cooldown(tmp_path, monkeypatch):
    agent = _seat_agent()
    p1 = tmp_path / "p1"
    (p1 / ".config" / "bipagents").mkdir(parents=True)
    (p1 / ".config" / "bipagents" / "bridge.toml").write_text("[hermes]\nrust_agent = true\n")
    st = p1 / agent.RUST_SWITCH_STATE
    st.parent.mkdir(parents=True)
    st.write_text(
        json.dumps(
            {
                "state": "failed",
                "phase": "rollback",
                "at": 1_800_000_000,
                "rollback_retries": 3,
                "rollback_retry_at": 1_800_000_000,
            }
        )
    )
    monkeypatch.setattr(agent, "MAX_SEATS", 1)
    monkeypatch.setattr(agent, "account", lambda n: "p1")
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda u: types.SimpleNamespace(pw_dir=str(p1), pw_uid=os.getuid()))
    monkeypatch.setattr(agent, "log", lambda *a: None)
    ran = []
    runner = lambda argv, **kw: ran.append(argv) or subprocess.CompletedProcess(argv, 0, "", "")  # noqa: E731
    # Within 3600s cooldown after 3 retries: skipped!
    assert agent.retry_stuck_rust_rollbacks(runner=runner, repo=str(tmp_path), now=1_800_001_000) == []
    assert ran == []
    # Past cooldown: retries again.
    assert agent.retry_stuck_rust_rollbacks(runner=runner, repo=str(tmp_path), now=1_800_004_000) == [(1, 0)]


def test_coexist_update_never_forces_switch_and_shows_clear_localized_notice(tmp_path, monkeypatch):
    monkeypatch.setattr(migrations, "STATE", tmp_path / ".local" / "state" / "bipagents" / "migrations.json")
    cfg = tmp_path / ".config" / "bipagents" / "bridge.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text('[bridge]\nlanguage = "fr"\n[hermes]\nhome = "~/.hermes"\n')
    (cfg.parent / existing.RECORD).write_text(json.dumps({"preexisting": True, "home": str(tmp_path / ".hermes")}))
    # Mark all migrations except RUST_AGENT done so we test the 1.3 update notice cleanly
    other_ids = [mid for mid, _ in migrations.MIGRATIONS if mid != migrations.RUST_AGENT]
    migrations.mark(other_ids, hermes.Runner())

    said = migrations.run(hermes.Runner(), tmp_path, own_hermes=False)
    assert len(said) == 1
    assert "bipagents switch-rust --keep-hermes" in said[0]
    assert "--apply-to-my-hermes" not in said[0]
    assert not bridgeconf.rust_agent_enabled(cfg)
    assert not bridgeconf.coexist_hermes_enabled(cfg)


def test_coexist_apply_to_my_hermes_never_stops_existing_hermes(tmp_path, monkeypatch):
    from bipinstall import drain, rustbridge

    monkeypatch.setattr(migrations, "STATE", tmp_path / ".local" / "state" / "bipagents" / "migrations.json")
    cfg = tmp_path / ".config" / "bipagents" / "bridge.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text('[bridge]\nlanguage = "fr"\n[hermes]\nhome = "' + str(tmp_path / ".hermes") + '"\n')
    (cfg.parent / existing.RECORD).write_text(
        json.dumps({"preexisting": True, "home": str(tmp_path / ".hermes"), "profiles": ["default"]})
    )
    h_home = tmp_path / ".hermes"
    h_home.mkdir(parents=True)
    (h_home / "config.yaml").write_text("model:\n  default: test\nmcp_servers:\n  custom:\n    url: http://127.0.0.1:9999\n")

    fake_cli = tmp_path / "fake-bipbridge"
    fake_cli.write_text('#!/bin/sh\necho \'{"backup_dir": "/tmp/fake-bkp"}\'\nexit 0\n')
    fake_cli.chmod(0o755)
    monkeypatch.setattr(rustbridge, "cli", lambda home: [str(fake_cli)])
    monkeypatch.setattr(rustbridge, "restart", lambda home: None)
    monkeypatch.setattr(drain, "until_quiet", lambda **kw: "")
    monkeypatch.setattr(drain, "done", lambda: None)
    monkeypatch.setattr(search, "ensure_local_search", lambda *a, **k: {"status": "ready", "message": "ok"})
    monkeypatch.setattr(migrations, "verify_rust_switch", lambda *a, **k: None)

    ran = []
    runner = hermes.Runner()
    real_run = runner.run

    def spy_run(cmd, **kw):
        ran.append(list(cmd) if isinstance(cmd, (list, tuple)) else [str(cmd)])
        return real_run(cmd, **kw)

    runner.run = spy_run
    out = migrations.switch_to_rust_agent(runner, tmp_path)
    assert "coexist_hermes = true" in out
    assert bridgeconf.rust_agent_enabled(cfg) is True
    assert bridgeconf.coexist_hermes_enabled(cfg) is True
    # Their Hermes gateway was NEVER stopped or disabled!
    assert not any("hermes-gateway" in " ".join(c) or "bootout" in " ".join(c) for c in ran), ran
    # Their custom MCP server stays untouched in ~/.hermes/config.yaml!
    assert "custom:" in (h_home / "config.yaml").read_text(encoding="utf-8")
