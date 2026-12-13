"""Offline host pilot. Model a checkout whose pull would replace the running guard."""
import importlib.util
import io
import json
import os
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock

import pytest

from bipinstall import search, server_tools, shared_images


HEAD = "a" * 40
PREVIOUS = "b" * 40
AGENT = "seat-agent.py"


@pytest.fixture
def host(tmp_path, monkeypatch):
    lib = tmp_path / "lib"
    repo = lib / "repo"
    (repo / "installer/bipinstall").mkdir(parents=True)
    cloud = repo / "installer/cloud"
    cloud.mkdir()
    (cloud / AGENT).write_text("incompatible")
    (lib / AGENT).write_text("guard")
    conf = tmp_path / "guichet.json"
    conf.write_text('{"migration_candidates":[1]}')
    spec = importlib.util.spec_from_file_location("host_agent", Path(__file__).parents[1] / "cloud" / AGENT)
    agent = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(agent)
    agent.CONF = str(conf)
    agent.SHARED_REPO = str(repo)
    agent.PRETEST_REPO = str(lib / "repo-pretest")
    agent.log = Mock()
    monkeypatch.setattr(server_tools, "CONF", conf, raising=False)
    monkeypatch.setattr(server_tools, "_git", lambda *_: HEAD)
    monkeypatch.setattr(server_tools, "forward", lambda *_: True)
    return SimpleNamespace(agent=agent, repo=repo, lib=lib, conf=conf, installed=lib / AGENT)


def test_nightly_pull_and_timer_keep_the_agent_and_the_tools_mark(host, monkeypatch):
    # Exercise main -> refresh_here -> refresh. Only the checkout identity, uid and IO are doubles.
    mark = host.lib / server_tools.MARK
    mark.write_text(PREVIOUS)
    monkeypatch.setattr(server_tools, "LIB", host.lib)
    monkeypatch.setattr(server_tools, "__file__", str(host.repo / "installer/bipinstall/server_tools.py"))
    refresh = server_tools.refresh
    monkeypatch.setattr(server_tools, "refresh", lambda repo: refresh(repo, host.lib))
    monkeypatch.setattr(os, "geteuid", lambda: 0)
    timer, pull, ensure = Mock(), Mock(return_value=0), Mock()
    monkeypatch.setattr(shared_images, "install_timer", timer)
    monkeypatch.setattr(shared_images, "pull", pull)
    monkeypatch.setattr(search, "ensure_local_search", ensure)
    replace = Mock(wraps=os.replace)
    monkeypatch.setattr(os, "replace", replace)
    for args in (["pull"], ["pull", "--timer"]):
        assert shared_images.main(args) == 0
        assert host.installed.read_text() == "guard"
        assert mark.read_text() == PREVIOUS
        replace.assert_not_called()
    timer.assert_called_once_with()
    assert pull.call_count == ensure.call_count == 2
    # Fresh decision, same checkout. A deferred refresh must not have marked it as installed.
    host.conf.write_text("{}")
    assert shared_images.main(["pull"]) == 0
    assert host.installed.read_text() == "incompatible"
    assert mark.read_text().strip() == HEAD


@pytest.mark.parametrize("data", ['{"migration_candidates":[1]}', '{"migration_candidates":null}',
                                  '{"migration_candidates":[false]}', '[]', '{', 'link', 'directory'])
def test_protected_or_unknown_scope_precedes_even_the_first_copy(host, data, monkeypatch):
    host.conf.unlink()
    if data == "link":
        host.conf.symlink_to(host.conf.parent / "missing")
    elif data == "directory":
        host.conf.mkdir()
    else:
        host.conf.write_text(data)
    writes = Mock(wraps=Path.write_bytes)
    monkeypatch.setattr(Path, "write_bytes", lambda p, b: writes(p, b))
    assert server_tools.refresh(host.repo, host.lib, root_only=False) == []
    writes.assert_not_called()
    assert not (host.lib / server_tools.MARK).exists()
    assert host.installed.read_text() == "guard"


@pytest.mark.parametrize("data", [None, '{}', '{"migration_candidates":[]}'])
def test_ordinary_refresh_and_prepare(host, data, monkeypatch):
    if data is None:
        host.conf.unlink()
    else:
        host.conf.write_text(data)
    assert server_tools.refresh(host.repo, host.lib, root_only=False) == [AGENT]
    assert host.installed.read_text() == "incompatible"
    calls = fake_commands(host, monkeypatch)
    assert host.agent.main(["--prepare", HEAD]) == 0
    assert any("checkout" in cmd for cmd in calls)
    assert any(cmd[2:4] == ["bipinstall.shared_images", "pull"] for cmd in calls)
    assert any(cmd[2:4] == ["bipinstall.shared_images", "views"] for cmd in calls)


def fake_commands(host, monkeypatch):
    agent = host.agent
    calls = []

    def run(cmd, **kwargs):
        calls.append(cmd)
        if cmd[2:4] == ["bipinstall.shared_images", "pull"]:
            # Model the effect of an old pull that knows nothing of local migration candidates.
            host.installed.write_text("replaced by legacy pull")
        return SimpleNamespace(returncode=0, stdout="")

    monkeypatch.setattr(agent.subprocess, "run", run)
    agent.open = lambda *a, **kw: io.StringIO() if str(a[0]).startswith("/var/log/") else open(*a, **kw)
    agent.shared_on = lambda: True
    agent.ensure_shared_search = Mock()
    return calls


@pytest.mark.parametrize("data", ['{"migration_candidates":[1]}', '{"migration_candidates":"1"}', '{'])
def test_prepare_before_the_first_round_never_selects_a_legacy_timer_target(host, data, monkeypatch):
    host.conf.write_text(data)
    calls = fake_commands(host, monkeypatch)
    assert host.agent.main(["--prepare", HEAD, host.agent.KNOWN_REPOS[0]]) == 0
    assert host.installed.read_text() == "guard"
    assert calls == []
    host.agent.ensure_shared_search.assert_not_called()


@pytest.mark.parametrize("pretest", [False, True])
def test_neighbour_keeps_its_own_update_without_running_shared_code(host, pretest, monkeypatch):
    agent = host.agent
    agent.MIGRATION_SEATS = agent.migration_seats(json.loads(host.conf.read_text()))
    calls = fake_commands(host, monkeypatch)
    home = str(host.lib.parent)
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda user: SimpleNamespace(pw_dir=home, pw_uid=1002))
    agent.own_disk = agent.read_json = agent.forget_cards_seen = Mock()
    agent.no_door_in = Mock(return_value=False)
    agent.refresh_tools = Mock()
    repo = agent.KNOWN_REPOS[0]
    assert agent.update_order(2, HEAD, home=home, moves=home + "/moves", first_check=lambda: False,
                              repo=repo, pretest=pretest)
    assert host.installed.read_text() == "guard"
    assert len(calls) == 1 and calls[0][:3] == ["sudo", "-iu", "bip2"]
    assert "BIPAGENTS_TO=" + HEAD in calls[0] and "BIPAGENTS_TO_REPO=" + repo in calls[0]
    agent.refresh_tools.assert_not_called()
    agent.no_door_in.assert_not_called()
    agent.ensure_shared_search.assert_not_called()


def test_bootstrap_retains_only_the_local_scope(host):
    host.conf.write_text(json.dumps(dict(server="lab", url="https://invalid.test", bootstrap="once",
                                         migration_candidates=[1])))
    answer = dict(server="lab", token="t" * 43, seats={"1": dict(v=1, port=443, pair="a" * 43)},
                  migration_candidates=[])
    assert host.agent.bootstrap(str(host.conf), str(host.conf.parent), caller=lambda *args: answer) == 0
    assert json.loads(host.conf.read_text()).get("migration_candidates") == [1]


def test_guard_also_covers_direct_preparation_and_search_retries(host, monkeypatch):
    agent = host.agent
    agent.MIGRATION_SEATS = None
    run = Mock(return_value=SimpleNamespace(returncode=0, stdout=""))
    monkeypatch.setattr(agent.subprocess, "run", run)
    agent.shared_on = lambda: True
    agent.open = lambda *a, **kw: io.StringIO()
    agent._has_search = lambda repo: True
    agent._write_json_state = Mock()
    agent._read_json_state = Mock(return_value={})
    agent._search_revision = lambda repo: HEAD
    # Keep even the import-time default runner inert on the unprotected parent.
    ensure = agent.ensure_shared_search
    agent.ensure_shared_search = lambda **kw: ensure(runner=run, unit_path=str(host.conf), **kw)
    agent.prepare_shared(HEAD)
    agent.prepare_pretest(HEAD)
    agent.views_again()
    agent.shared_gc()
    agent.ensure_shared_search(repo=str(host.repo))
    run.assert_not_called()
    agent._write_json_state.assert_not_called()


def test_new_timer_and_boot_check_before_importing_any_checkout(host):
    import shlex
    import subprocess
    import sys

    import yaml

    service = dict(shared_images.units(host.repo))["bipagents-images.service"]
    assert "ExecCondition=" in service
    command = next(line for line in service.splitlines() if line.startswith("ExecCondition="))
    argv = shlex.split(command.split("=", 1)[1])
    assert argv[:3] == ["/usr/bin/python3", "-IS", "-c"]
    boot = (Path(__file__).parents[1] / "cloud/user-data.yaml").read_text()
    commands = yaml.safe_load(boot)["runcmd"]
    clone = next(i for i, c in enumerate(commands) if "git clone" in c)
    assert commands[clone - 1] == f"if python3 -IS -c '{argv[3]}' 2>/dev/null; then"
    assert "checkout" in commands[clone + 1] and "shared_images pull" in commands[clone + 2]
    assert commands[clone + 3] == "fi"
    # Run only the standalone Python expression against the disposable configuration.
    check = argv[3].replace('"/etc/bipagents"', repr(str(host.conf.parent)))
    assert check != argv[3]
    for data, allowed in ((None, True), ("{}", True), ('{"migration_candidates":[]}', True),
                          ('{"migration_candidates":[1]}', False), ('{"migration_candidates":null}', False),
                          ("null", False), ("{", False)):
        if data is None:
            host.conf.unlink()
        else:
            host.conf.write_text(data)
        result = subprocess.run([sys.executable, "-B", "-IS", "-c", check], capture_output=True, timeout=5)
        assert (result.returncode == 0) == allowed
