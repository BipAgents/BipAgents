"""An update that stopped on the way (22/12/2026: a person's place kept the program of 1.2.2 beside the files of 1.3,
« done » at the counter server, nothing said anywhere). What really runs is told, apart from the files; how the updater
ended is told; the next update, even to the same version, brings what the one that stopped didn't."""
import contextlib
import importlib.util
import json
import os
import pwd
import subprocess
from pathlib import Path
from types import SimpleNamespace

import pytest

from bipinstall import rustbridge, upgrade

ROOT = Path(__file__).resolve().parents[2]


@pytest.fixture
def agent(tmp_path, monkeypatch):
    spec = importlib.util.spec_from_file_location("seat_agent", ROOT / "installer" / "cloud" / "seat-agent.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    monkeypatch.setenv("BIPAGENTS_STATE_DIR", str(tmp_path / "state"))
    return module


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), "-c", "user.email=t@t", "-c", "user.name=t", *args], check=True,
                          capture_output=True, text=True).stdout.strip()


@pytest.fixture
def repo(tmp_path):
    """Two versions, `old` and `new`: another bridge, another browser image."""
    folder = tmp_path / "repo"
    git(tmp_path, "init", "-q", str(folder))
    commits = []
    for version in ("old", "new"):
        for name in ("bridge-rs/main.rs", "browser/Containerfile"):
            (folder / name).parent.mkdir(exist_ok=True)
            (folder / name).write_text(version)
        git(folder, "add", ".")
        git(folder, "commit", "-qm", version)
        commits.append(git(folder, "rev-parse", "HEAD"))
    keys = [rustbridge.key_at(folder, commit) for commit in commits]
    return SimpleNamespace(path=folder, old=commits[0], new=commits[1], old_key=keys[0], new_key=keys[1])


def program(proc, pid, path, *words):
    (proc / str(pid)).mkdir(parents=True)
    (proc / str(pid) / "exe").symlink_to(path)
    (proc / str(pid) / "cmdline").write_bytes(b"\0".join(w.encode() for w in ("bipbridge", *words)) + b"\0")


def test_the_bridge_that_runs_is_read_from_the_program_itself(agent, tmp_path, monkeypatch):
    home, proc = tmp_path / "home", tmp_path / "proc"
    bridges = home / ".local" / "share" / "bipagents" / "bridge"
    program(proc, 10, bridges / "aaaaaaaaaaaa" / "bipbridge", "serve", "--config", "x")
    program(proc, 11, bridges / "bbbbbbbbbbbb" / "bipbridge", "doctor")          # a command of its own, not its service
    program(proc, 12, tmp_path / "other" / ".local/share/bipagents/bridge/cccccccccccc/bipbridge", "serve")
    assert agent.bridges_running(str(home), os.getuid(), str(proc)) == {"aaaaaaaaaaaa"}
    assert agent.bridges_running(str(home), os.getuid() + 1, str(proc)) == set()   # another account's
    assert rustbridge.running(home, proc) == "aaaaaaaaaaaa"
    program(proc, 13, str(bridges / "dddddddddddd" / "bipbridge") + " (deleted)", "serve")   # its folder replaced
    assert agent.bridges_running(str(home), os.getuid(), str(proc)) == {"aaaaaaaaaaaa", "dddddddddddd"}
    assert agent.bridges_running(str(home), os.getuid(), str(tmp_path / "none")) == set()
    assert rustbridge.running(home, tmp_path / "none") is None


def test_a_place_says_whether_its_program_is_the_one_of_its_files(agent, repo, monkeypatch):
    monkeypatch.setattr(agent, "SHARED_REPO", str(repo.path.parent / "gone"))
    monkeypatch.setattr(agent, "PRETEST_REPO", str(repo.path))
    keys = {repo.old_key}
    monkeypatch.setattr(agent, "bridges_running", lambda home, uid: keys)
    assert agent.bridge_key(repo.new[:12]) == repo.new_key   # the updater's own key (rustbridge.py), said by root's
    assert agent.bridge_current("/h", 1000, repo.new[:12]) is False
    assert agent.bridge_current("/h", 1000, repo.old[:12]) is True
    keys.add(repo.new_key)   # a restart under way
    assert agent.bridge_current("/h", 1000, repo.new[:12]) is True
    # not known, never a guess: no version, none that root's checkouts have, a word that isn't a commit, none runs
    for said in (None, "f" * 12, "--help000000", "HEAD", repo.new):
        assert agent.bridge_current("/h", 1000, said) is None
    keys.clear()
    assert agent.bridge_current("/h", 1000, repo.new[:12]) is None


@pytest.fixture
def order(agent, monkeypatch, tmp_path):
    """An update order of place 2 whose updater ends as `said` says."""
    monkeypatch.setattr(agent, "account", lambda number: "bip2")
    monkeypatch.setattr(agent.pwd, "getpwnam",
                        lambda name: pwd.struct_passwd((name, "x", 1001, 1001, "", str(tmp_path / "h"), "/bin/sh")))
    for name in ("prepare_shared", "prepare_pretest", "refresh_tools", "own_disk", "forget_cards_seen", "log"):
        monkeypatch.setattr(agent, name, lambda *a, **k: None)
    monkeypatch.setattr(agent, "no_door_in", lambda repo: False)
    monkeypatch.setattr(agent, "read_json", lambda path: {})
    monkeypatch.setattr(agent, "shared_gc", lambda: None)
    log = tmp_path / "update.log"
    monkeypatch.setattr(agent, "open", lambda path, mode="r", **k: open(log if "bipagents-update" in str(path) else path,
                                                                        mode, **k), raising=False)
    said = SimpleNamespace(code=0)

    def run(command, **kwargs):
        if isinstance(said.code, Exception):
            raise said.code
        return subprocess.CompletedProcess(command, said.code)

    monkeypatch.setattr(agent, "subprocess", SimpleNamespace(run=run, SubprocessError=subprocess.SubprocessError,
                                                             DEVNULL=subprocess.DEVNULL))
    said.go = lambda: agent._ordinary_update_order(2, "4e1bb892789d" + "0" * 28, str(tmp_path / "moves"),
                                                    None, None, None, False, lambda: False)
    return said


@pytest.mark.parametrize("code, why", [(75, "exit 75 (another update was running)"), (2, "exit 2"), (1, "exit 1"),
                                       (137, "exit 137 (killed, signal 9)"), (-9, "exit 137 (killed, signal 9)"),
                                       (subprocess.TimeoutExpired("sudo", 3600), "TimeoutExpired"),
                                       (OSError(28, "No space left on device"), "OSError")])
def test_an_update_that_stops_early_is_told_until_one_ends_well(agent, order, code, why):
    order.code = code
    order.go()
    told = agent.update_beat_fields(2)
    assert told["update_failed"] == "4e1bb892789d: " + why
    assert told["update_failed_at"] > 0
    assert agent.update_beat_fields(1) == {}   # the place's own
    order.code = 0
    order.go()
    assert agent.update_beat_fields(2) == {}


def test_the_shared_cleaning_that_fails_after_it_isn_t_the_place_s_update(agent, order, monkeypatch):
    def slow():
        raise subprocess.TimeoutExpired("gc", 600)
    monkeypatch.setattr(agent, "shared_gc", slow)
    order.go()
    assert agent.update_beat_fields(2) == {}


def test_the_memory_guard_never_stops_an_update(agent, tmp_path):
    """The updater runs in the place, in a session of root's `sudo -iu`: the biggest program of a place at its
    ceiling, it was the one stopped, half-way, and nobody was told."""
    slice_, proc = tmp_path / "user-1000.slice", tmp_path / "proc"
    for where, pid, rss in (("session-c12.scope", 40, 600000), ("user@1000.service/app.slice/x.scope", 41, 90000)):
        (slice_ / where).mkdir(parents=True)
        (slice_ / where / "cgroup.procs").write_text("%d\n" % pid)
        (proc / str(pid)).mkdir(parents=True)
        (proc / str(pid) / "oom_score_adj").write_text("0\n")
        (proc / str(pid) / "status").write_text("Name:\tp%d\nRssAnon:\t%d kB\nVmSwap:\t0 kB\n" % (pid, rss))
        (proc / str(pid) / "cgroup").write_text("0::/user.slice/user-1000.slice/%s\n" % where)
    assert agent.victim(str(slice_), str(proc))[:2] == (41, "p41")


@pytest.fixture
def brings(repo, monkeypatch):
    """`to_bring` on the two versions; `ended`: the last update that went to its end (None: never said)."""
    monkeypatch.setattr(upgrade, "REPO", repo.path)

    def files(before, runs, ended=None):
        if ended:
            git(repo.path, "config", upgrade.ENDED, ended)
        else:
            subprocess.run(["git", "-C", str(repo.path), "config", "--unset", upgrade.ENDED])
        return set(upgrade.to_bring(before, repo.new, runs))
    return files


BOTH = {"bridge-rs/main.rs", "browser/Containerfile"}


def test_an_update_after_one_that_stopped_brings_everything_it_left(repo, brings):
    # an ordinary one: what changed; the same version again, all of it here: nothing
    assert brings(repo.old, repo.old_key) == BOTH
    assert brings(repo.new, repo.new_key, repo.new) == set()
    assert brings(repo.new, repo.new_key) == set()
    assert brings(repo.new, None) == set()   # what runs isn't known (macOS): as before
    # stopped on the way: the files are the new ones already, nothing else is
    assert brings(repo.new, repo.old_key, repo.old) == BOTH
    assert brings(repo.new, repo.new_key, repo.old) == BOTH   # (its bridge restarted since, not its browser)
    assert brings(repo.new, repo.old_key) == BOTH             # stopped before 1.3.1, which didn't say it
    # brought last by an older updater, then by a rollback: both are looked at
    assert brings(repo.old, repo.old_key, repo.new) == BOTH
    # its files are gone from the checkout (a light copy): everything
    assert brings(repo.new, repo.new_key, "f" * 40) == BOTH


def test_where_an_update_starts_is_kept_before_it_can_stop(repo, brings):
    brings(repo.old, repo.old_key)
    assert git(repo.path, "config", upgrade.ENDED) == repo.old
    # killed there; the next one starts from the new files, its bridge restarted by a reboot meanwhile
    assert set(upgrade.to_bring(repo.new, repo.new, repo.new_key)) == BOTH


@pytest.fixture
def updating(repo, tmp_path, monkeypatch):
    """`bipagents update --auto` of an install whose files are already the new version's."""
    from bipinstall import conversations, hermes, hermes_auto, migrations, search, shared_hermes, update
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    config = tmp_path / "home" / ".config" / "bipagents" / "bridge.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text('bridge_key = "k"\nport = 8643\n')
    monkeypatch.setenv("BRIDGE_CONFIG", str(config))
    monkeypatch.setenv("BIPAGENTS_BEFORE", repo.new)
    for name in ("BIPAGENTS_PULL_FAILED", "BIPAGENTS_REFUSED"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setattr(upgrade, "REPO", repo.path)
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    monkeypatch.setattr(migrations, "update_lock", lambda *a, **k: contextlib.nullcontext())
    monkeypatch.setattr(migrations, "run_steps", lambda *a, **k: [])
    monkeypatch.setattr(conversations, "activate_if_managed", lambda *a, **k: None)
    monkeypatch.setattr(search, "follow_pinned_searxng_result", lambda *a, **k: {"status": "unchanged"})
    monkeypatch.setattr(shared_hermes, "root", lambda: None)
    monkeypatch.setattr(hermes_auto, "follow", lambda *a: True)
    monkeypatch.setattr(update, "main", lambda argv: 0)
    monkeypatch.setattr(hermes, "Runner", lambda *a, **k: SimpleNamespace(dry=False, log=[], run=lambda *a, **k: None))
    for name, value in (("own_hermes", True), ("runs_bipagents", True), ("pocket_restart", None),
                        ("install_command", None)):
        monkeypatch.setattr(upgrade, name, lambda *a, value=value, **k: value)
    seen = SimpleNamespace(runs=repo.old_key, missed=False, bridge=[])
    monkeypatch.setattr(rustbridge, "running", lambda home: seen.runs, raising=False)
    monkeypatch.setattr(rustbridge, "missed", lambda *a, **k: seen.missed)
    monkeypatch.setattr(rustbridge, "key", lambda repo_=None: repo.new_key)
    monkeypatch.setattr(rustbridge, "keep_in_step", lambda *a, **k: seen.bridge.append("fetched"))
    monkeypatch.setattr(upgrade, "restart_bridge", lambda *a: seen.bridge.append("restarted"))
    return seen


def test_the_same_version_ordered_again_restarts_the_bridge_left_from_before(updating, repo):
    assert upgrade.main(["--auto"]) == 0
    assert updating.bridge == ["fetched", "restarted"]
    updating.runs, updating.bridge[:] = repo.new_key, []
    assert upgrade.main(["--auto"]) == 0
    assert updating.bridge == []   # it runs: a nightly update restarts nothing
    assert git(repo.path, "config", upgrade.ENDED) == repo.new


def test_an_update_whose_bridge_isn_t_out_yet_is_not_ended(updating, repo):
    updating.missed = True
    assert upgrade.main(["--auto"]) == 0
    assert git(repo.path, "config", "--default", "never", upgrade.ENDED) == "never"


def test_a_settings_lock_left_in_the_checkout_doesn_t_stop_the_update(repo):
    """install.sh notes what it took from its origin once the new files are there: under `set -e`, a `config.lock`
    left by a git that was killed ended the update there, each time, before a line of the updater."""
    script = (ROOT / "install.sh").read_text(encoding="utf-8")
    remember = next(line for line in script.splitlines() if line.startswith("remember() {"))
    (repo.path / ".git" / "config.lock").write_text("")
    done = subprocess.run(["bash", "-c", "set -euo pipefail\n%s\nremember\necho went on" % remember],
                          env=dict(os.environ, DIR=str(repo.path)), capture_output=True, text=True)
    assert (done.returncode, done.stdout) == (0, "went on\n")


def test_the_beat_carries_both(agent, monkeypatch, tmp_path):
    home = tmp_path / "h"
    (home / "BipAgents" / ".git").mkdir(parents=True)
    (home / "BipAgents" / ".git" / "HEAD").write_text("4e1bb892789d" + "0" * 28)
    me = pwd.struct_passwd(("bip2", "x", os.getuid(), os.getgid(), "", str(home), "/bin/sh"))

    def getpwnam(name):
        if name != "bip2":
            raise KeyError(name)
        return me
    monkeypatch.setattr(agent.pwd, "getpwnam", getpwnam)
    monkeypatch.setattr(agent, "running", lambda uid, words: True)
    monkeypatch.setattr(agent, "bridges_running", lambda home, uid: {"old"})
    monkeypatch.setattr(agent, "bridge_key", lambda commit: {"4e1bb892789d": "new"}.get(commit))
    agent.note_update(2, "4e1bb892789d" + "0" * 28, 137)
    beat = agent.health()["2"]
    assert (beat["version"], beat["bridge_current"]) == ("4e1bb892789d", False)
    assert beat["update_failed"] == "4e1bb892789d: exit 137 (killed, signal 9)"
    monkeypatch.setattr(agent, "bridge_key", lambda commit: None)
    agent.note_update(2, "", 0)
    assert not {"bridge_current", "update_failed", "update_failed_at"} & set(agent.health()["2"])
