"""Regression tests for Claude's 059fde48d review (bascule 1.3 & fresh install without Hermes):
- N1: fresh Rust install omits nonexistent `[hermes] bin` and writes valid toolset names (`"web"`, NOT `"web_search"`).
- N3: direct SearXNG isolates `TMPDIR` per account (Linux systemd unit, macOS LaunchAgent plist, direct runner)
      and two simultaneous accounts write SQLite caches strictly in their own temp directories without colliding in `/tmp`.
- N2: fresh install checks `/v1/engine/probe` and `ensure_local_search` status, exiting non-zero on failure;
      upgrade displays failure/warning migration lines via `ui.note`, never `ui.done` (✓).
- D4: 3-attempt Rust switch cap is enforced even outside a `.git` checkout (`rustbridge.key()` returning `None`).
"""
from __future__ import annotations

import json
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

    # Case B: `/v1/engine/probe` succeeds, but local search failed to start -> exit 1 AND NEVER prints "Léa is ready."!
    monkeypatch.setattr(main_mod, "_probe_rust_engine", lambda *a, **kw: (True, ""))
    rc2 = main_mod.checks_and_end(
        inst, runner, args, iter(range(1, 5)), 5, False, search_ok=False, search_error="Another service is already listening on 127.0.0.1:8888"
    )
    out2 = capsys.readouterr().out
    assert rc2 == 1
    assert "Léa is ready" not in out2, f"N2-bis violation: must not print 'Léa is ready' when install fails: {out2!r}"
    assert "✓" not in out2, f"N2-bis violation: no checkmark on failed install checks: {out2!r}"
    assert out2.count("Another service is already listening") == 1, f"error must be shown once: {out2!r}"


def test_n2_bis_upgrade_and_install_use_structured_status_never_ready_in_already():
    """N2-bis regression: calls the REAL `upgrade.format_search_result`, `upgrade.format_migration_step`, and
    `__main__.format_install_search_step` functions with `'Another service is already listening...'` (which
    contains the substring `'ready'` inside `'already'`). Fails on old substring code; passes with structured status."""
    from bipinstall import __main__ as main_mod
    from bipinstall import upgrade

    port_taken = {
        "status": "port_in_use",
        "url": "http://127.0.0.1:8888",
        "message": "Another service is already listening on 127.0.0.1:8888; not installing a competing local search service.",
    }
    # 1. upgrade.py search formatting: NEVER a checkmark on port_in_use / failed / skipped
    rendered = upgrade.format_search_result(port_taken)
    assert rendered is not None
    assert "✓" not in rendered, f"N2-bis: 'already' must never trigger checkmark: {rendered!r}"
    assert "already listening" in rendered

    # 2. upgrade.py migration step formatting uses structured status ('ok' / 'failed' / 'skipped')
    assert "✓" not in upgrade.format_migration_step("failed", "2026-12-10-rust-agent: service already listening")
    assert "✓" not in upgrade.format_migration_step("skipped", "Already handled elsewhere")
    assert "✓" in upgrade.format_migration_step("ok", "switched to single-binary Rust agent runtime")

    # 3. __main__.py install search formatting: port_in_use -> search_ok=False, no premature checkmark/duplicate line
    ok, err, line = main_mod.format_install_search_step(port_taken, dry=False)
    assert ok is False
    assert err and "already listening" in err
    assert line is None, f"N2-bis: failure must not be printed twice (once at bridge step, once at checks): {line!r}"

    # 4. Success status renders a single checkmark
    ok_res = {"status": "updated", "url": "http://127.0.0.1:8646", "message": "Local search ready and verified (FR/EN)."}
    assert "✓" in (upgrade.format_search_result(ok_res) or "")
    ok2, err2, line2 = main_mod.format_install_search_step(ok_res, dry=False)
    assert ok2 is True and err2 is None and line2 and "✓" in line2


def test_b2_two_accounts_get_distinct_searxng_ports_and_stopping_one_keeps_second_working(tmp_path, monkeypatch):
    """B2 regression: two accounts on the same Linux host MUST get two distinct loopback SearXNG ports
    (never sharing 8888 and never adopting another account's SearXNG), persisted to their own `bridge.toml`
    and units, so stopping account 1 leaves account 2's search completely unaffected."""
    from contextlib import contextmanager, ExitStack
    import http.server
    import threading
    from bipinstall import search

    no_sys = tmp_path / "no-system-unit.service"

    def fake_direct_installer(release_dir: Path, pin: dict):
        src = release_dir / "src"
        py = release_dir / "venv" / "bin" / "python"
        src.mkdir(parents=True, exist_ok=True)
        py.parent.mkdir(parents=True, exist_ok=True)
        py.write_text("#!/bin/sh\n", encoding="utf-8")
        return src, py

    ok_run = lambda argv: subprocess.CompletedProcess(argv, 0, "ok\n", "")

    # Case 1: Two accounts with their own BipAgents 10-port blocks (8640 and 9200) -> 8646 and 9206!
    acct1 = tmp_path / "acct1"
    acct2 = tmp_path / "acct2"
    for acct, bridge_port in ((acct1, 8643), (acct2, 9203)):
        (acct / ".config" / "bipagents").mkdir(parents=True)
        (acct / ".config" / "bipagents" / "bridge.toml").write_text(
            f'bridge_key = "k"\nport = {bridge_port}\n[hermes]\nhome = "{acct}/.hermes"\n[agents.lea]\nhermes_url = "http://127.0.0.1:{bridge_port - 1}/p/lea"\n',
            encoding="utf-8",
        )

    r1 = search.ensure_local_search(
        acct1,
        system_service=False,
        system_unit=no_sys,
        health_check=lambda _: False,  # fixed port arithmetic only, no contact with a real service
        probe=lambda rt, **kw: (None, "no podman"),
        run_cmd=ok_run,
        direct_installer=fake_direct_installer,
        verifier=lambda _u: {"ok": True},
        system_os="Linux",
        say=lambda _: None,
    )
    r2 = search.ensure_local_search(
        acct2,
        system_service=False,
        system_unit=no_sys,
        health_check=lambda _: False,  # fixed port arithmetic only, no contact with a real service
        probe=lambda rt, **kw: (None, "no podman"),
        run_cmd=ok_run,
        direct_installer=fake_direct_installer,
        verifier=lambda _u: {"ok": True},
        system_os="Linux",
        say=lambda _: None,
    )
    assert r1["status"] == "updated" and r2["status"] == "updated"
    assert r1["port"] == 8646 and r2["port"] == 9206
    assert r1["port"] != r2["port"]
    assert 'url = "http://127.0.0.1:8646"' in (acct1 / ".config" / "bipagents" / "bridge.toml").read_text(encoding="utf-8")
    assert 'url = "http://127.0.0.1:9206"' in (acct2 / ".config" / "bipagents" / "bridge.toml").read_text(encoding="utf-8")
    assert "make_server('127.0.0.1', 8646" in (acct1 / ".local" / "share" / "bipagents" / "search" / "run_direct.py").read_text(encoding="utf-8")
    assert "make_server('127.0.0.1', 9206" in (acct2 / ".local" / "share" / "bipagents" / "search" / "run_direct.py").read_text(encoding="utf-8")

    # Case 2: Live multi-account test with real HTTP stub SearXNG instances:
    # Account A is already serving healthy SearXNG on a port; Account B (with the SAME preferred port and no
    # bridge.toml) MUST NOT adopt Account A's SearXNG — it allocates its OWN free port, and stopping Account A
    # leaves Account B answering 200!
    class _HealthHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass
        def do_GET(self):
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b"ok")

    @contextmanager
    def serving():
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), _HealthHandler) as server:
            thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.01}, daemon=True)
            thread.start()
            try:
                yield server.server_port
            finally:
                server.shutdown()
                thread.join()

    with ExitStack() as account_b:
        with serving() as p1:
            # Let the OS choose and bind B's port atomically. Keep this very socket until after A stops.
            p2 = None

            def reserve_for_b(host, start):
                nonlocal p2
                assert (host, start) == ("127.0.0.1", p1 + 1)
                p2 = account_b.enter_context(serving())
                return p2

            monkeypatch.setattr(search, "_pick_free_account_port", reserve_for_b)
            acct_b = tmp_path / "acct_b"
            (acct_b / ".local" / "share" / "bipagents" / "search").mkdir(parents=True)
            # Seed acct_b's preferred port to p1 (same as running Account A!) to prove B NEVER adopts A.
            (acct_b / ".local" / "share" / "bipagents" / "search" / "port").write_text(f"{p1}\n", encoding="utf-8")
            rb = search.ensure_local_search(
                acct_b,
                system_service=False,
                system_unit=no_sys,
                probe=lambda rt, **kw: (None, "no podman"),
                run_cmd=ok_run,
                direct_installer=fake_direct_installer,
                verifier=lambda _u: {"ok": True},
                system_os="Linux",
                say=lambda _: None,
            )
            assert rb["status"] == "updated", rb
            assert isinstance(p2, int) and p2 != p1
            assert rb["port"] == search.account_search_port(acct_b) == p2
            assert search._endpoint_healthy(f"http://127.0.0.1:{p1}")
            assert search._endpoint_healthy(f"http://127.0.0.1:{p2}")
        assert not search._endpoint_healthy(f"http://127.0.0.1:{p1}")
        assert search._endpoint_healthy(f"http://127.0.0.1:{p2}")


def test_b2_account_port_selection_skips_busy_ports(monkeypatch):
    from bipinstall import search

    monkeypatch.setattr(search, "_port_in_use", lambda host, port: port in {9000, 9001})
    assert search._pick_free_account_port("127.0.0.1", 9000) == 9002
    assert search._pick_free_account_port("127.0.0.1", 9000, limit=2) is None


def test_n5_never_writes_searxng_url_when_local_search_does_not_respond(tmp_path, monkeypatch):
    """N5 regression: on a 1.2 install whose search port is taken by another program (e.g. Jupyter),
    if local search fails (`port_in_use`) or does not respond, `SEARXNG_URL` MUST NOT be written into `.env`."""
    import socket
    from bipinstall import drain, hermes, migrations, rustbridge, search

    home = tmp_path / "home12c"
    cfg_dir = home / ".config" / "bipagents"
    cfg_dir.mkdir(parents=True)
    hermes_dir = home / ".hermes"
    prof_dir = hermes_dir / "profiles" / "lea"
    prof_dir.mkdir(parents=True)
    (hermes_dir / "config.yaml").write_text("model:\n  default: glm\n", encoding="utf-8")
    (prof_dir / "config.yaml").write_text("model:\n  default: glm\n", encoding="utf-8")
    (hermes_dir / ".env").write_text("OPENROUTER_API_KEY=sk-test\n", encoding="utf-8")
    (prof_dir / ".env").write_text("OPENROUTER_API_KEY=sk-test\n", encoding="utf-8")

    # Bind a non-SearXNG listener on a free port and configure the account to use that port.
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.bind(("127.0.0.1", 0))
    sock.listen(1)
    busy_port = sock.getsockname()[1]
    try:
        (cfg_dir / "bridge.toml").write_text(
            f'bridge_key = "k"\n[hermes]\nhome = "{hermes_dir}"\n[search]\nurl = "http://127.0.0.1:{busy_port}"\n'
            '[agents.lea]\nhermes_url = "http://127.0.0.1:8642/p/lea"\n',
            encoding="utf-8",
        )
        # 1. Direct `configure_hermes_local_search(..., require_healthy=True)` writes NOTHING when port isn't SearXNG.
        n = search.configure_hermes_local_search(home, port=busy_port, require_healthy=True)
        assert n == 0
        assert "SEARXNG_URL" not in (hermes_dir / ".env").read_text(encoding="utf-8")
        assert "SEARXNG_URL" not in (prof_dir / ".env").read_text(encoding="utf-8")

        # 2. Failed switch rolling back because SearXNG returned 404/port_in_use MUST NOT write SEARXNG_URL!
        monkeypatch.setenv("HOME", str(home))
        monkeypatch.delenv("BIPAGENTS_KEEP_HERMES", raising=False)
        monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
        monkeypatch.setattr(drain, "until_quiet", lambda **k: "")
        monkeypatch.setattr(drain, "done", lambda *a, **k: None)
        monkeypatch.setattr(rustbridge, "restart", lambda h: None)
        monkeypatch.setattr(
            rustbridge,
            "cli",
            lambda h: ["/bin/sh", "-c", '[ "$1" = rust-verify ] && { echo "local SearXNG /healthz returned HTTP 404" >&2; exit 1; }; exit 0', "bipbridge"],
        )
        monkeypatch.setattr(migrations, "_stop_hermes_gateways", lambda *a, **k: [])
        monkeypatch.setattr(
            search,
            "ensure_local_search",
            lambda *a, **k: {"status": "port_in_use", "port": busy_port, "message": f"Another service is already listening on 127.0.0.1:{busy_port}"},
        )
        with pytest.raises(migrations.NotYet, match="rolled back"):
            migrations.switch_to_rust_agent(hermes.Runner(dry=False), home)
        assert "SEARXNG_URL" not in (hermes_dir / ".env").read_text(encoding="utf-8")
        assert "SEARXNG_URL" not in (prof_dir / ".env").read_text(encoding="utf-8")
    finally:
        sock.close()


def test_dd_direct_searxng_rollback_preserves_tmpdir(tmp_path):
    """D-d regression: if migrating an older unit (without TMPDIR) fails verification and rolls back,
    the rolled-back unit and runner MUST still isolate TMPDIR inside the account's search folder."""
    import json
    from bipinstall import search

    install_dir = tmp_path / "search"
    old_rel = install_dir / "releases" / "111111111111"
    (old_rel / "src").mkdir(parents=True)
    (old_rel / "venv" / "bin").mkdir(parents=True)
    (old_rel / "venv" / "bin" / "python").write_text("#!/bin/sh\n", encoding="utf-8")
    os.symlink(old_rel, install_dir / "current")
    (install_dir / "settings.yml").write_text("general:\n  instance_name: old\n", encoding="utf-8")
    (install_dir / "run_direct.py").write_text("# old runner without tmpdir\n", encoding="utf-8")
    unit_path = tmp_path / search.SERVICE_NAME
    unit_path.write_text("[Unit]\nDescription=old\n[Service]\nExecStart=/old/py\n", encoding="utf-8")

    pin = {**search.load_searxng_pin(), "git_commit": "2" * 40, "version": "2026.12.99+bad"}
    pin_path = tmp_path / "pin.json"
    pin_path.write_text(json.dumps(pin), encoding="utf-8")

    res = search.ensure_searxng_direct(
        install_dir=install_dir,
        unit_path=unit_path,
        port=18992,
        pin_path=pin_path,
        system_os="Linux",
        run_cmd=lambda argv: subprocess.CompletedProcess(argv, 0, "", ""),
        installer=lambda rel, _p: (rel / "src", rel / "venv" / "bin" / "python"),
        verifier=lambda _u: (_ for _ in ()).throw(RuntimeError("FR 0 hits")),
    )
    assert res["status"] == "rolled_back"
    assert f"Environment=TMPDIR={install_dir / 'tmp'}" in unit_path.read_text(encoding="utf-8")
    assert "TMPDIR" in (install_dir / "run_direct.py").read_text(encoding="utf-8")


def test_d4_rust_switch_attempt_cap_enforced_without_git(monkeypatch, tmp_path):
    from bipinstall import hermes, migrations, rustbridge, search as local_search

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_FORCE_RUST_SWITCH", raising=False)
    # Simulate non-git environment (e.g., aibox build copy without `.git`): `rustbridge.key` returns None.
    monkeypatch.setattr(rustbridge, "key", lambda *a, **kw: None)
    monkeypatch.setattr(migrations, "REPO", tmp_path)
    # the public repository has no VERSION (not exported): the key comes from the installer's own app_version
    monkeypatch.setattr("bipinstall.app_version.VERSION", "1.3.0")
    assert not (tmp_path / "VERSION").exists()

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


def test_search_migration_preserves_custom_endpoints_and_an_adopted_profile(tmp_path):
    from bipinstall import search
    config_dir = tmp_path / ".config/bipagents"
    config_dir.mkdir(parents=True)
    config = config_dir / "bridge.toml"
    profile = tmp_path / ".hermes"
    profile.mkdir()
    (profile / "config.yaml").write_text("model: {}\n")
    env = profile / ".env"
    legacy = "http://127.0.0.1:8888"
    config.write_text(f'port = 9203\n[search]\nurl = "{legacy}"\n')
    assert search.account_search_port(tmp_path) == 9206
    for target in ("https://search.example.org", "http://127.0.0.1:9991", "http://127.0.0.1:9991/custom"):
        env.write_text(f"SEARXNG_URL={target}\n")
        search.configure_hermes_local_search(tmp_path)
        assert env.read_text() == f"SEARXNG_URL={target}\n"
        config.write_text(f'port = 9203\n[search]\nurl = "{target}"\n')
        assert not search._persist_account_search_port(tmp_path, tmp_path / "search", "127.0.0.1", 9206)
        assert target in config.read_text()
    env.write_text(f"SEARXNG_URL={legacy}\n")
    (config_dir / "existing-hermes.json").write_text('{"preexisting":true}')
    assert search.configure_hermes_local_search(tmp_path, port=9206) == 0
    assert env.read_text() == f"SEARXNG_URL={legacy}\n"


@pytest.mark.parametrize("bridge_ok, encryption_ok", [(False, True), (True, False), (True, True)])
def test_cloud_search_outage_defers_only_the_switch(tmp_path, monkeypatch, capsys, bridge_ok, encryption_ok):
    from bipinstall import __main__ as cli, bridgeconf, cloud, conversations, hermes, migrations
    from bipinstall import search, shared_images, space, stack, upgrade

    config = tmp_path / ".config/bipagents"
    progress = config / "setup-progress.json"
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("HERMES_HOME", str(tmp_path / ".hermes"))
    for name in ("BIPAGENTS_KEEP_HERMES", "BIPAGENTS_LAB_REFONTE", "BIPAGENTS_RUST_AGENT"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setattr(conversations.platform, "system", lambda: "Linux")
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    monkeypatch.setattr(migrations, "_release_cap_key", lambda: "test")
    monkeypatch.setattr(cli, "PROGRESS", None)
    monkeypatch.setattr(cloud, "read", lambda _: cloud.CloudSetup(pair="a" * 43, keys={"test": True}))
    monkeypatch.setattr(cloud, "public_address", lambda: "198.51.100.1")
    monkeypatch.setattr(cli, "pick_block", lambda **kw: stack.Ports(8640))
    monkeypatch.setattr(hermes, "sandbox_runtime", lambda: "podman")
    monkeypatch.setattr(cli, "wait_for", lambda *_: bridge_ok)
    for module, methods in ((cli, ["gateway_service", "compress_memory", "tidy"]),
                            (hermes, ["install", "apply_patches", "setup_hub"]),
                            (migrations, ["sandboxes_at_gateway_start", "installs_off_at_gateway"]),
                            (shared_images, ["use_shared"]), (upgrade, ["install_command"])):
        for method in methods:
            monkeypatch.setattr(module, method, lambda *a, **kw: None)

    def finish(inst, machine, runner, args, steps, total, sandbox):
        assert total == 5
        inst.bridge_config.write_text(stack.bridge_toml(inst))
        return cli.checks_and_end(inst, runner, args, iter([total]), total, False,
                                  search_ok=False, search_error="offline")

    def encrypt(*args, **kwargs):
        assert not json.loads(progress.read_text())["done"]
        return 0 if encryption_ok else 1

    checks = []

    def offline(*args, **kwargs):
        assert bridge_ok and not json.loads(progress.read_text())["done"]
        checks.append("search")
        return {"status": "shared_system_unhealthy", "message": "offline"}

    def conversations_cli(runner, home, path, action):
        assert action == "status" and path == config / "bridge.toml"
        assert not json.loads(progress.read_text())["done"]
        assert str((home / migrations.UPDATE_LOCK_PATH).resolve()) in migrations._HELD_LOCKS
        checks.append(action)
        return json.dumps({"state": "inactive", "generation": 0, "dirty": False})

    monkeypatch.setattr(cli, "finish", finish)
    monkeypatch.setattr(space, "encrypt", encrypt)
    monkeypatch.setattr(search, "ensure_local_search", offline)
    monkeypatch.setattr(conversations, "_command", conversations_cli)
    args = SimpleNamespace(cloud="cloud.json", languages="fr", ports=None, push_service=None, dry_run=False)
    machine = SimpleNamespace(cloud="test", memory_gib=4)
    status = cli.cloud_install(args, hermes.Runner(), machine)
    ready = bridge_ok
    assert (tmp_path / space.SPACE / "encryption-failed").is_file() == (bridge_ok and not encryption_ok)
    assert (status == 0) == ready
    assert checks == (["search", "status"] if ready else [])
    if ready:
        assert migrations.pending() == [migrations.RUST_AGENT]
        assert migrations._read_rust_switch_state(tmp_path)["phase"] == "search"
        assert not bridgeconf.rust_agent_enabled(config / "bridge.toml")
        # it serves on the engine before, and never says it is ready
        said = capsys.readouterr().out
        assert "not ready" in said and "offline" in said and "It's ready" not in said
        assert not [line for line in said.splitlines() if "offline" in line and "✓" in line]
        assert json.loads(progress.read_text())["label"] == "Not on the new engine yet"
    assert json.loads(progress.read_text())["done"] == ready
    assert json.loads((config / "setup.json").read_text())["pair"] == "a" * 43
