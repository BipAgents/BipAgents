"""Tests for 1.3 verification fixes (D1, N15) and Hermes cohabitation (`coexist_hermes = true`)."""
from __future__ import annotations

import importlib.util
import io
import json
import os
import subprocess
import types
from pathlib import Path

import pytest

from bipinstall import bridgeconf, existing, hermes, migrations, search

ROOT = Path(__file__).resolve().parents[2]


def _seat_agent():
    spec = importlib.util.spec_from_file_location("seat_agent_13e", ROOT / "installer" / "cloud" / "seat-agent.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_d1_pretest_ensures_server_wide_searxng(tmp_path, monkeypatch):
    from functools import partial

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
    # Both defaults are bound at import time. Never inspect a host unit or invoke its real installer.
    monkeypatch.setattr(agent, "ensure_shared_search", partial(
        agent.ensure_shared_search, runner=agent.subprocess.run, unit_path=tmp_path / "bipagents-search.service",
    ))
    agent.prepare_pretest("a" * 40)
    assert not any("bipinstall.search ensure --system" in c for c in ran), ran
    ran.clear()
    module = repo / "installer/bipinstall/search.py"
    module.parent.mkdir(parents=True)
    module.touch()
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


    assert migrations.run(hermes.Runner(), tmp_path, own_hermes=False) == []


def test_retired_option_is_read_only_even_before_pull(tmp_path, monkeypatch, capsys):
    import hashlib
    from bipinstall import __main__ as cli
    monkeypatch.setenv("HOME", str(tmp_path))
    cfg = tmp_path / ".config/bipagents/bridge.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text('[bridge]\nlanguage = "fr"\n[hermes]\nhome = "~/.hermes"\n')
    h = tmp_path / ".hermes"
    h.mkdir()
    (h / "config.yaml").write_text("model: test\n")
    (cfg.parent / existing.RECORD).write_text(json.dumps({"preexisting": True, "home": str(h)}))
    def snapshot():
        return {p.relative_to(tmp_path): (p.stat().st_mtime_ns, hashlib.sha256(p.read_bytes()).digest())
                for p in tmp_path.rglob("*") if p.is_file()}
    with subprocess.Popen(["sleep", "60"]) as gateway:
        try:
            pid_file = h / "gateway.pid"
            pid_file.write_text(str(gateway.pid))
            before = snapshot()
            args = ["update", "--apply-to-my-hermes"]
            via_shell = subprocess.run(["bash", str(ROOT / "install.sh"), *args], capture_output=True,
                                       text=True, timeout=5, check=True)
            assert cli.main(args) == 0
            phrase = capsys.readouterr().out.strip()
            assert phrase == via_shell.stdout.strip()
            assert len(phrase.splitlines()) == 1 and phrase.startswith("Pour utiliser BipAgents")
            assert "bipagents switch-rust --keep-hermes" in phrase
            assert snapshot() == before and gateway.poll() is None and int(pid_file.read_text()) == gateway.pid
            assert cli.main(["switch-rust"]) != 0
            assert snapshot() == before
        finally:
            gateway.terminate()


def test_explicit_coexist_switch_never_stops_existing_hermes(tmp_path, monkeypatch):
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
    out = migrations.switch_rust_keep_hermes(runner, tmp_path)
    from bipinstall import hermes_auto
    assert hermes_auto.is_set(tmp_path) and not hermes_auto.enabled(tmp_path)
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
    """B2: `seat-agent.py` `ensure_shared_search` installs server-wide SearXNG and checks its unit."""
    agent = _seat_agent()
    repo = tmp_path / "repo"
    (repo / "installer" / "bipinstall").mkdir(parents=True)
    (repo / "installer" / "bipinstall" / "search.py").write_text("# stub\n")
    unit = tmp_path / "bipagents-search.service"
    ran = []
    monkeypatch.setattr(agent, "log", lambda *a: None)
    monkeypatch.setattr(agent, "open", lambda *a, **k: io.StringIO(), raising=False)

    def run(argv, **kw):
        ran.append(argv)
        unit.write_text("[Service]\n")
        return subprocess.CompletedProcess(argv, 0, "", "")

    assert agent.ensure_shared_search(repo=str(repo), runner=run, unit_path=str(unit))
    assert any("bipinstall.search" in " ".join(c) and "--system" in c for c in ran), ran
    assert ran[-1] == ["systemctl", "is-active", "--quiet", "bipagents-search.service"]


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


@pytest.mark.parametrize("podman", [False, True, "offline"])
def test_fresh_install_without_hermes_writes_rust_agent_true_and_skips_hermes_python(tmp_path, monkeypatch, request, podman):
    """1.3 (Alex): a brand-new personal install writes `rust_agent = true`, creates Hermes-compatible profiles directly
    in Python, and NEVER downloads Hermes Python or installs a Hermes gateway."""
    from bipinstall import __main__ as cli, models, rustbridge
    from bipinstall.detect import Machine
    from bipinstall.ports import Ports

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(cli, "detect", lambda: Machine("linux", "x86_64", 8, 4, "box", "box.tail.ts.net", lan_addresses=[]))
    monkeypatch.setattr(cli, "pick_block", lambda wanted=None: Ports(8640))
    if podman:
        calls = request.getfixturevalue("sandbox_podman")
        if podman == "offline":
            from bipinstall import rust_sandbox
            monkeypatch.setattr(rust_sandbox, "_run", lambda cmd, timeout: (1, "offline"))
    else:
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

    answers = iter(["1", "1", ""] + (["n"] if podman else []) + ["1", "Léa", "y"])
    monkeypatch.setattr("builtins.input", lambda prompt="": next(answers))
    rc = cli.main(["--no-tailscale"])
    if podman is True:
        assert [c[1] for c in calls] == ["image", "pull", "run", "image", "tag", "image"]
    assert rc == 0
    cfg = tmp_path / ".config" / "bipagents" / "bridge.toml"
    assert cfg.is_file()
    assert bridgeconf.rust_agent_enabled(cfg) is True
    import yaml
    profile = yaml.safe_load((tmp_path / ".hermes/profiles/lea/config.yaml").read_text())
    if podman is True:
        assert profile["terminal"]["backend"] == "docker" and "isolated = true" in cfg.read_text()
    else:
        assert "isolated = true" not in cfg.read_text()
        assert profile["platform_toolsets"]["api_server"] == ["web", "memory", "clarify", "todo"]
    assert (tmp_path / ".hermes" / "profiles" / "lea" / "config.yaml").is_file()
    assert (tmp_path / ".hermes" / "profiles" / "lea" / "SOUL.md").is_file()
    assert (tmp_path / ".hermes" / "profiles" / "lea" / ".env").is_file()


def _async_val(v):
    async def _c():
        return v
    return _c()


HERMES_BENCH = ROOT / "scripts" / "release-battery" / "hermes_bench.py"


def test_a_hermes_the_installer_did_not_see_keeps_a_copy_of_its_files(tmp_path, monkeypatch, capsys):
    """Installed by root, by Nix or opened from its disk image: no ~/.local/bin/hermes, so its config.yaml was replaced
    without a copy (30/12)."""
    monkeypatch.setattr(hermes, "hermes_home", lambda: tmp_path / ".hermes")
    folder = tmp_path / ".hermes" / "profiles" / "bip"
    folder.mkdir(parents=True)
    theirs = {tmp_path / ".hermes" / "config.yaml": "model:\n  default: le-mien\n", folder / "config.yaml": "a: 1\n",
              folder / "SOUL.md": "Je suis Bip.\n"}
    for path, text in theirs.items():
        path.write_text(text)
        path.chmod(0o600)
    model = hermes.Model(provider="custom", name="m", base_url="http://127.0.0.1:1/v1", api_key="k")

    def install(dry):
        runner = hermes.Runner(dry=dry)
        hermes.setup_rust_hub(runner, model)
        hermes.create_rust_agent(runner, "bip", description="d", soul="Nouveau", model=model)
    install(True)
    assert all(path.read_text() == text for path, text in theirs.items())
    assert not list(tmp_path.rglob("*.before-bipagents"))
    install(False)
    said = capsys.readouterr().out
    install(False)   # a second run never takes our file for theirs
    for path, text in theirs.items():
        copy = path.with_name(path.name + ".before-bipagents")
        assert path.read_text() != text and copy.read_text() == text and copy.stat().st_mode & 0o777 == 0o600
        assert str(copy) in said


# scripts/ stays private (scripts/public-paths.txt): the public repository has no release battery to check
@pytest.mark.skipif(not HERMES_BENCH.is_file(), reason="scripts/release-battery/ is private, not in this export")
def test_hermes_bench_version_only_detects_rust_when_engine_is_rust():
    """Battery fix: `hermes_bench.py` `version()` must NOT treat `engine='hermes', engine_ready=True` as Rust!"""
    bench_src = HERMES_BENCH.read_text(encoding="utf-8")
    assert 'bhealth.get("engine") == "rust"' in bench_src
    assert 'bhealth.get("engine_ready") is not None' not in bench_src


def test_b_n2_c_n5_coexist_never_runs_or_proposes_hermes_migrations_or_restarts_gateway(tmp_path, monkeypatch):
    """B-n2 + C-n5: in cohabitation mode, Hermes-only migrations (`hub_key`, `hub_runs`, etc.) are NEVER
    proposed or applied (even with `own_hermes=True` / `--apply-to-my-hermes`), `~/.hermes/.env` and
    `~/.hermes/config.yaml` stay byte-identical, the Hermes gateway is NEVER restarted, and the repeated
    'Un réglage réservé à Hermes…' line never appears."""
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("LANG", "fr_FR.UTF-8")
    monkeypatch.setattr(migrations, "STATE", tmp_path / ".local" / "state" / "bipagents" / "migrations.json")

    h_home = tmp_path / ".hermes"
    h_home.mkdir(parents=True)
    env_before = "OPENAI_API_KEY=sk-user-only\n"
    cfg_before = "model:\n  default: glm-5.3-flash\n"
    (h_home / ".env").write_text(env_before, encoding="utf-8")
    (h_home / "config.yaml").write_text(cfg_before, encoding="utf-8")

    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    (cfg_dir / existing.RECORD).write_text(json.dumps({"preexisting": True, "coexist": True, "home": str(h_home)}))
    (cfg_dir / "bridge.toml").write_text(
        f'bridge_key = "k"\n[hermes]\nhome = "{h_home}"\nrust_agent = true\ncoexist_hermes = true\n',
        encoding="utf-8",
    )

    ran = []
    runner = hermes.Runner()
    runner.run = lambda cmd, **kw: ran.append(list(cmd) if isinstance(cmd, (list, tuple)) else [str(cmd)]) or ""

    # Even with own_hermes=True (simulating `--apply-to-my-hermes`), nothing Hermes-only runs or prints!
    other_bridge = [mid for mid, _ in migrations.MIGRATIONS if mid in migrations.BRIDGE_ONLY]
    migrations.mark(other_bridge, runner)
    said = migrations.run(runner, tmp_path, own_hermes=True)
    assert said == [], f"expected zero Hermes-only lines in coexist mode, got: {said}"
    assert not any("apply-to-my-hermes" in s or "réservé à Hermes" in s for s in said)

    # Direct calls to hub_key / hub_runs also refuse to touch ~/.hermes or restart gateways!
    migrations.hub_key(runner, tmp_path)
    migrations.hub_runs(runner, tmp_path)
    assert (h_home / ".env").read_text(encoding="utf-8") == env_before
    assert (h_home / "config.yaml").read_text(encoding="utf-8") == cfg_before
    assert ran == [], f"must never invoke systemctl/launchctl/hermes in coexist mode, got: {ran}"

    # Pre-switch 1.2 existing Hermes: multiple pending Hermes-only migrations produce AT MOST 1 notice (never 4x),
    # and never suggest `--apply-to-my-hermes`.
    (cfg_dir / "bridge.toml").write_text(
        f'bridge_key = "k"\n[hermes]\nhome = "{h_home}"\nrust_agent = false\n',
        encoding="utf-8",
    )
    said_pre = migrations.run(runner, tmp_path, own_hermes=False)
    hermes_only_lines = [s for s in said_pre if "réservé à Hermes" in s or "Hermes-only" in s]
    assert len(hermes_only_lines) == 1, f"C-n5: must emit at most 1 notice, never 4x: {said_pre}"
    assert all("--apply-to-my-hermes" not in s for s in said_pre), said_pre


@pytest.mark.parametrize("podman", [False, True])
def test_b_n3_fresh_install_alongside_existing_hermes_goes_straight_to_cohabitation(tmp_path, monkeypatch, request, podman, capsys):
    """B-n3: fresh 1.3 install when choosing 'I already have Hermes' MUST install directly in cohabitation mode
    (`rust_agent = true`, `coexist_hermes = true`), with ZERO writes to `~/.hermes`, ZERO gateway restarts,
    NO `hermes_auto`, and A-1 memory baseline seeded."""
    import hashlib
    from bipinstall import __main__ as cli, hermes_auto, rustbridge
    from bipinstall.detect import Machine
    from bipinstall.ports import Ports

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(migrations, "STATE", tmp_path / ".local" / "state" / "bipagents" / "migrations.json")
    monkeypatch.setattr(cli, "detect", lambda: Machine("linux", "x86_64", 8, 4, "box", "box.tail.ts.net", lan_addresses=[]))
    monkeypatch.setattr(cli, "pick_block", lambda wanted=None: Ports(8640))
    if podman:
        calls = request.getfixturevalue("sandbox_podman")
    else:
        monkeypatch.setattr(cli.hermes, "sandbox_runtime", lambda: None)
    monkeypatch.setattr(cli, "install_command", lambda runner: None, raising=False)
    from bipinstall import upgrade as upgrade_mod
    monkeypatch.setattr(upgrade_mod, "install_command", lambda runner: None)
    monkeypatch.setattr(rustbridge, "asset", lambda *a, **k: "bipbridge-linux-x86_64.tar.gz")

    # Build a realistic preexisting ~/.hermes with main + coach profiles and memory entries
    h_home = tmp_path / ".hermes"
    (h_home / "memories").mkdir(parents=True)
    (h_home / "config.yaml").write_text("model:\n  default: glm-5.3-flash\n", encoding="utf-8")
    (h_home / ".env").write_text("OPENAI_API_KEY=sk-existing\n", encoding="utf-8")
    (h_home / "memories" / "MEMORY.md").write_text("Mon chat s'appelle Pixel.\n", encoding="utf-8")
    (h_home / "memories" / "USER.md").write_text("Vit à Bordeaux.\n", encoding="utf-8")
    coach = h_home / "profiles" / "coach"
    (coach / "memories").mkdir(parents=True)
    (coach / "config.yaml").write_text("model:\n  default: glm-5.3-flash\n", encoding="utf-8")

    def snapshot_tree(root: Path):
        out = {}
        for p in sorted(root.rglob("*")):
            rel = str(p.relative_to(root))
            if p.is_file():
                out[rel] = hashlib.sha256(p.read_bytes()).hexdigest()
            elif p.is_dir():
                out[rel + "/"] = "dir"
        return out

    before_hermes = snapshot_tree(h_home)

    ex = existing.Existing(
        home=h_home,
        version="1.0.2",
        commit="59e88db4b",
        multiplex=True,
        api_enabled=False,
        api_host=None,
        api_port=None,
        profiles=[
            existing.Profile(name="default", api_key=None, terminal="local", description="Main"),
            existing.Profile(name="coach", api_key=None, terminal="local", description="Sport"),
        ],
        model="glm-5.3-flash",
        gateway="service",
    )

    def _fake_finish(inst, machine, runner, args, steps, total, sandbox, bot_chat=False):
        bridgeconf.write(inst.bridge_config, cli.bridge_toml(inst), removing=bridgeconf.ANY)
        return 0

    monkeypatch.setattr(cli, "finish", _fake_finish)
    monkeypatch.setattr(cli, "gateway_service", lambda *a, **k: (_ for _ in ()).throw(AssertionError("must never install/start Hermes gateway")))


    ran = []
    runner = hermes.Runner()
    runner.run = lambda cmd, **kw: ran.append(list(cmd) if isinstance(cmd, (list, tuple)) else [str(cmd)]) or ""

    import argparse
    args = argparse.Namespace(ports=None, push_service=None, no_tailscale=True)
    answers = iter(["1,2", "Hermes", "Coach", "y"])
    monkeypatch.setattr("builtins.input", lambda prompt="": next(answers))

    rc = cli.install_on_existing(args, runner, cli.detect(), ex)
    output = capsys.readouterr().out
    assert "bipagents update" in output and "Podman" in output
    assert "local profiles run on this machine" not in output
    if podman:
        assert [c[1] for c in calls] == ["image", "pull", "run", "image", "tag", "image"]
    assert rc == 0

    assert hermes_auto.is_set() and not hermes_auto.enabled()
    assert json.loads((tmp_path / hermes_auto.SETTINGS).read_text())[hermes_auto.KEY] is False

    # 1. bridge.toml is directly in 1.3 cohabitation mode!
    cfg = tmp_path / ".config" / "bipagents" / "bridge.toml"
    assert cfg.is_file()
    assert bridgeconf.rust_agent_enabled(cfg) is True
    assert bridgeconf.coexist_hermes_enabled(cfg) is True

    # 2. ZERO files created, removed, or modified anywhere inside ~/.hermes!
    assert snapshot_tree(h_home) == before_hermes, "B-n3: ~/.hermes must be 100% untouched byte-for-byte!"

    # 3. ZERO gateway restart commands or hermes CLI calls!
    assert ran == [], f"B-n3: must never run hermes/systemctl/launchctl: {ran}"

    # 4. A-1 memory trust baseline was seeded for `default`!
    baseline_path = tmp_path / ".local" / "share" / "bipagents" / "coexist-authored" / "default.json"
    assert baseline_path.is_file()
    digests = set(json.loads(baseline_path.read_text(encoding="utf-8")))
    assert hashlib.sha256("Mon chat s'appelle Pixel.".encode("utf-8")).hexdigest() in digests
    assert hashlib.sha256("Vit à Bordeaux.".encode("utf-8")).hexdigest() in digests



@pytest.mark.parametrize("failure", ["no_unit", "inactive", "no_results"])
def test_offer_search_cannot_switch_on_healthz_alone(tmp_path, monkeypatch, failure):
    """Health can be green while SearXNG is down or returns no usable result."""
    cfg = tmp_path / ".config/bipagents/bridge.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text('cloud = true\n[hermes]\nrust_agent = false\n')
    unit = tmp_path / search.SERVICE_NAME
    if failure != "no_unit":
        unit.touch()

    def empty(url):
        raise RuntimeError("no results")

    original = search.ensure_local_search
    monkeypatch.setattr(search, "ensure_local_search", lambda home, **kw: original(
        home, **kw, system_os="Linux", system_unit=unit, health_check=lambda _: True,
        run_cmd=lambda argv: subprocess.CompletedProcess(argv, int(failure == "inactive")),
        verifier=empty if failure == "no_results" else lambda _: {"ok": True},
    ))
    from bipinstall import rustbridge
    monkeypatch.setattr(rustbridge, "cli", lambda _: pytest.fail("tried switching before search was ready"))
    with pytest.raises(migrations.NotYet):
        migrations.switch_to_rust_agent(hermes.Runner(), tmp_path)
    assert migrations._read_rust_switch_state(tmp_path)["phase"] == "search"
    assert not bridgeconf.rust_agent_enabled(cfg)


@pytest.mark.parametrize("status", ["failed", "skipped", "rolled_back"])
def test_system_ensure_signals_failure_to_122_manager(monkeypatch, status):
    monkeypatch.setattr(search, "ensure_local_search", lambda *a, **k: {"status": status})
    assert search.main(["ensure", "--system"]) != 0


def test_seat_search_interruption_partial_and_recovery(tmp_path, monkeypatch):
    agent = _seat_agent()
    repo = tmp_path / "shared"
    module = repo / "installer/bipinstall/search.py"
    module.parent.mkdir(parents=True)
    module.touch()
    unit = tmp_path / search.SERVICE_NAME
    state = tmp_path / "state.json"
    logs, commands = [], []
    monkeypatch.setattr(agent, "log", logs.append)
    real_open = open
    monkeypatch.setattr(agent, "open", lambda name, *a, **kw: (
        io.StringIO() if name == "/var/log/bipagents-search.log" else real_open(name, *a, **kw)), raising=False)

    def run(argv, **kw):
        if argv[0] == "systemctl":
            return subprocess.CompletedProcess(argv, int(len(commands) < 4))
        commands.append(argv)
        if len(commands) == 1:
            raise subprocess.TimeoutExpired(argv, 300)
        if len(commands) > 2:
            unit.touch()
        return subprocess.CompletedProcess(argv, 0)

    def attempt(now):
        return agent.ensure_shared_search(str(repo), runner=run, unit_path=unit, state_path=state, now=now)

    now = 1000
    delay = 0
    for incident in ("timeout", "missing unit", "inactive unit"):
        assert not attempt(now), incident
        saved = json.loads(state.read_text())
        later = saved["retry_at"]
        assert later - now > delay
        delay = later - now
        before = len(commands)
        assert not attempt(later - 1) and len(commands) == before
        now = later
        assert "not ready" in logs[-1]
    assert attempt(now)
    assert all("--strict" in cmd for cmd in commands)
    assert not json.loads(state.read_text()).get("retry_at")
    assert len(commands) == 4 and logs[-1].endswith("ready")


def test_host_search_failure_reaches_legacy_beat_without_engine_details(tmp_path, monkeypatch):
    cfg = tmp_path / ".config/bipagents/bridge.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text('cloud = true\n[hermes]\nrust_agent = false\n')
    unit = tmp_path / search.SERVICE_NAME
    note = tmp_path / "host.failure"
    monkeypatch.setattr(search, "SYSTEM_FAILURE", note)
    monkeypatch.setattr(search, "SYSTEM_UNIT_PATH", unit)
    monkeypatch.setattr(search.os, "geteuid", lambda: 0)
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    original = search.ensure_local_search

    def host(*args, **kw):
        raise RuntimeError("fr-FR returned 0 usable results (SSL, private engine detail)")

    monkeypatch.setattr(search, "ensure_searxng_service", host)
    opts = dict(system_os="Linux", system_unit=unit, probe=lambda *a, **k: ("podman", None))
    result = original(tmp_path, system_service=True, **opts, say=lambda _: None)
    assert result["status"] == "failed"
    monkeypatch.setattr(search, "ensure_local_search", lambda h, **kw: original(h, **opts, **kw))
    with pytest.raises(migrations.NotYet):
        migrations.switch_to_rust_agent(hermes.Runner(), tmp_path)
    beat = _seat_agent().rust_switch_beat_fields(str(tmp_path))
    assert beat["rust_switch_failed"] == "search: TLS verification failed; check the 443 door redirect"
    assert len(beat["rust_switch_failed"]) < 120
    assert migrations.RUST_AGENT in migrations.pending()
    assert not bridgeconf.rust_agent_enabled(cfg)
    monkeypatch.setattr(search, "ensure_searxng_service", lambda **kw: {"status": "unchanged"})
    original(tmp_path, system_service=True, **opts, say=lambda _: None)
    assert not note.exists()


def test_legacy_pretest_repairs_existing_unit_from_root_checkout_only(tmp_path, monkeypatch):
    from bipinstall import shared_hermes
    calls = []
    monkeypatch.setenv("BIPAGENTS_OFFER_SERVER", "1")
    monkeypatch.setattr(shared_hermes, "open", lambda *a, **kw: io.StringIO(), raising=False)
    monkeypatch.setattr(search, "ensure_local_search", lambda *a, **kw: calls.append(kw["system_service"]))
    monkeypatch.setattr(search, "SYSTEM_UNIT_PATH", tmp_path / search.SERVICE_NAME)
    monkeypatch.setattr(search, "DOORS_RULES", tmp_path / "doors.nft")
    search.DOORS_RULES.touch()
    monkeypatch.setattr(shared_hermes, "REPO", Path("/usr/local/lib/bipagents/repo-pretest"))
    shared_hermes._repair_pretest_search()
    assert calls == []  # absent: 1.2.2 will invoke ensure itself
    search.SYSTEM_UNIT_PATH.touch()
    shared_hermes._repair_pretest_search()
    assert calls == [True]
    monkeypatch.setenv("BIPAGENTS_SEARCH_FOLLOWS", "1")
    shared_hermes._repair_pretest_search()
    assert calls == [True]
    monkeypatch.delenv("BIPAGENTS_SEARCH_FOLLOWS")
    monkeypatch.setattr(shared_hermes, "REPO", tmp_path)
    shared_hermes._repair_pretest_search()
    assert calls == [True]
