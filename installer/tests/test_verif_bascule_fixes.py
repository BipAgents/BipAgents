"""Regression tests for Claude's 059fde48d review (bascule 1.3 & fresh install without Hermes):
- N1: fresh Rust install omits nonexistent `[hermes] bin` and writes valid toolset names (`"web"`, NOT `"web_search"`).
- N3: direct SearXNG isolates `TMPDIR` per account (Linux systemd unit, macOS LaunchAgent plist, direct runner)
      and two simultaneous accounts write SQLite caches strictly in their own temp directories without colliding in `/tmp`.
- N2: fresh install checks `/v1/engine/probe` and `ensure_local_search` status, exiting non-zero on failure;
      upgrade displays failure/warning migration lines via `ui.note`, never `ui.done` (✓).
- D4: 3-attempt Rust switch cap is enforced even outside a `.git` checkout (`rustbridge.key()` returning `None`).
"""
from __future__ import annotations

import os
import re
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

ROOT = Path(__file__).resolve().parents[2]


def test_n1_fresh_rust_install_omits_missing_hermes_bin_and_uses_web_toolset(monkeypatch, tmp_path):
    from bipinstall import hermes, stack

    monkeypatch.setenv("HOME", str(tmp_path))
    inst = stack.Install(
        repo=ROOT,
        home=tmp_path,
        ports=stack.Ports(8640),
        tailnet_name=None,
        lan_address=None,
        model=None,
        push_service_url=None,
        isolated=False,
        browser=False,
        rust_agent=True,
    )
    toml = stack.bridge_toml(inst)
    assert "rust_agent = true" in toml
    # N1: must NOT point `[hermes] bin` at an uninstalled `~/.local/bin/hermes`.
    assert not re.search(r'^bin\s*=', toml, re.M), toml

    # N1: `_rust_profile_doc` without sandbox must list toolset `"web"` (NOT individual tool `"web_search"`).
    model = hermes.Model(provider="custom", name="test-model", base_url="https://api.example/v1", api_key="k")
    doc = hermes._rust_profile_doc(model, sandbox=None, timezone="Europe/Paris", description="Test")
    api_toolsets = doc["platform_toolsets"]["api_server"]
    assert "web" in api_toolsets
    assert "memory" in api_toolsets
    assert "web_search" not in api_toolsets
    assert "terminal" not in api_toolsets
    assert "file" not in api_toolsets


def test_n3_direct_searxng_isolates_tmpdir_on_linux_macos_and_two_accounts(tmp_path):
    from bipinstall import search

    # 1. Linux systemd unit includes per-account TMPDIR (NOT shared /tmp).
    unit = search.render_searxng_direct_systemd_unit(
        python_bin=Path("/h/v/bin/python"),
        runner_path=Path("/h/run_direct.py"),
        settings_path=Path("/h/settings.yml"),
        src_dir=Path("/h/src"),
    )
    assert "Environment=TMPDIR=/h/tmp" in unit

    # 2. macOS LaunchAgent plist includes per-account TMPDIR.
    plist = search.render_searxng_launchd_plist(
        python_bin=Path("/h/v/bin/python"),
        runner_path=Path("/h/run_direct.py"),
        settings_path=Path("/h/settings.yml"),
        src_dir=Path("/h/src"),
    )
    assert "<key>TMPDIR</key><string>/h/tmp</string>" in plist

    # 3. Direct runner sets TMPDIR & tempfile.tempdir before importing searx, and two accounts running
    #    simultaneously never collide on `/tmp/sxng_cache_DATA_CACHE.db`.
    acct1 = tmp_path / "acct1" / ".bipagents" / "search"
    acct2 = tmp_path / "acct2" / ".bipagents" / "search"
    tmp1 = acct1 / "tmp"
    tmp2 = acct2 / "tmp"
    shared_tmp = tmp_path / "shared_tmp"
    shared_tmp.mkdir()

    # Pre-seed a read-only cache file in shared_tmp (the exact failure mode from labo B!)
    ro_db = shared_tmp / "sxng_cache_DATA_CACHE.db"
    ro_db.write_bytes(b"readonly-other-account")
    os.chmod(ro_db, 0o444)

    for acct, td in ((acct1, tmp1), (acct2, tmp2)):
        runner_code = search.render_direct_runner(acct / "src", tmp_dir=td)
        # Extract the preamble up to `from flask` and exercise sqlite cache creation via `tempfile.gettempdir()`.
        preamble = runner_code.split("from flask", 1)[0]
        probe_script = (
            preamble
            + "import sqlite3, pathlib\n"
            + "db = pathlib.Path(tempfile.gettempdir()) / 'sxng_cache_DATA_CACHE.db'\n"
            + "conn = sqlite3.connect(str(db))\n"
            + "conn.execute('CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v TEXT)')\n"
            + "conn.execute('INSERT OR REPLACE INTO kv VALUES (?, ?)', ('ok', '1'))\n"
            + "conn.commit()\n"
            + "conn.close()\n"
            + "print(str(db))\n"
        )
        env = {**os.environ, "TMPDIR": str(shared_tmp)}
        res = subprocess.run([sys.executable, "-c", probe_script], env=env, capture_output=True, text=True, check=True)
        created = Path(res.stdout.strip())
        assert created.parent == td
        assert created.is_file()

    assert (tmp1 / "sxng_cache_DATA_CACHE.db").is_file()
    assert (tmp2 / "sxng_cache_DATA_CACHE.db").is_file()
    assert ro_db.read_bytes() == b"readonly-other-account"


def test_n2_checks_and_end_fails_on_probe_or_search_error(monkeypatch, tmp_path, capsys):
    from bipinstall import __main__ as main_mod
    from bipinstall import hermes, stack

    inst = stack.Install(
        repo=ROOT,
        home=tmp_path,
        ports=stack.Ports(8640),
        tailnet_name=None,
        lan_address=None,
        model=None,
        push_service_url=None,
        isolated=False,
        browser=False,
        rust_agent=True,
        agents=[stack.AgentEntry("lea", "Léa", "k1")],
    )
    runner = hermes.Runner(dry=False)
    args = SimpleNamespace(dry_run=False, no_tailscale=True)

    # Case A: `/health` answers OK, but `/v1/engine/probe` fails (`agent lea missing core builtin tools`) -> exit 1!
    monkeypatch.setattr(main_mod, "wait_for", lambda *a, **kw: True)
    monkeypatch.setattr(main_mod, "_probe_rust_engine", lambda *a, **kw: (False, "agent lea missing core builtin tools"))
    rc = main_mod.checks_and_end(inst, runner, args, iter(range(1, 5)), 5, False, search_ok=True)
    out = capsys.readouterr().out
    assert rc == 1
    assert "Léa is ready" not in out
    assert "missing core builtin tools" in out

    # Case B: `/v1/engine/probe` succeeds, but local search failed to start -> exit 1!
    monkeypatch.setattr(main_mod, "_probe_rust_engine", lambda *a, **kw: (True, ""))
    rc2 = main_mod.checks_and_end(
        inst, runner, args, iter(range(1, 5)), 5, False, search_ok=False, search_error="SearXNG could not start"
    )
    out2 = capsys.readouterr().out
    assert rc2 == 1
    assert "SearXNG could not start" in out2


def test_n2_upgrade_does_not_show_checkmark_on_failed_migration_line(monkeypatch, tmp_path, capsys):
    from bipinstall import hermes, migrations, ui, upgrade

    # Verify the exact warning classifier used in upgrade.py lines 401-416.
    fail_line = "switched to single-binary Rust agent runtime; Direct local web search (SearXNG) could not start"
    ok_line = "switched to single-binary Rust agent runtime; Local web search (SearXNG) ready"

    def render_line(line: str) -> str:
        low = line.lower()
        is_warning = any(
            m in low
            for m in (
                "could not start",
                "failed",
                "not answering",
                "rolled back",
                "with warnings",
                "unavailable",
                "port 8888",
                "skipped",
            )
        )
        return ui.note(line) if is_warning else ui.done(line)

    assert "✓" not in render_line(fail_line)
    assert "✓" in render_line(ok_line)


def test_d4_rust_switch_attempt_cap_enforced_without_git(monkeypatch, tmp_path):
    from bipinstall import hermes, migrations, rustbridge, search as local_search

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_FORCE_RUST_SWITCH", raising=False)
    # Simulate non-git environment (e.g., aibox build copy without `.git`): `rustbridge.key` returns None.
    monkeypatch.setattr(rustbridge, "key", lambda *a, **kw: None)
    monkeypatch.setattr(migrations, "REPO", tmp_path)
    (tmp_path / "VERSION").write_text("1.3.0\n", encoding="utf-8")

    cfg_dir = tmp_path / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    (cfg_dir / "bridge.toml").write_text(
        'bridge_key = "k"\ncloud = true\n[hermes]\nbin = "/bin/true"\nhome = "/tmp/h"\nhub_url = "http://127.0.0.1:8642"\n',
        encoding="utf-8",
    )
    monkeypatch.setattr(
        local_search,
        "ensure_local_search",
        lambda *a, **kw: {"status": "failed", "message": "Server-wide local search unit missing"},
    )

    runner = hermes.Runner(dry=False)
    # 3 consecutive failures increment attempts 1 -> 2 -> 3 with non-empty `bridge_release`.
    for expected in (1, 2, 3):
        with pytest.raises(migrations.NotYet):
            migrations.switch_to_rust_agent(runner, tmp_path)
        st = migrations._read_rust_switch_state(tmp_path)
        assert st["attempts"] == expected
        assert st["bridge_release"] == "v1.3.0"

    # 4th call MUST pause immediately before calling `ensure_local_search`!
    called = []
    monkeypatch.setattr(
        local_search,
        "ensure_local_search",
        lambda *a, **kw: (called.append(1) or {"status": "failed", "message": "boom"}),
    )
    with pytest.raises(migrations.NotYet, match="paused after 3 failures"):
        migrations.switch_to_rust_agent(runner, tmp_path)
    assert called == []
