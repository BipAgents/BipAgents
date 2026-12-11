"""Tests for installer/bipinstall/search.py (stripped 1-process SearXNG, pinning, auto-update rollback)."""
from __future__ import annotations

import json
import subprocess

import pytest

from bipinstall import search


def test_pin_file_loads_valid_sha256_digest():
    pin = search.load_searxng_pin()
    assert pin["repository"] == "docker.io/searxng/searxng"
    assert pin["digest"].startswith("sha256:") and len(pin["digest"]) == 71
    assert pin["image"] == f"{pin['repository']}@{pin['digest']}"
    assert pin["license"] == "AGPL-3.0"


def test_render_searxng_settings_is_stripped_5_engines_json_only():
    yml = search.render_searxng_settings(secret_key="0" * 64)
    assert "use_default_settings: false" in yml
    assert "use_default_settings: true" not in yml
    assert "debug: false" in yml
    assert "enable_metrics: false" in yml
    assert 'contact_url: "https://bipagents.com"' in yml
    assert "    - json" in yml
    assert "    - html" not in yml
    assert "limiter: false" in yml
    assert "image_proxy: false" in yml
    assert "url: false" in yml  # valkey disabled
    assert "plugins: {}" in yml
    assert "doi_resolvers: {}" in yml
    assert 'autocomplete: ""' in yml
    # Exactly 5 lean engines (4 general web + Wikipedia), and NEVER google_cse (borrows blackle.com's CSE ID)
    assert yml.count("  - name: ") == 5
    for name in ("google", "yahoo", "bing", "duckduckgo", "wikipedia"):
        assert f"  - name: {name}" in yml
    assert "google_cse" not in yml
    assert "google cse" not in yml
    assert "blackle" not in yml.lower()


def test_render_searxng_systemd_unit_enforces_1_process_loopback_memory_cap_and_zero_logs(tmp_path):
    unit = search.render_searxng_systemd_unit(
        settings_path=tmp_path / "settings.yml",
        host="127.0.0.1",
        port=8888,
        memory_max="160M",
    )
    assert "-p 127.0.0.1:8888:8080" in unit
    assert "--memory 160m" in unit
    assert "--pids-limit 32" in unit
    assert "--read-only" in unit
    assert "--entrypoint /usr/local/searxng/.venv/bin/python" in unit
    assert "run_json_only.py" in unit
    assert "PYTHONOPTIMIZE=2" in unit
    assert "MALLOC_ARENA_MAX=2" in unit
    assert "StandardOutput=null" in unit
    assert search.SEARXNG_IMAGE in unit

    with pytest.raises(ValueError, match="non-loopback"):
        search.render_searxng_systemd_unit(settings_path=tmp_path / "settings.yml", host="0.0.0.0")


def test_write_searxng_layout_writes_settings_and_1proc_runner(tmp_path):
    sx_dir = tmp_path / "sx"
    cfg, runner = search.write_searxng_layout(sx_dir)
    assert cfg.is_file()
    assert runner.is_file()
    assert (sx_dir.stat().st_mode & 0o777) == 0o700
    assert (cfg.stat().st_mode & 0o777) == 0o644
    assert (runner.stat().st_mode & 0o777) == 0o644
    assert "use_default_settings: false" in cfg.read_text(encoding="utf-8")
    assert "google_cse" not in cfg.read_text(encoding="utf-8")
    assert "abort(404)" in runner.read_text(encoding="utf-8")


def test_ensure_searxng_service_rolls_back_automatically_on_failed_verify(tmp_path):
    old_digest = "sha256:" + "1" * 64
    new_digest = "sha256:" + "2" * 64
    pin_path = tmp_path / "pin.json"
    search.save_searxng_pin(digest=old_digest, version="2026.12.1", pin_path=pin_path)

    install_dir = tmp_path / "search"
    unit_path = tmp_path / "bipagents-search.service"
    commands = []

    def fake_run(argv):
        commands.append(argv)
        return subprocess.CompletedProcess(argv, 0, "", "")

    # 1. Initial install succeeds
    r1 = search.ensure_searxng_service(
        install_dir=install_dir,
        unit_path=unit_path,
        pin_path=pin_path,
        runtime="/usr/bin/podman",
        run_cmd=fake_run,
        verifier=lambda _u: {"ok": True},
    )
    assert r1["status"] == "updated"
    assert old_digest in unit_path.read_text(encoding="utf-8")

    # 2. Same digest & healthy -> unchanged (no pull/restart)
    commands.clear()
    r2 = search.ensure_searxng_service(
        install_dir=install_dir,
        unit_path=unit_path,
        pin_path=pin_path,
        runtime="/usr/bin/podman",
        run_cmd=fake_run,
        verifier=lambda _u: {"ok": True},
    )
    assert r2["status"] == "unchanged"
    assert commands == []

    # 3. Pin moves to broken digest -> rolls back to previous unit automatically!
    search.save_searxng_pin(digest=new_digest, version="2026.12.99", pin_path=pin_path)

    def failing_verify(_u):
        raise RuntimeError("FR search returned 0 results")

    r3 = search.ensure_searxng_service(
        install_dir=install_dir,
        unit_path=unit_path,
        pin_path=pin_path,
        runtime="/usr/bin/podman",
        run_cmd=fake_run,
        verifier=failing_verify,
    )
    assert r3["status"] == "rolled_back"
    assert old_digest in unit_path.read_text(encoding="utf-8")
    assert new_digest not in unit_path.read_text(encoding="utf-8")


def test_render_config_lua_enforces_loopback_and_zero_logging():
    lua = search.render_config_lua(port=8888, enabled_engines=("DuckDuckGo", "Bing", "Wikipedia"))
    assert "logging = false" in lua
    assert "debug = false" in lua
    assert 'binding_ip = "127.0.0.1"' in lua
    assert 'port = "8888"' in lua
    assert "production_use = false" in lua

    with pytest.raises(ValueError, match="non-loopback"):
        search.render_config_lua(host="0.0.0.0")


def test_ensure_local_search_offer_server_system_service_and_second_place_reuse(tmp_path):
    """Case 1: root installs 1 server-wide SearXNG; a second place on the same server reuses it without duplicating."""
    sys_unit = tmp_path / "etc" / "systemd" / "system" / search.SERVICE_NAME
    sys_dir = tmp_path / "etc" / "bipagents" / "search"
    place2_home = tmp_path / "home" / "bip2"
    place2_home.mkdir(parents=True)
    cmds = []

    def fake_run(argv):
        cmds.append(argv)
        return subprocess.CompletedProcess(argv, 0, "crun\n", "")

    # 1. Root installs the single server-wide SearXNG unit
    res_root = search.ensure_local_search(
        tmp_path,
        system_service=True,
        system_unit=sys_unit,
        system_install_dir=sys_dir,
        runtime="/usr/bin/podman",
        run_cmd=fake_run,
        verifier=lambda _u: {"ok": True},
        probe=lambda rt, **kw: ("/usr/bin/podman", None),
        system_os="Linux",
        say=lambda _: None,
    )
    assert res_root["status"] == "updated"
    assert sys_unit.is_file()
    assert "WantedBy=multi-user.target" in sys_unit.read_text(encoding="utf-8")
    assert any(c == ["systemctl", "enable", "--now", search.SERVICE_NAME] for c in cmds)

    # 2. Place #2 (non-root) detects the healthy system service and NEVER creates a duplicate user unit
    cmds.clear()
    notes = []
    res_place2 = search.ensure_local_search(
        place2_home,
        system_service=False,
        system_unit=sys_unit,
        health_check=lambda _u: True,
        system_os="Linux",
        say=notes.append,
    )
    assert res_place2["status"] == "shared_system"
    assert cmds == []
    assert not (place2_home / ".config" / "systemd" / "user" / search.SERVICE_NAME).exists()
    assert any("server-wide" in n.lower() for n in notes)


def test_ensure_local_search_upgrade_from_12_and_switch_to_rust_installs_missing_unit(tmp_path, monkeypatch):
    """Case 2: an existing 1.2 place with NO SearXNG unit gets it installed on Rust switch and on update."""
    from bipinstall import bridgeconf, drain, hermes, migrations, rustbridge

    home = tmp_path / "home" / "bip"
    cfg_dir = home / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    cfg = cfg_dir / "bridge.toml"
    cfg.write_text('bridge_key = "k"\n[hermes]\nhome = "/tmp/h"\n[agents.a]\nhermes_url = "http://127.0.0.1:8642/p/a"\n',
                   encoding="utf-8")
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.delenv("BIPAGENTS_KEEP_HERMES", raising=False)
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    monkeypatch.setattr(drain, "until_quiet", lambda **k: "")
    monkeypatch.setattr(drain, "done", lambda *a, **k: None)
    monkeypatch.setattr(rustbridge, "restart", lambda h: None)
    monkeypatch.setattr(rustbridge, "cli", lambda h: ["/bin/sh", "-c", "exit 0", "bipbridge"])
    monkeypatch.setattr(migrations, "_stop_hermes_gateways", lambda *a, **k: [])
    monkeypatch.setattr("platform.system", lambda: "Linux")

    seen_calls = []

    def fake_ensure(h, **kw):
        seen_calls.append((h, kw))
        return {"status": "updated", "message": "Local search ready and verified (FR/EN)."}

    monkeypatch.setattr(search, "ensure_local_search", fake_ensure)

    runner = hermes.Runner(dry=False)
    msg = migrations.switch_to_rust_agent(runner, home)
    assert bridgeconf.rust_agent_enabled(cfg)
    assert len(seen_calls) == 1
    assert seen_calls[0][0] == home
    assert seen_calls[0][1]["system_service"] is False
    assert "Local search ready" in msg


def test_ensure_local_search_degrades_gracefully_without_podman_or_rootless_failure(tmp_path):
    """Case 3: home install without Podman or with broken rootless Podman degrades cleanly with a clear message."""
    home = tmp_path / "home" / "alex"
    home.mkdir(parents=True)
    no_sys = tmp_path / "no-such-unit.service"

    # 3a. Podman missing
    notes_a = []
    r_missing = search.ensure_local_search(
        home,
        system_service=False,
        system_unit=no_sys,
        health_check=lambda _u: False,
        probe=lambda rt, **kw: (None, "Podman is not installed"),
        system_os="Linux",
        say=notes_a.append,
    )
    assert r_missing["status"] == "skipped"
    assert r_missing["reason"] == "podman_unavailable"
    assert "Podman" in r_missing["message"] and "API key" in r_missing["message"]
    assert not (home / ".config" / "systemd" / "user" / search.SERVICE_NAME).exists()

    # 3b. Rootless podman fails `podman info` (e.g. missing subuid/subgid)
    def broken_podman(argv):
        return subprocess.CompletedProcess(argv, 125, "", "Error: cannot set up namespace using /usr/bin/newuidmap")

    fake_podman = tmp_path / "podman"
    fake_podman.write_text("#!/bin/sh\n", encoding="utf-8")
    notes_b = []
    r_rootless = search.ensure_local_search(
        home,
        system_service=False,
        system_unit=no_sys,
        health_check=lambda _u: False,
        runtime=str(fake_podman),
        run_cmd=broken_podman,
        system_os="Linux",
        say=notes_b.append,
    )
    assert r_rootless["status"] == "skipped"
    assert "newuidmap" in r_rootless["message"]
    assert "subuid" in r_rootless["message"]

    # 3c. Fresh install fails verify -> cleans up newly created unit and does not crash installer
    cmds_c = []
    notes_c = []

    def ok_run(argv):
        cmds_c.append(argv)
        return subprocess.CompletedProcess(argv, 0, "ok\n", "")

    r_fail = search.ensure_local_search(
        home,
        system_service=False,
        system_unit=no_sys,
        health_check=lambda _u: False,
        probe=lambda rt, **kw: ("/usr/bin/podman", None),
        run_cmd=ok_run,
        verifier=lambda _u: (_ for _ in ()).throw(RuntimeError("FR 0 hits")),
        system_os="Linux",
        say=notes_c.append,
    )
    assert r_fail["status"] == "failed"
    assert not (home / ".config" / "systemd" / "user" / search.SERVICE_NAME).exists()
    assert any(c == ["systemctl", "--user", "disable", "--now", search.SERVICE_NAME] for c in cmds_c)


def test_legacy_google_cse_settings_forces_refresh_even_with_same_digest(tmp_path):
    """If an existing install still has `google_cse` in settings.yml, ensure_searxng_service refreshes it."""
    pin_path = tmp_path / "pin.json"
    digest = "sha256:" + "a" * 64
    search.save_searxng_pin(digest=digest, version="2026.12.6", pin_path=pin_path)
    install_dir = tmp_path / "search"
    install_dir.mkdir()
    (install_dir / "settings.yml").write_text("engines:\n  - name: google cse\n    engine: google_cse\n", encoding="utf-8")
    (install_dir / "run_json_only.py").write_text(search.SINGLE_PROCESS_RUNNER, encoding="utf-8")
    unit_path = tmp_path / search.SERVICE_NAME
    unit_path.write_text(
        search.render_searxng_systemd_unit(settings_path=install_dir / "settings.yml", image=f"docker.io/searxng/searxng@{digest}"),
        encoding="utf-8",
    )

    r = search.ensure_searxng_service(
        install_dir=install_dir,
        unit_path=unit_path,
        pin_path=pin_path,
        runtime="/usr/bin/podman",
        run_cmd=lambda argv: subprocess.CompletedProcess(argv, 0, "", ""),
        verifier=lambda _u: {"ok": True},
    )
    assert r["status"] == "updated"
    new_yml = (install_dir / "settings.yml").read_text(encoding="utf-8")
    assert "google_cse" not in new_yml
    assert "  - name: google\n" in new_yml


def test_cloud_provisioning_wires_system_searxng():
    repo_root = search.PIN_FILE.resolve().parents[2]
    user_data = (repo_root / "installer" / "cloud" / "user-data.yaml").read_text(encoding="utf-8")
    seat_agent = (repo_root / "installer" / "cloud" / "seat-agent.py").read_text(encoding="utf-8")
    assert "bipinstall.search ensure --system" in user_data
    assert '"bipinstall.search", "ensure", "--system"' in seat_agent
