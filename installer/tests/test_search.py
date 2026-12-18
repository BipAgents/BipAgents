"""Tests for installer/bipinstall/search.py (stripped 1-process SearXNG, pinning, auto-update rollback)."""
from __future__ import annotations

import json
import os
from pathlib import Path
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


@pytest.mark.parametrize("failure", ["enable", "restart"])
@pytest.mark.parametrize("updating", [False, True])
@pytest.mark.parametrize("raises", [True, False])
def test_system_service_start_failure_cleans_up_or_restores_previous_unit(tmp_path, failure, updating, raises):
    unit, install = tmp_path / search.SERVICE_NAME, tmp_path / "search"
    previous = {unit: "[Service]\nExecStart=/old\n", install / "settings.yml": "old: true\n",
                install / "run_json_only.py": "# previous runner\n"}
    if updating:
        install.mkdir()
        for path, text in previous.items():
            path.write_text(text, encoding="utf-8")
    commands = []

    def run(argv):
        commands.append(argv)
        if argv[:2] == ["systemctl", failure] and unit.read_text() != previous[unit]:
            # Simulate both check=True in production and a runner returning a failed process.
            if raises:
                raise subprocess.CalledProcessError(1, argv)
            return subprocess.CompletedProcess(argv, 1)
        return subprocess.CompletedProcess(argv, 0)

    def start():
        return search.ensure_searxng_service(
            install_dir=install, unit_path=unit, system_service=True, runtime="/usr/bin/podman",
            run_cmd=run, verifier=lambda _: pytest.fail("a failed start must not reach verification"),
        )

    if updating:
        assert start()["status"] == "rolled_back"
        assert {path: path.read_text() for path in previous} == previous
        assert commands[-2:] == [["systemctl", "daemon-reload"], ["systemctl", "restart", search.SERVICE_NAME]]
    else:
        with pytest.raises(subprocess.CalledProcessError) as error:
            start()
        assert error.value.cmd[1] == failure
        assert commands[-2:] == [["systemctl", "disable", "--now", search.SERVICE_NAME], ["systemctl", "daemon-reload"]]
        assert not unit.exists()
    assert all(cmd[:2] != ["systemctl", "show"] for cmd in commands)


def test_render_config_lua_enforces_loopback_and_zero_logging():
    lua = search.render_config_lua(port=8888, enabled_engines=("DuckDuckGo", "Bing", "Wikipedia"))
    assert "logging = false" in lua
    assert "debug = false" in lua
    assert 'binding_ip = "127.0.0.1"' in lua
    assert 'port = "8888"' in lua
    assert "production_use = false" in lua

    with pytest.raises(ValueError, match="non-loopback"):
        search.render_config_lua(host="0.0.0.0")


@pytest.mark.parametrize("offer", [False, True])
def test_ensure_local_search_offer_server_system_service_and_second_place_reuse(tmp_path, monkeypatch, offer):
    """Case 1: root installs 1 server-wide SearXNG; a second place on the same server reuses it without duplicating."""
    sys_unit = tmp_path / "etc" / "systemd" / "system" / search.SERVICE_NAME
    sys_dir = tmp_path / "etc" / "bipagents" / "search"
    place2_home = tmp_path / "home" / "bip2"
    place2_home.mkdir(parents=True)
    cmds = []

    def fake_run(argv):
        cmds.append(argv)
        if "chain" in argv:
            raise subprocess.CalledProcessError(1, argv)
        if argv[1:] == ["list", "tables"]:
            return subprocess.CompletedProcess(argv, 0, "table inet other\n", "")
        if argv[:2] == ["systemctl", "show"]:
            return subprocess.CompletedProcess(argv, 0, _loaded_search(sys_unit), "")
        return subprocess.CompletedProcess(argv, 0, "crun\n", "")

    monkeypatch.setattr("bipinstall.shared_hermes.offer_server", lambda: offer)
    monkeypatch.setattr(search, "SYSTEMD_DIR", sys_unit.parent)
    monkeypatch.setattr(search, "DOORS_RULES", tmp_path / "doors.nft")
    # The legacy file may outlive the table while HAProxy is down.
    search.DOORS_RULES.write_text("    tcp dport 443 redirect to :440\n")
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
    rules = [c for c in cmds if c[0] == "ufw"]
    assert rules == ([["ufw", "route", "allow", "in", "on", "podman0", "proto", proto,
                       "from", "10.88.0.0/16", "to", "any", "port", ports]
                      for proto, ports in (("udp", "53"), ("tcp", "53,443"))] if offer else [])
    assert (["/usr/sbin/nft", "list", "tables"] in cmds) == offer
    assert not any("insert" in cmd for cmd in cmds)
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


def test_ensure_local_search_direct_fallback_on_no_podman_broken_rootless_and_macos(tmp_path):
    """Alex 11/12 decision: macOS and Linux without Podman (or broken rootless Podman) run container-free direct
    Python-venv SearXNG (1 process, 5 engines, JSON-only, loopback-only, zero logs, FR/EN verify + rollback)."""
    home = tmp_path / "home" / "alex"
    home.mkdir(parents=True)
    no_sys = tmp_path / "no-such-unit.service"

    def fake_direct_installer(release_dir: Path, pin: dict):
        src = release_dir / "src"
        py = release_dir / "venv" / "bin" / "python"
        src.mkdir(parents=True, exist_ok=True)
        py.parent.mkdir(parents=True, exist_ok=True)
        py.write_text("#!/bin/sh\n", encoding="utf-8")
        return src, py

    cmds = []

    def ok_run(argv):
        cmds.append(argv)
        return subprocess.CompletedProcess(argv, 0, "ok\n", "")

    # 1. Linux WITHOUT Podman -> automatically installs direct Python-venv SearXNG (systemd user unit)
    r_nopodman = search.ensure_local_search(
        home,
        system_service=False,
        system_unit=no_sys,
        health_check=lambda _u: False,
        probe=lambda rt, **kw: (None, "Podman is not installed"),
        run_cmd=ok_run,
        direct_installer=fake_direct_installer,
        verifier=lambda _u: {"ok": True, "checks": [{"lang": "fr-FR", "hits": 5}, {"lang": "en-US", "hits": 5}]},
        system_os="Linux",
        say=lambda _: None,
    )
    assert r_nopodman["status"] == "updated"
    assert r_nopodman["mode"] == "direct"
    unit = home / ".config" / "systemd" / "user" / search.SERVICE_NAME
    assert unit.is_file()
    unit_text = unit.read_text(encoding="utf-8")
    assert "run_direct.py" in unit_text and "podman" not in unit_text.lower()
    assert "StandardOutput=null" in unit_text
    assert "MemoryMax=160M" in unit_text
    runner_text = (home / ".local" / "share" / "bipagents" / "search" / "run_direct.py").read_text(encoding="utf-8")
    assert "make_server('127.0.0.1', 8888" in runner_text and "abort(404)" in runner_text

    # 2. Direct update failure -> automatic rollback to previous working direct release!
    new_pin = tmp_path / "new-pin.json"
    old_pin = search.load_searxng_pin()
    new_pin.write_text(
        json.dumps({**old_pin, "git_commit": "b" * 40, "version": "2026.12.99+bad"}),
        encoding="utf-8",
    )
    r_rb = search.ensure_local_search(
        home,
        system_service=False,
        system_unit=no_sys,
        health_check=lambda _u: False,
        probe=lambda rt, **kw: (None, "Podman is not installed"),
        pin_path=new_pin,
        run_cmd=ok_run,
        direct_installer=fake_direct_installer,
        verifier=lambda _u: (_ for _ in ()).throw(RuntimeError("FR 0 hits")),
        system_os="Linux",
        say=lambda _: None,
    )
    assert r_rb["status"] == "rolled_back"
    assert r_rb["mode"] == "direct"
    cur_target = Path(os.readlink(home / ".local" / "share" / "bipagents" / "search" / "current"))
    assert cur_target.name == old_pin["git_commit"][:12], "must roll back symlink to previous working release"

    # 3. Linux with BROKEN rootless Podman (newuidmap fails) -> falls back to direct SearXNG
    home_rl = tmp_path / "home" / "rootless"
    home_rl.mkdir(parents=True)

    def broken_podman_ok_systemd(argv):
        if "podman" in str(argv[0]):
            return subprocess.CompletedProcess(argv, 125, "", "Error: cannot set up namespace using /usr/bin/newuidmap")
        return subprocess.CompletedProcess(argv, 0, "ok\n", "")

    fake_podman = tmp_path / "podman"
    fake_podman.write_text("#!/bin/sh\n", encoding="utf-8")
    r_rl = search.ensure_local_search(
        home_rl,
        system_service=False,
        system_unit=no_sys,
        health_check=lambda _u: False,
        runtime=str(fake_podman),
        run_cmd=broken_podman_ok_systemd,
        direct_installer=fake_direct_installer,
        verifier=lambda _u: {"ok": True},
        system_os="Linux",
        say=lambda _: None,
    )
    assert r_rl["status"] == "updated" and r_rl["mode"] == "direct"

    # 4. macOS (`Darwin`) -> installs LaunchAgent plist directly (no container!)
    home_mac = tmp_path / "home" / "mac"
    home_mac.mkdir(parents=True)
    mac_cmds = []
    r_mac = search.ensure_local_search(
        home_mac,
        system_service=False,
        health_check=lambda _u: False,
        run_cmd=lambda argv: (mac_cmds.append(argv), subprocess.CompletedProcess(argv, 0, "ok\n", ""))[1],
        direct_installer=fake_direct_installer,
        verifier=lambda _u: {"ok": True},
        system_os="Darwin",
        say=lambda _: None,
    )
    assert r_mac["status"] == "updated" and r_mac["mode"] == "direct"
    plist = home_mac / "Library" / "LaunchAgents" / f"{search.MACOS_LAUNCHD_LABEL}.plist"
    assert plist.is_file()
    plist_text = plist.read_text(encoding="utf-8")
    assert search.MACOS_LAUNCHD_LABEL in plist_text and "/dev/null" in plist_text and "run_direct.py" in plist_text

    # 5. Fresh install failing verification -> cleans up newly created unit cleanly
    home_fail = tmp_path / "home" / "fail"
    home_fail.mkdir(parents=True)
    r_fail = search.ensure_local_search(
        home_fail,
        system_service=False,
        system_unit=no_sys,
        health_check=lambda _u: False,
        probe=lambda rt, **kw: ("/usr/bin/podman", None),
        run_cmd=ok_run,
        verifier=lambda _u: (_ for _ in ()).throw(RuntimeError("FR 0 hits")),
        system_os="Linux",
        say=lambda _: None,
    )
    assert r_fail["status"] == "failed"
    assert not (home_fail / ".config" / "systemd" / "user" / search.SERVICE_NAME).exists()
    assert any(c == ["systemctl", "--user", "disable", "--now", search.SERVICE_NAME] for c in cmds)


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


def test_n2_macos_never_installs_over_service_already_listening_on_port(tmp_path):
    """N2: On macOS, if SearXNG (or any other process) is already on the target port, never install a competing
    KeepAlive LaunchAgent."""
    import socket

    ran = []
    # Case A: healthy SearXNG already on port -> external_ready, zero launchctl calls
    r1 = search.ensure_local_search(
        tmp_path / "a",
        system_os="Darwin",
        port=18991,
        say=lambda _: None,
        health_check=lambda _u: True,
        run_cmd=lambda argv: (ran.append(argv), subprocess.CompletedProcess(argv, 0, "", ""))[1],
        direct_installer=lambda rel, _pin: (rel / "src", rel / "venv" / "bin" / "python"),
        verifier=lambda _u: {"ok": True},
    )
    assert r1["status"] == "external_ready"
    assert ran == []

    # Case B: non-SearXNG TCP listener occupying port -> port_in_use, zero launchctl calls
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.bind(("127.0.0.1", 0))
    sock.listen(1)
    port = sock.getsockname()[1]
    try:
        r2 = search.ensure_local_search(
            tmp_path / "b",
            system_os="Darwin",
            port=port,
            say=lambda _: None,
            run_cmd=lambda argv: (ran.append(argv), subprocess.CompletedProcess(argv, 0, "", ""))[1],
            direct_installer=lambda rel, _pin: (rel / "src", rel / "venv" / "bin" / "python"),
            verifier=lambda _u: {"ok": True},
        )
    finally:
        sock.close()
    assert r2["status"] == "port_in_use"
    assert ran == []


def test_searxng_requirements_lock_has_pinned_sha256_hashes_and_used_with_require_hashes(tmp_path):
    """Direct SearXNG installs use pinned transitive SHA-256 hashes (`--require-hashes --no-deps`)."""
    pin = search.load_searxng_pin()
    assert search.REQUIREMENTS_LOCK_FILE.is_file()
    assert search._lockfile_matches_commit(search.REQUIREMENTS_LOCK_FILE, pin["git_commit"])
    cmds = []

    def fake_exec(argv):
        cmds.append(argv)
        if argv[:3] == ["git", "-C", str(tmp_path / "rel" / "src")] and "rev-parse" in argv:
            return subprocess.CompletedProcess(argv, 0, pin["git_commit"] + "\n", "")
        return subprocess.CompletedProcess(argv, 0, "", "")

    search._install_direct_release(tmp_path / "rel", pin, fake_exec)
    pip_cmds = [c for c in cmds if "install" in c]
    assert len(pip_cmds) == 1
    assert "--require-hashes" in pip_cmds[0]
    assert "--no-deps" in pip_cmds[0]
    assert str(search.REQUIREMENTS_LOCK_FILE) in pip_cmds[0]


def test_n6_conftest_blocks_real_launchctl_and_systemctl():
    """N6: installer test suite must never accidentally run real launchctl/systemctl on the host."""
    with pytest.raises(RuntimeError, match="N6 test isolation guard"):
        subprocess.run(["launchctl", "list"], check=False)
    with pytest.raises(RuntimeError, match="N6 test isolation guard"):
        subprocess.run(["systemctl", "--user", "status"], check=False)


def _loaded_search(unit, **properties):
    command = next(line.split("=", 1)[1] for line in unit.read_text().splitlines() if line.startswith("ExecStart="))
    props = dict(LoadState="loaded", ActiveState="active", SubState="running", NeedDaemonReload="no",
                 Type="notify", NotifyAccess="all", InvocationID="a" * 32, FragmentPath=str(unit),
                 ExecStart="{ path=/usr/bin/podman ; argv[]=" + command + " ; ignore_errors=no ; }")
    props.update(properties)
    return "".join(f"{key}={value}\n" for key, value in props.items())


def test_only_system_container_waits_for_port_publication(tmp_path):
    system, account = [search.render_searxng_systemd_unit(
        settings_path=tmp_path / "settings.yml", system_service=s) for s in (True, False)]
    assert "Type=notify\nNotifyAccess=all\n" in system
    assert "--sdnotify=conmon" in system and "-p 127.0.0.1:8888:8080" in system
    assert "Type=simple" in account and "--sdnotify" not in account and "NotifyAccess" not in account


@pytest.mark.parametrize("reason,props", [
    ("foreign listener with old file", {}), ("service restarting", {"ActiveState": "activating"}),
    ("not running", {"SubState": "auto-restart"}), ("unloaded", {"LoadState": "not-found"}),
    ("stale", {"NeedDaemonReload": "yes"}), ("different file", {"FragmentPath": "/usr/lib/unit"}),
    ("old type", {"Type": "simple"}), ("no notification", {"NotifyAccess": "none"}),
    ("wrong executable", {"ExecStart": "/usr/bin/other"}), ("no invocation", {"InvocationID": ""}),
    ("restarted during check", {"InvocationID": "b" * 32}), ("unchanged", {}),
])
def test_offer_search_requires_same_active_published_service(tmp_path, reason, props):
    cfg = tmp_path / ".config/bipagents/bridge.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text('cloud = true\n[hermes]\nrust_agent = false\n')
    unit = tmp_path / search.SERVICE_NAME
    unit.write_text(search.render_searxng_systemd_unit(settings_path=tmp_path / "settings.yml"))
    first = _loaded_search(unit)
    later = _loaded_search(unit, **props)
    if reason == "foreign listener with old file":
        unit.write_text(unit.read_text().replace("Type=notify", "Type=simple"))
    checks = []

    def run(argv):
        # A previous installer only tested is-active, which answers success in this race.
        return subprocess.CompletedProcess(argv, 0, later if checks or reason != "restarted during check" else first, "")

    answer = search.ensure_local_search(
        tmp_path, system_unit=unit, system_service=False, system_os="Linux", run_cmd=run,
        verifier=lambda url: checks.append(url) or {"ok": True}, say=lambda _: None)
    if reason == "unchanged":
        assert answer["status"] == "shared_system" and len(checks) == 1
    else:
        assert answer["status"] == "shared_system_unhealthy"
        assert len(checks) == int(reason == "restarted during check")


def test_system_ensure_does_not_log_success_for_foreign_unchanged_response(tmp_path):
    unit, install = tmp_path / search.SERVICE_NAME, tmp_path / "search"
    search.write_searxng_layout(install)
    unit.write_text(search.render_searxng_systemd_unit(settings_path=install / "settings.yml"))
    output, attempts = [], []

    def run(argv):
        attempts.append(argv)
        if argv[0].endswith("podman") and argv[1] == "pull":
            raise RuntimeError("offline")
        return subprocess.CompletedProcess(argv, 0, _loaded_search(unit, SubState="auto-restart"), "")

    result = search.ensure_local_search(
        tmp_path, system_unit=unit, system_install_dir=install, system_service=True, system_os="Linux",
        run_cmd=run, verifier=lambda _: {"ok": True}, probe=lambda *args, **kw: ("/usr/bin/podman", None),
        say=output.append)
    assert result["status"] == "failed"
    assert not any("ready and verified" in line for line in output)
    assert any("pull" in a for a in attempts)
