"""Tests for installer/bipinstall/search.py (local SearXNG & optional websurfx hardening)."""
from __future__ import annotations

import pytest

from bipinstall import search


def test_render_searxng_settings_is_json_only_and_privacy_hardened():
    yml = search.render_searxng_settings(secret_key="0" * 64)
    assert "debug: false" in yml
    assert "enable_metrics: false" in yml
    assert "    - json" in yml
    assert "    - html" not in yml
    assert "limiter: false" in yml
    assert "image_proxy: false" in yml
    assert search.SEARXNG_VERSION in yml


def test_render_searxng_systemd_unit_enforces_loopback_memory_cap_and_zero_access_logs(tmp_path):
    unit = search.render_searxng_systemd_unit(
        settings_path=tmp_path / "settings.yml",
        host="127.0.0.1",
        port=8888,
        memory_max="256M",
    )
    assert "-p 127.0.0.1:8888:8080" in unit
    assert "--memory 256m" in unit
    assert "--read-only" in unit
    assert "GRANIAN_WORKERS=1" in unit
    assert "GRANIAN_LOG_ACCESS=false" in unit
    assert "StandardOutput=null" in unit
    assert search.SEARXNG_IMAGE in unit

    with pytest.raises(ValueError, match="non-loopback"):
        search.render_searxng_systemd_unit(settings_path=tmp_path / "settings.yml", host="0.0.0.0")


def test_write_searxng_layout_protects_secret_key(tmp_path):
    cfg = search.write_searxng_layout(tmp_path / "sx")
    assert cfg.is_file()
    assert (cfg.stat().st_mode & 0o777) == 0o600
    assert "use_default_settings: true" in cfg.read_text(encoding="utf-8")


def test_render_config_lua_enforces_loopback_and_zero_logging():
    lua = search.render_config_lua(port=8888, enabled_engines=("DuckDuckGo", "Bing", "Wikipedia"))
    assert "logging = false" in lua
    assert "debug = false" in lua
    assert 'binding_ip = "127.0.0.1"' in lua
    assert 'port = "8888"' in lua
    assert "production_use = false" in lua
    assert search.WEBSURFX_COMMIT[:12] in lua

    with pytest.raises(ValueError, match="non-loopback"):
        search.render_config_lua(host="0.0.0.0")


def test_write_layout_creates_config_and_public_dir(tmp_path):
    fake_bin = tmp_path / "websurfx"
    fake_bin.write_bytes(b"ELF")
    cfg = search.write_layout(tmp_path / "srv", binary=fake_bin, port=8890)
    assert cfg.is_file()
    assert (tmp_path / "srv" / "public").is_dir()
    assert 'port = "8890"' in cfg.read_text(encoding="utf-8")
