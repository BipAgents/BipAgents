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
    # Exactly 5 lean engines (4 general web + Wikipedia)
    assert yml.count("  - name: ") == 5
    for name in ("yahoo", "google cse", "bing", "duckduckgo", "wikipedia"):
        assert f"  - name: {name}" in yml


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
    cfg, runner = search.write_searxng_layout(tmp_path / "sx")
    assert cfg.is_file()
    assert runner.is_file()
    assert (cfg.stat().st_mode & 0o777) == 0o600
    assert "use_default_settings: false" in cfg.read_text(encoding="utf-8")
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
