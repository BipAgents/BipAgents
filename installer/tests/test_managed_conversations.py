"""Install/update entry points and rollback boundaries with an isolated account and a fake CLI/systemd."""
import json
from types import SimpleNamespace

import pytest

from bipinstall import __main__ as installer
from bipinstall import app_version, bridgeconf, cloud, conversations as conv, drain, hermes, migrations
from bipinstall import rustbridge, search, shared_images, space, upgrade, vault_keys
from bipinstall.ports import Ports


@pytest.fixture
def place(tmp_path, monkeypatch):
    home = tmp_path
    monkeypatch.setenv("HOME", str(home))
    for name in ("BIPAGENTS_LAB_REFONTE", "BIPAGENTS_RUST_AGENT", "BIPAGENTS_KEEP_HERMES", "BRIDGE_CONFIG"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setattr(migrations, "STATE", home / "migrations.json")
    monkeypatch.setattr(migrations, "REPO", home)
    # no VERSION here, as in the public repository a place installs from (it is not exported: 17/12, every new 1.3
    # place stopped at step 5); the release is the installer's own app_version
    monkeypatch.setattr(app_version, "VERSION", "1.3")
    monkeypatch.setattr(conv.platform, "system", lambda: "Linux")
    config = home / ".config/bipagents/bridge.toml"
    config.parent.mkdir(parents=True)
    config.write_text('cloud = true\nbridge_key = "test"\n[hermes]\nrust_agent = true\n')
    p = SimpleNamespace(home=home, config=config, runner=hermes.Runner(), calls=[], running=True,
                        status=dict(state="inactive", generation=0, dirty=False))
    migrations._write_rust_switch_state(home, "ok", finalized=True)
    migrations.mark([migrations.RUST_AGENT], p.runner)
    monkeypatch.setattr(rustbridge, "cli", lambda _: ["bipbridge"])
    monkeypatch.setattr(rustbridge, "program", lambda _: ["bipbridge", "serve"])
    monkeypatch.setattr(search, "configure_hermes_local_search", lambda *a, **k: None)

    def cli(self, args, **kw):
        assert args[0] == "bipbridge"
        assert args[3:] == ["--config", str(config)]
        if args[1] == "rust-migrate":
            assert not p.running and args[2] == "--rollback"
            p.calls.append("hermes")
            if not getattr(p, "refuse_engine", False):
                bridgeconf.set_rust_agent(config, False)
            else:
                raise RuntimeError("private diagnostic")
        else:
            assert args[1] == "conversations" and kw["check"] is True
            action = args[2]
            if action == "status":
                return json.dumps(p.status)
            assert not p.running
            p.calls.append(action)
            if getattr(p, "refuse", False):
                raise RuntimeError("private diagnostic")
            if action == "activate":
                p.status.update(state="active", generation=8)
            else:
                assert action == "rollback" and not p.status["dirty"]
                p.status.update(state="rolled_back")
        return ""

    def system(args):
        assert args[:2] == ["systemctl", "--user"] and args[-1] == space.BRIDGE
        action = args[2]
        if action == "show":
            state = ("active", "running", 345) if p.running else ("inactive", "dead", 0)
            output = (f"Id={space.BRIDGE}\nLoadState=loaded\nJob=0\nKillMode=control-group\n"
                      f"ActiveState={state[0]}\nSubState={state[1]}\nControlPID=0\nMainPID={state[2]}\nDropInPaths=\n")
            return SimpleNamespace(returncode=0, stdout=output)
        if action == "reset-failed":
            assert not p.running
            p.calls.append("reset")
            return SimpleNamespace(returncode=0, stdout="")
        assert action in ("stop", "start")
        p.calls.append(action)
        p.running = action == "start" or getattr(p, "stubborn", False)
        if action == "stop" and getattr(p, "late_write", False):
            p.status["dirty"] = True
        return SimpleNamespace(returncode=0, stdout="")

    monkeypatch.setattr(hermes.Runner, "run", cli)
    monkeypatch.setattr(conv, "_system", system)
    p.quiet = conv._quiet
    monkeypatch.setattr(conv, "_quiet", lambda _: p.calls.append("drain"))
    monkeypatch.setattr(conv, "_wait_for_rust", lambda _: None)
    monkeypatch.setattr(drain, "done", lambda *_: p.calls.append("resume"))
    p.activate = lambda: conv.activate_if_managed(p.runner, home, config)
    p.rollback = lambda *extra: installer.main(["conversations", "rollback", *extra])
    return p


def test_new_place_after_encryption_sealing_and_engine_verification(place, monkeypatch, capsys):
    p = place
    migrations.unmark([migrations.RUST_AGENT])
    setup = SimpleNamespace(port=443, language="en", profile="mini", backup=None, keys={"test": 1}, vault_keys=True)
    noop = lambda *a, **kw: None
    monkeypatch.setattr(cloud, "read", lambda _: setup)
    monkeypatch.setattr(cloud, "public_address", lambda: "192.0.2.1")
    monkeypatch.setattr(cloud, "write_setup", noop)
    monkeypatch.setattr(installer, "PROGRESS", None)
    monkeypatch.setattr(installer, "compress_memory", noop)
    monkeypatch.setattr(installer, "pick_block", lambda **kw: Ports(8640))
    monkeypatch.setattr(installer, "gateway_service", noop)
    monkeypatch.setattr(installer, "finish", lambda *a: 0)
    monkeypatch.setattr(shared_images, "use_shared", noop)
    for name in ("sandbox_runtime", "install", "apply_patches", "setup_hub"):
        monkeypatch.setattr(hermes, name, noop)
    for name in ("sandboxes_at_gateway_start", "installs_off_at_gateway"):
        monkeypatch.setattr(migrations, name, noop)
    monkeypatch.setattr(space, "encrypt", lambda *a, **kw: p.calls.append("encrypt") or 0)
    monkeypatch.setattr(vault_keys, "enable", lambda *a, **kw: p.calls.append("seal"))

    def switched(runner, home, own_hermes):
        assert own_hermes and home == p.home
        migrations.mark([migrations.RUST_AGENT], runner)
        p.calls.append("verified")
        return []

    monkeypatch.setattr(migrations, "run_steps", switched)
    args = SimpleNamespace(cloud="ignored", ports=None, push_service="", languages="en")
    assert installer.cloud_install(args, p.runner, SimpleNamespace(cloud="test")) == 0
    assert p.calls == ["encrypt", "seal", "verified", "drain", "stop", "activate", "start"]
    assert "It's ready" in capsys.readouterr().out
    assert json.loads(p.config.with_name("setup-progress.json").read_text())["label"] == "Ready"


@pytest.fixture
def updating(place, monkeypatch):
    from bipinstall import shared_hermes

    p = place
    p.tail = []
    monkeypatch.setattr(drain, "_budget", None)
    monkeypatch.setenv("BIPAGENTS_BEFORE", "same")
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(p.home))
    monkeypatch.delenv("BIPAGENTS_PULL_FAILED", raising=False)
    monkeypatch.setattr(upgrade, "head", lambda: "same")
    monkeypatch.setattr(upgrade, "pocket_restart", lambda: None)
    monkeypatch.setattr(rustbridge, "missed", lambda _: False)
    monkeypatch.setattr(migrations, "run_steps", lambda runner, own_hermes: p.calls.append("verified") or [])
    monkeypatch.setattr(migrations, "is_place", lambda _: True)
    monkeypatch.setattr(shared_hermes, "root", lambda: p.home)
    monkeypatch.setattr(shared_hermes, "follow", lambda runner: p.tail.append("shared"))
    monkeypatch.setattr(search, "follow_pinned_searxng_result",
                        lambda *a, **k: p.tail.append("search") or {"status": "unchanged"})
    monkeypatch.setattr(search, "configure_hermes_local_search", lambda *a, **k: p.tail.append("configure"))
    monkeypatch.setattr(upgrade, "install_command", lambda runner: p.tail.append("command"))
    monkeypatch.setattr(installer, "tidy", lambda runner: p.tail.append("tidy"))
    return p


@pytest.mark.parametrize("phase,attempts", [("verify", 1), ("backup", 1), ("verify", 3)])
def test_failed_switch_leaves_hermes_maintained_and_retries_next_update(updating, capsys, phase, attempts):
    p = updating
    bridgeconf.set_rust_agent(p.config, False)
    migrations.unmark([migrations.RUST_AGENT])
    migrations._write_rust_switch_state(p.home, "failed", phase=phase, rolled_back=phase == "verify",
                                        attempts=attempts)
    assert upgrade.main(["--auto"]) == 0
    assert p.tail == ["shared", "search", "configure", "command", "tidy"]
    assert p.calls == ["verified"]
    assert migrations.RUST_AGENT not in migrations.done()
    assert not bridgeconf.rust_agent_enabled(p.config)
    output = capsys.readouterr().out
    assert "Conversations deferred" in output and phase in output
    bridgeconf.set_rust_agent(p.config, True)
    migrations.mark([migrations.RUST_AGENT], p.runner)
    migrations._write_rust_switch_state(p.home, "ok", finalized=True)
    assert upgrade.main(["--auto"]) == 0
    assert p.calls == ["verified", "verified", "drain", "stop", "activate", "start"]


def test_update_reports_refusal_without_exposing_cli_details_and_checks_restart(updating, capsys, monkeypatch):
    p = updating
    p.refuse = True
    monkeypatch.setattr(conv, "_wait_for_rust", lambda _: p.calls.append("health"))
    assert upgrade.main(["--auto"]) == 0
    assert p.calls == ["verified", "health", "drain", "stop", "activate", "start", "health"]
    assert p.status["state"] == "inactive"
    assert p.tail == ["search", "command", "tidy"]
    output = capsys.readouterr().out
    assert "Conversations deferred" in output and "private diagnostic" not in output


def test_busy_drain_defers_activation_and_keeps_update_tail(updating, monkeypatch, capsys):
    p = updating

    def busy(request):
        assert request.url.path == "/v1/update/drain"
        return conv.httpx.Response(200, json={"drained": False, "turns": 1})

    client = conv.httpx.Client
    monkeypatch.setattr(conv.httpx, "Client", lambda **kw: client(transport=conv.httpx.MockTransport(busy), **kw))
    monkeypatch.setattr(conv, "_quiet", p.quiet)
    assert upgrade.main(["--auto"]) == 0
    assert p.calls == ["verified", "resume"]
    assert p.tail == ["search", "command", "tidy"]
    assert "A turn is still running" in capsys.readouterr().out


@pytest.mark.parametrize("reason", ["inconsistent", "half_migrated", "start", "health", "rollback"])
def test_failed_activation_is_not_lock_contention_and_keeps_update_tail(updating, monkeypatch, capsys, reason):
    p = updating
    if reason == "inconsistent":
        p.status.update(state="active", generation=0)
    if reason == "half_migrated":
        p.status.update(state="preparing", generation=6)
        p.refuse = True
    if reason == "start":
        system = conv._system
        monkeypatch.setattr(conv, "_system", lambda args:
                            SimpleNamespace(returncode=1) if args[2] == "start" else system(args))
    if reason == "health":
        def check(_):
            if "start" in p.calls:
                raise migrations.NotYet("Restart failed.")
        monkeypatch.setattr(conv, "_wait_for_rust", check)
    if reason == "rollback":
        migrations._write_rust_switch_state(p.home, "failed", phase="rollback")
    assert upgrade.main(["--auto"]) == 70
    assert p.tail == ["search", "command", "tidy"]
    output = capsys.readouterr().out
    assert "Conversation activation failed" in output and "private diagnostic" not in output
    if reason in ("inconsistent", "rollback"):
        assert p.calls == ["verified"]


@pytest.mark.parametrize("old_state", ["inactive", "preparing"])
def test_activate_once_and_retain_timeline_rollback(place, old_state):
    p = place
    p.status["state"] = old_state
    p.running = old_state == "inactive"
    p.activate()
    p.activate()
    expected = ["drain", "stop"] if old_state == "inactive" else ["stop", "reset"]
    assert p.calls == expected + ["activate", "start"]
    assert p.rollback() == 0
    assert p.rollback() == 0
    p.activate()
    assert p.calls[4:] == ["drain", "stop", "rollback", "start"]
    assert bridgeconf.rust_agent_enabled(p.config)


@pytest.mark.parametrize("reason", ["home", "coexist", "preexisting", "version", "keep", "dry", "darwin"])
def test_not_for_other_accounts_or_old_releases(place, monkeypatch, reason):
    p = place
    if reason == "home":
        p.config.write_text("[hermes]\nrust_agent = true\n")
    if reason == "coexist":
        bridgeconf.set_coexist_hermes(p.config)
    if reason == "preexisting":
        p.config.with_name("existing-hermes.json").write_text('{"preexisting":true}')
    if reason == "version":
        monkeypatch.setattr(app_version, "VERSION", "1.2.2")
    if reason == "keep":
        monkeypatch.setenv("BIPAGENTS_KEEP_HERMES", "1")
    if reason == "dry":
        p.runner.dry = True
    if reason == "darwin":
        monkeypatch.setattr(conv.platform, "system", lambda: "Darwin")
    monkeypatch.setattr(rustbridge, "cli", lambda _: pytest.fail("unexpected CLI"))
    p.activate()
    assert not p.calls


@pytest.mark.parametrize("reason", ["lab", "forced", "missing", "failed", "unmarked", "wrong_release"])
def test_no_implicit_or_unverified_engine(place, monkeypatch, reason):
    p = place
    if reason == "lab":
        monkeypatch.setenv("BIPAGENTS_LAB_REFONTE", "1")
    if reason == "forced":
        monkeypatch.setenv("BIPAGENTS_RUST_AGENT", "1")
    if reason == "missing":
        bridgeconf.set_rust_agent(p.config, False)
    if reason == "failed":
        migrations._write_rust_switch_state(p.home, "failed")
    if reason == "unmarked":
        migrations.unmark([migrations.RUST_AGENT])
    if reason == "wrong_release":
        monkeypatch.setattr(rustbridge, "cli", lambda _: ["older-binary"])
    with pytest.raises(migrations.NotYet):
        p.activate()
    assert not p.calls


@pytest.mark.parametrize("status", [
    {}, {"state": "unknown"}, {"state": "active", "dirty": False, "generation": 0},
    {"state": "active", "dirty": True, "generation": 8},
    {"state": "active", "dirty": 0, "generation": 8},
    {"state": "active", "dirty": False, "generation": True},
    {"state": "preparing", "dirty": False, "generation": 8},
])
def test_bad_or_dirty_state_never_flips_either_switch(place, status):
    p = place
    p.status = status
    old = p.config.read_bytes(), (p.home / migrations.RUST_SWITCH_STATE).read_bytes()
    assert p.rollback("--hermes") == 1
    assert "blocked" in migrations.rollback_rust_agent(p.runner, p.home)
    assert old == (p.config.read_bytes(), (p.home / migrations.RUST_SWITCH_STATE).read_bytes())
    assert not p.calls


def test_late_write_stops_rollback_without_losing_service(place):
    p = place
    p.late_write = True
    p.status.update(state="active", generation=3)
    assert p.rollback("--hermes") == 1
    assert p.calls == ["drain", "stop", "start"]
    assert p.running and bridgeconf.rust_agent_enabled(p.config)


def test_no_migration_while_still_running_or_unreachable(place, monkeypatch):
    p = place
    p.stubborn = True
    with pytest.raises(migrations.NotYet, match="still running"):
        p.activate()
    assert p.calls == ["drain", "stop", "start"]
    monkeypatch.setattr(conv, "_system", lambda _: SimpleNamespace(returncode=1))
    with pytest.raises(migrations.NotYet, match="systemd"):
        p.activate()
    assert not p.calls[3:]


def test_busy_place_keeps_serving(place, monkeypatch):
    p = place

    def busy(_):
        raise migrations.NotYet("still busy")

    monkeypatch.setattr(conv, "_quiet", busy)
    with pytest.raises(migrations.NotYet, match="still busy"):
        p.activate()
    assert p.calls == ["resume"]


def test_engine_rollback_survives_the_next_update(place, monkeypatch):
    p = place
    p.status.update(state="rolling_back", generation=7)
    assert p.rollback("--hermes") == 0
    assert p.calls == ["stop", "reset", "rollback", "start", "drain", "stop", "hermes", "start"]
    assert not bridgeconf.rust_agent_enabled(p.config)
    assert migrations.RUST_AGENT not in migrations.done()
    state = migrations._read_rust_switch_state(p.home)
    assert state["state"] == "rolled_back" and state["rolled_back"] is True
    monkeypatch.setattr(migrations, "MIGRATIONS", [(migrations.RUST_AGENT, migrations.switch_to_rust_agent)])
    assert migrations.run_steps(p.runner, p.home)[0][0] == "skipped"
    assert migrations.RUST_AGENT not in migrations.done()
    p.activate()
    assert p.calls.count("activate") == 0


def test_refused_engine_rollback_never_forces_a_config_flip(place):
    p = place
    p.status.update(state="rolled_back", generation=8)
    p.refuse_engine = True
    assert p.rollback("--hermes") == 1
    assert bridgeconf.rust_agent_enabled(p.config) and p.running
    assert migrations._read_rust_switch_state(p.home)["state"] == "rolling_back"
    with pytest.raises(migrations.NotYet, match="disabled"):
        migrations.switch_to_rust_agent(p.runner, p.home)


def test_health_and_quiet_need_positive_answers(tmp_path, monkeypatch):
    cfg = tmp_path / "bridge.toml"
    cfg.write_text('port = 1234\nbridge_key = "synthetic"\n')
    monkeypatch.setattr(drain, "ANSWER_WAIT", 0)
    answers = iter([dict(engine="hermes", engine_ready=True), dict(engine="rust", engine_ready=False),
                    dict(engine="rust", engine_ready=True), dict(drained=False), dict(drained=True)])

    def server(request):
        if request.method == "GET":
            assert request.url.path == "/health"
        else:
            assert request.url.path == "/v1/update/drain"
            assert request.headers["Authorization"] == "Bearer synthetic"
        return conv.httpx.Response(200, json=next(answers))

    client = conv.httpx.Client
    transport = conv.httpx.MockTransport(server)
    monkeypatch.setattr(conv.httpx, "Client", lambda **kw: client(transport=transport, **kw))
    for _ in range(2):
        with pytest.raises(migrations.NotYet, match="readiness"):
            conv._wait_for_rust(cfg)
    conv._wait_for_rust(cfg)
    with pytest.raises(migrations.NotYet, match="idle"):
        conv._quiet(cfg)
    conv._quiet(cfg)


def test_status_read_only_and_automatic_update_never_inverts_an_interrupted_rollback(place, capsys):
    p = place
    p.status.update(state="rolling_back", generation=4)
    assert installer.main(["conversations", "status"]) == 0
    assert json.loads(capsys.readouterr().out) == p.status
    with pytest.raises(migrations.NotYet, match="interrupted rollback"):
        p.activate()
    assert not p.calls


def test_repeated_full_rollback_is_idempotent(place):
    p = place
    p.status.update(state="active", generation=7)
    assert p.rollback("--hermes") == 0
    assert p.rollback("--hermes") == 0
    assert p.calls.count("hermes") == p.calls.count("rollback") == 1


def test_do_not_flip_if_operator_intent_cannot_be_recorded(place, monkeypatch):
    p = place
    p.status.update(state="rolled_back", generation=4)
    monkeypatch.setattr(migrations, "_write_rust_switch_state", lambda *a, **k: None)
    assert p.rollback("--hermes") == 1
    assert not p.calls and bridgeconf.rust_agent_enabled(p.config)


def test_first_wave_waits_for_server_search_then_activates(place):
    p = place
    migrations.unmark([migrations.RUST_AGENT])
    bridgeconf.set_rust_agent(p.config, False)
    migrations._write_rust_switch_state(p.home, "failed", phase="search")
    with pytest.raises(migrations.NotYet):
        p.activate()  # no offer setup and no update in progress
    setup = p.config.with_name("setup.json")
    setup.write_text('{"pair": "fresh"}')
    p.activate()
    assert not p.calls and p.status["state"] == "inactive"
    setup.unlink()  # the phone claimed the place before the next update
    conv.activate_if_managed(p.runner, p.home, p.config, upgrading=True)
    assert not p.calls and p.status["state"] == "inactive"
    bridgeconf.set_rust_agent(p.config, True)
    migrations._write_rust_switch_state(p.home, "ok", finalized=True)
    migrations.mark([migrations.RUST_AGENT], p.runner)
    conv.activate_if_managed(p.runner, p.home, p.config, upgrading=True)
    assert p.calls == ["drain", "stop", "activate", "start"]


@pytest.mark.parametrize("reason", ["backup", "verify", "rolling_back", "preparing", "active"])
def test_failed_engine_is_not_a_search_deferral(place, reason):
    p = place
    migrations.unmark([migrations.RUST_AGENT])
    bridgeconf.set_rust_agent(p.config, False)
    phase = reason if reason in ("backup", "verify") else "search"
    migrations._write_rust_switch_state(p.home, "failed", phase=phase)
    if phase == "search":
        p.status.update(state=reason, generation=123)
    setup = p.config.with_name("setup.json")
    setup.write_text('{"pair": "fresh"}')
    with pytest.raises(migrations.NotYet):
        p.activate()
    setup.unlink()
    with pytest.raises(migrations.NotYet):
        conv.activate_if_managed(p.runner, p.home, p.config, upgrading=True)
    assert not p.calls


def test_deferred_backup_keeps_local_hermes_updates_and_fixes(updating, monkeypatch):
    from bipinstall import hermes_auto, shared_hermes, update

    p = updating
    bridgeconf.set_rust_agent(p.config, False)
    migrations.unmark([migrations.RUST_AGENT])
    migrations._write_rust_switch_state(p.home, "failed", phase="backup")
    monkeypatch.setattr(migrations, "is_place", lambda _: False)
    monkeypatch.setattr(shared_hermes, "root", lambda: None)
    monkeypatch.setattr(upgrade, "runs_bipagents", lambda _: True)
    monkeypatch.setattr(hermes, "hermes_bin", lambda: str(p.config))
    monkeypatch.setattr(hermes_auto, "enabled", lambda: True)
    monkeypatch.setattr(hermes_auto, "follow", lambda *args: p.tail.append("auto"))
    monkeypatch.setattr(upgrade, "head", lambda: "new")
    monkeypatch.setattr(upgrade, "git", lambda *args: SimpleNamespace(stdout="hermes/patches/fix.patch", returncode=0))
    monkeypatch.setattr(update, "main", lambda args: p.tail.append(args[0]))
    assert upgrade.main(["--auto"]) == 0
    assert p.tail == ["auto", "search", "configure", "--fixes-only", "command"]


def test_seat_agent_reports_activation_failure_as_error_not_lock(updating, monkeypatch):
    import io
    from test_coexist_and_d1_n15 import _seat_agent

    p = updating
    p.status.update(state="active", generation=0)
    code = upgrade.main(["--auto"])
    assert code == 70
    seat = _seat_agent()
    logs = []
    monkeypatch.setattr(seat, "log", logs.append)
    monkeypatch.setattr(seat, "pwd", SimpleNamespace(getpwnam=lambda _: SimpleNamespace(pw_dir=str(p.home), pw_uid=555)))
    monkeypatch.setattr(seat, "shared_revision_allowed", lambda: False)
    monkeypatch.setattr(seat, "read_json", lambda _: {})
    monkeypatch.setattr(seat, "own_disk", lambda *args: None)
    monkeypatch.setattr(seat, "forget_cards_seen", lambda _: None)
    monkeypatch.setattr(seat, "open", lambda *args: io.StringIO(), raising=False)
    monkeypatch.setattr(seat, "subprocess", SimpleNamespace(run=lambda *a, **k: SimpleNamespace(returncode=code)))
    seat.update(1, "a" * 40)
    assert any("update exited 70" in line for line in logs)
    assert all("update busy" not in line for line in logs)


def test_pinned_offer_reports_failure_before_migration_without_disclosing_command(updating, monkeypatch):
    p = updating
    bridgeconf.set_rust_agent(p.config, False)
    migrations.unmark([migrations.RUST_AGENT])
    (p.home / migrations.RUST_SWITCH_STATE).unlink()
    monkeypatch.setenv("BIPAGENTS_TO", "a" * 40)
    monkeypatch.setattr(upgrade, "head", lambda: "a" * 40)
    monkeypatch.setattr(upgrade, "git", lambda *a: SimpleNamespace(stdout="browser/Containerfile\n", returncode=0))
    unit = p.home / ".config/systemd/user/bipagents-browser-test.service"
    unit.parent.mkdir(parents=True)
    unit.touch()
    monkeypatch.setattr(rustbridge, "missed", lambda *a: False)
    monkeypatch.setattr(hermes, "sandbox_runtime", lambda: "podman")

    def fail(*a):
        raise RuntimeError("private diagnostic")

    monkeypatch.setattr(hermes, "build_browser", fail)
    with pytest.raises(RuntimeError, match="private diagnostic"):
        upgrade.main(["--auto"])
    assert p.calls == []
    state = migrations._read_rust_switch_state(p.home)
    assert state["state"] == "failed"
    assert state["error"] == "Rust not attempted: browser update failed (RuntimeError)"
    assert not state.get("attempts")
    assert migrations.RUST_AGENT in migrations.pending()
    assert not bridgeconf.rust_agent_enabled(p.config)


def test_skipped_switch_preserves_recovery_and_does_not_consume_an_attempt(place, monkeypatch):
    p = place
    bridgeconf.set_rust_agent(p.config, False)
    monkeypatch.setenv("BIPAGENTS_TO", "b" * 40)
    for state in ("rolling_back", "rolled_back", "switching", "ok"):
        migrations._write_rust_switch_state(p.home, state, backup_dir="keep")
        upgrade._report_skipped_switch(p.home, "test")
        assert migrations._read_rust_switch_state(p.home)["state"] == state
        assert migrations._read_rust_switch_state(p.home)["backup_dir"] == "keep"
    migrations._write_rust_switch_state(p.home, "failed", phase="search", attempts=1, bridge_release="test")
    upgrade._report_skipped_switch(p.home, "pre-existing Hermes")
    result = migrations._read_rust_switch_state(p.home)
    assert result["attempts"] == 1 and result["bridge_release"] == "test"
    assert result["error"] == "Rust not attempted: pre-existing Hermes"
