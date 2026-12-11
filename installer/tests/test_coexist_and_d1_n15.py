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
    assert "coexist_hermes = true" not in out  # C9: plain wording, no technical config key
    assert "remis comme avant BipAgents" in out  # C10: accurate restoration wording
    assert bridgeconf.rust_agent_enabled(cfg) is True
    assert bridgeconf.coexist_hermes_enabled(cfg) is True
    # Their Hermes gateway was NEVER stopped or disabled!
    assert not any("hermes-gateway" in " ".join(c) or "bootout" in " ".join(c) for c in ran), ran
    # Their custom MCP server stays untouched in ~/.hermes/config.yaml!
    assert "custom:" in (h_home / "config.yaml").read_text(encoding="utf-8")


def test_b1_linux_ensure_local_search_with_bridge_toml_and_no_setup_json(tmp_path):
    """B1: real Linux `ensure_local_search` with an existing `bridge.toml` and NO `setup.json` (both home Linux install
    and claimed offer place with `cloud = true`) MUST NOT crash with NameError."""
    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    # 1. Home Linux install (no cloud=true, no setup.json): dry run proceeds cleanly without NameError.
    (cfg_dir / "bridge.toml").write_text('bridge_key = "k"\n')
    res_home = search.ensure_local_search(
        tmp_path,
        system_service=False,
        system_os="Linux",
        system_unit=tmp_path / "absent.service",
        dry=True,
        say=lambda m: None,
        health_check=lambda url: False,
    )
    assert res_home["status"] == "dry_run", res_home

    # 2. Claimed offer place (cloud = true, setup.json removed at pairing): fails closed with shared_system_missing.
    (cfg_dir / "bridge.toml").write_text('bridge_key = "k"\ncloud = true\n')
    ran = []
    res_offer = search.ensure_local_search(
        tmp_path,
        system_service=False,
        system_os="Linux",
        system_unit=tmp_path / "absent.service",
        say=lambda m: None,
        health_check=lambda url: False,
        run_cmd=lambda argv: ran.append(argv) or subprocess.CompletedProcess(argv, 0, "", ""),
    )
    assert res_offer["status"] == "failed" and res_offer["reason"] == "shared_system_missing", res_offer
    assert ran == []


def test_b2_d1_claimed_offer_place_without_shared_search_stays_fail_closed(tmp_path, monkeypatch):
    """B2 + D1: a claimed offer place (`cloud = true`, NO `setup.json`) with missing shared SearXNG MUST return
    NotYet and NEVER switch to Rust with `--skip-search`."""
    from bipinstall import drain, rustbridge

    monkeypatch.setattr(migrations, "STATE", tmp_path / ".local" / "state" / "bipagents" / "migrations.json")
    cfg = tmp_path / ".config" / "bipagents" / "bridge.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text('bridge_key = "k"\ncloud = true\n[hermes]\nhome = "~/.hermes"\n')
    assert not migrations.is_place(tmp_path)  # claimed: no setup.json
    assert migrations.is_offer_place(tmp_path)  # still recognized as offer place!

    real_ensure = search.ensure_local_search
    monkeypatch.setattr(
        search,
        "ensure_local_search",
        lambda home, **kw: real_ensure(
            home,
            system_os="Linux",
            system_unit=tmp_path / "absent.service",
            health_check=lambda url: False,
            **kw,
        ),
    )
    monkeypatch.setattr(drain, "until_quiet", lambda **kw: "")
    monkeypatch.setattr(drain, "done", lambda: None)
    monkeypatch.setattr(rustbridge, "cli", lambda home: ["/bin/false"])
    other_ids = [mid for mid, _ in migrations.MIGRATIONS if mid != migrations.RUST_AGENT]
    migrations.mark(other_ids, hermes.Runner())

    said = migrations.run(hermes.Runner(), tmp_path, own_hermes=True)
    assert not bridgeconf.rust_agent_enabled(cfg), said
    assert migrations.RUST_AGENT in migrations.pending()
    st = json.loads((tmp_path / migrations.RUST_SWITCH_STATE).read_text(encoding="utf-8"))
    assert st["state"] == "failed" and st["phase"] == "search"


def test_b2_seat_agent_ensure_shared_search_runs_outside_update_order(tmp_path, monkeypatch):
    """B2: `seat-agent.py` `ensure_shared_search` installs server-wide SearXNG when missing and skips when present."""
    agent = _seat_agent()
    repo = tmp_path / "repo"
    (repo / "installer" / "bipinstall").mkdir(parents=True)
    (repo / "installer" / "bipinstall" / "search.py").write_text("# stub\n")
    unit = tmp_path / "bipagents-search.service"
    ran = []
    monkeypatch.setattr(agent, "log", lambda *a: None)
    monkeypatch.setattr(agent, "open", lambda *a, **k: io.StringIO(), raising=False)
    ok = agent.ensure_shared_search(
        repo=str(repo),
        runner=lambda argv, **kw: ran.append(argv) or subprocess.CompletedProcess(argv, 0, "", ""),
        unit_path=str(unit),
    )
    assert ok is True
    assert any("bipinstall.search" in " ".join(c) and "--system" in c for c in ran), ran

    # Once the system unit file exists, ensure_shared_search is a fast no-op.
    unit.write_text("[Service]\n")
    ran.clear()
    assert agent.ensure_shared_search(repo=str(repo), runner=lambda *a, **k: ran.append(a), unit_path=str(unit)) is False
    assert ran == []


def test_n15_retry_killed_after_flag_flip_finishes_gateways_and_clears_rollback(tmp_path, monkeypatch):
    """N15: if rollback was killed AFTER writing `rust_agent = false` but BEFORE re-enabling Hermes gateways and
    restarting the bridge, `retry_stuck_rust_rollback` AND `seat-agent.py` MUST finish steps 3-5."""
    from bipinstall import rustbridge

    monkeypatch.setattr(migrations, "STATE", tmp_path / ".local" / "state" / "bipagents" / "migrations.json")
    cfg = tmp_path / ".config" / "bipagents" / "bridge.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text('bridge_key = "k"\n[hermes]\nrust_agent = false\n')
    units = tmp_path / ".config" / "systemd" / "user"
    units.mkdir(parents=True)
    (units / "hermes-gateway.service").write_text("[Service]\n")
    st_path = tmp_path / migrations.RUST_SWITCH_STATE
    st_path.parent.mkdir(parents=True)
    st_path.write_text(json.dumps({"state": "failed", "phase": "rollback", "rolled_back": False, "at": 1}))

    restarted = []
    monkeypatch.setattr(rustbridge, "cli", lambda home: None)
    monkeypatch.setattr(rustbridge, "restart", lambda home: restarted.append(home))
    monkeypatch.setattr(search, "configure_hermes_local_search", lambda *a, **k: 0)
    import platform as _plat
    monkeypatch.setattr(_plat, "system", lambda: "Linux")

    cmds = []
    runner = hermes.Runner()
    monkeypatch.setattr(runner, "run", lambda argv, **kw: cmds.append(" ".join(argv)) or "")
    out = migrations.retry_stuck_rust_rollback(runner, tmp_path)
    assert out.startswith("recovered stuck rollback:"), out
    assert any("enable --now hermes-gateway.service" in c for c in cmds), cmds
    assert restarted == [tmp_path]
    st = json.loads(st_path.read_text(encoding="utf-8"))
    assert st["phase"] == "verify" and st["rolled_back"] is True


def test_c4_cohabitation_refused_on_offer_place_and_without_preexisting_hermes(tmp_path):
    """C4: `switch_rust_keep_hermes` MUST refuse on offer places (`cloud = true` or `setup.json`) AND when no
    preexisting personal Hermes exists — even on `--dry-run`."""
    import pytest

    cfg = tmp_path / ".config" / "bipagents" / "bridge.toml"
    cfg.parent.mkdir(parents=True)

    # 1. Offer place (cloud = true) with preexisting record still refused!
    cfg.write_text('bridge_key = "k"\ncloud = true\n[hermes]\nhome = "~/.hermes"\n')
    (cfg.parent / existing.RECORD).write_text(json.dumps({"preexisting": True}))
    with pytest.raises(migrations.NotYet):
        migrations.switch_rust_keep_hermes(hermes.Runner(dry=True), tmp_path)

    # 2. Normal install WITHOUT preexisting Hermes refused!
    cfg.write_text('bridge_key = "k"\n[hermes]\nhome = "~/.hermes"\n')
    (cfg.parent / existing.RECORD).unlink()
    with pytest.raises(migrations.NotYet):
        migrations.switch_rust_keep_hermes(hermes.Runner(dry=True), tmp_path)


def test_c8_prefers_french_defaults_to_english_when_lang_empty(tmp_path, monkeypatch):
    """C8: empty LANG/LC_ALL/LC_MESSAGES defaults to English; only `fr*` enables French."""
    for var in ("LANG", "LC_ALL", "LC_MESSAGES"):
        monkeypatch.delenv(var, raising=False)
    assert migrations._prefers_french(tmp_path) is False
    monkeypatch.setenv("LANG", "fr_FR.UTF-8")
    assert migrations._prefers_french(tmp_path) is True
    monkeypatch.setenv("LANG", "en_US.UTF-8")
    assert migrations._prefers_french(tmp_path) is False


def test_b3_cleanup_empty_default_profile_removes_ghost_only(tmp_path):
    """B3: empty ghost `~/.hermes/profiles/default` is removed cleanly; real profile with config.yaml is preserved."""
    h_home = tmp_path / ".hermes"
    ghost = h_home / "profiles" / "default"
    (ghost / "memories").mkdir(parents=True)
    (ghost / "memories" / ".prompt-day.json").write_text("{}")
    migrations._cleanup_empty_default_profile(h_home)
    assert not ghost.exists()

    # If it has config.yaml (a real profile), NEVER delete it!
    ghost.mkdir(parents=True)
    (ghost / "config.yaml").write_text("model:\n  default: test\n")
    migrations._cleanup_empty_default_profile(h_home)
    assert ghost.exists()


def test_fresh_install_without_hermes_writes_rust_agent_true_and_skips_hermes_python(tmp_path, monkeypatch):
    """1.3 (Alex): a brand-new personal install writes `rust_agent = true`, creates Hermes-compatible profiles directly
    in Python, and NEVER downloads Hermes Python or installs a Hermes gateway."""
    from bipinstall import __main__ as cli, models, rustbridge
    from bipinstall.detect import Machine
    from bipinstall.ports import Ports

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(cli, "detect", lambda: Machine("linux", "x86_64", 8, 4, "box", "box.tail.ts.net", lan_addresses=[]))
    monkeypatch.setattr(cli, "pick_block", lambda wanted=None: Ports(8640))
    monkeypatch.setattr(cli.hermes, "sandbox_runtime", lambda: None)
    monkeypatch.setattr(cli, "pocket_running", lambda: True)
    monkeypatch.setattr(cli, "own_voice_model", lambda args, machine: [])
    monkeypatch.setattr(cli.models, "discover", lambda addresses: _async_val([models.Server("http://192.168.1.30:8888/v1", "vLLM", ["glm"])]))
    monkeypatch.setattr(cli.models, "check", lambda *a, **k: _async_val(models.ModelCheck(ok=True, seconds=0.1, vision=True)))
    def _fake_finish(inst, *a, **k):
        if not a[1].dry:
            bridgeconf.write(inst.bridge_config, cli.bridge_toml(inst), removing=bridgeconf.ANY)
        return 0

    monkeypatch.setattr(cli, "finish", _fake_finish)
    monkeypatch.setattr(rustbridge, "asset", lambda *a, **k: "bipbridge-linux-x86_64.tar.gz")
    monkeypatch.setattr(migrations, "STATE", tmp_path / ".local" / "state" / "bipagents" / "migrations.json")
    monkeypatch.setattr(cli.hermes, "install", lambda *a, **k: (_ for _ in ()).throw(AssertionError("hermes.install must NOT run on fresh 1.3 install!")))
    monkeypatch.setattr(cli, "gateway_service", lambda *a, **k: (_ for _ in ()).throw(AssertionError("gateway_service must NOT run on fresh 1.3 install!")))
    from bipinstall import account, existing as existing_mod
    monkeypatch.setattr(account, "ensure_user_services", lambda say: True)
    monkeypatch.setattr(existing_mod, "detect_existing", lambda: None)

    answers = iter(["1", "1", "", "1", "Léa", "y"])
    monkeypatch.setattr("builtins.input", lambda prompt="": next(answers))
    rc = cli.main(["--no-tailscale"])
    assert rc == 0
    cfg = tmp_path / ".config" / "bipagents" / "bridge.toml"
    assert cfg.is_file()
    assert bridgeconf.rust_agent_enabled(cfg) is True
    assert (tmp_path / ".hermes" / "profiles" / "lea" / "config.yaml").is_file()
    assert (tmp_path / ".hermes" / "profiles" / "lea" / "SOUL.md").is_file()
    assert (tmp_path / ".hermes" / "profiles" / "lea" / ".env").is_file()


def _async_val(v):
    async def _c():
        return v
    return _c()


def test_hermes_bench_version_only_detects_rust_when_engine_is_rust():
    """Battery fix: `hermes_bench.py` `version()` must NOT treat `engine='hermes', engine_ready=True` as Rust!"""
    bench_src = (ROOT / "scripts" / "release-battery" / "hermes_bench.py").read_text(encoding="utf-8")
    assert 'bhealth.get("engine") == "rust"' in bench_src
    assert 'bhealth.get("engine_ready") is not None' not in bench_src
