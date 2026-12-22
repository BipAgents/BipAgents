"""install.sh's can_go (1.3.1): an install whose conversations the Rust engine wrote never goes to a version that can't
read them, whichever way it is asked: the counter server's order, a branch moved back (publish-public.sh --stable-back),
another channel. One that never switched goes anywhere, as before. What is said is the true reason."""
from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parent))

from test_channels import NEW, World, commit, git  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
MARKER = "bridge-rs/RUST_CONVERSATIONS_VERSION"
CANNOT = "cannot read the conversations already written here by the new engine"


def put(repo, name, text):
    path = repo / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


class Place(World):
    """Its public repository: 1.2.2 (no Rust engine) on stable, then 1.3 (the engine, no marker yet) and 1.3.1 on
    pre-test; the install is on 1.3.1."""

    def __init__(self, tmp):
        super().__init__(tmp)
        self.v122 = self.stable
        git(self.new, "checkout", "-q", "pre-test")
        put(self.new, "bridge-rs/src/threads/activation.rs", "// 1.3\n")
        self.v130 = commit(self.new, "1.3")
        put(self.new, MARKER, "1\n# what it means\n")
        self.v131 = commit(self.new, "1.3.1")
        assert self.install_sh(BIPAGENTS_REPO=NEW, BIPAGENTS_CHANNEL="pre-test").returncode == 0
        assert self.head() == self.v131

    def config(self, text):
        put(self.tmp, ".config/bipagents/bridge.toml", text)

    def journal(self, state):
        put(self.tmp, ".local/state/bipagents/rust-switch.json", json.dumps({"state": state, "at": 1}))

    def ordered(self, version, **env):
        """The counter server's order (seat-agent.py update)."""
        return self.install_sh("update", "--auto", BIPAGENTS_TO=version, **env)


@pytest.fixture
def place(tmp_path):
    return Place(tmp_path)


def test_a_switched_place_refuses_an_order_to_a_version_without_the_rust_engine(place):
    place.config("[hermes]\nrust_agent = true\n")
    done = place.ordered(place.v122)
    assert place.head() == place.v131, "its conversations would show as they were before the switch"
    assert place.v122[:12] in done.stderr and CANNOT in done.stderr
    assert "stays on its current version" in done.stderr
    # 1.3, published before the marker, reads them; so does the next version
    assert place.ordered(place.v130).returncode == 0 and place.head() == place.v130
    # from 1.3 too (it has no marker either): never lower
    place.ordered(place.v122)
    assert place.head() == place.v130
    assert place.ordered(place.v131).returncode == 0 and place.head() == place.v131


@pytest.mark.parametrize("state,refused", [("switching", True), ("rolling_back", True), ("ok", True),
                                           ("rolled_back", False), ("failed", False)])
def test_a_switch_under_way_counts_as_switched_and_one_undone_does_not(place, state, refused):
    place.config("[hermes]\nrust_agent = false\n")
    place.journal(state)
    place.ordered(place.v122)
    assert (place.head() == place.v131) == refused


def test_the_switch_noted_in_the_other_journal_counts_too(place):
    put(place.tmp, ".local/share/bipagents/migrations.json",
        json.dumps({"done": ["a"], "_rust_switch_fallback": {"state": "switching", "at": 2}}, indent=2))
    place.ordered(place.v122)
    assert place.head() == place.v131


def test_a_place_never_switched_goes_back(place):
    place.config("[hermes]\n# rust_agent = true\nrust_agent = false\n")
    done = place.ordered(place.v122)
    assert done.returncode == 0 and place.head() == place.v122, done.stderr
    assert "conversations" not in done.stderr


def test_a_later_format_is_not_read_by_the_version_before(place):
    place.config("[hermes]\nrust_agent = true\n")
    put(place.new, MARKER, "2\n")
    later = commit(place.new, "a later format")
    assert place.ordered(later).returncode == 0 and place.head() == later
    done = place.ordered(place.v131)
    assert place.head() == later and CANNOT in done.stderr


def test_what_could_not_be_checked_is_refused_and_said_so(place):
    place.config("[hermes]\nrust_agent = true\n")
    put(place.new, MARKER, "soon\n")
    odd = commit(place.new, "a marker that says nothing")
    done = place.ordered(odd)
    assert place.head() == place.v131
    assert "could not be checked" in done.stderr and CANNOT not in done.stderr


def switched_back(place):
    """The install follows stable, at 1.3.1; stable then goes back to 1.2.2 (publish-public.sh --stable-back)."""
    git(place.new, "checkout", "-q", "stable")
    git(place.new, "merge", "-q", "--ff-only", "pre-test")
    assert place.install_sh("update", "--channel", "stable").returncode == 0
    assert (place.head(), place.followed()) == (place.v131, "refs/heads/stable")
    git(place.new, "reset", "-q", "--hard", place.v122)


def test_at_home_a_switched_install_stays_when_stable_goes_back_and_its_update_goes_on(place):
    place.config("[hermes]\nrust_agent = true\n")
    switched_back(place)
    done = place.install_sh("update", "--auto")
    assert done.returncode == 0, done.stderr
    assert place.head() == place.v131
    assert "stable" in done.stderr and CANNOT in done.stderr
    assert "goes back with it" not in done.stderr
    assert place.installer_calls()[-1] == "-m bipinstall update --auto"
    # stable goes on with a fixed version: it follows
    git(place.new, "merge", "-q", "--ff-only", "pre-test")
    fixed = commit(place.new, "1.3.2")
    assert place.install_sh("update", "--auto").returncode == 0 and place.head() == fixed


def test_at_home_an_install_never_switched_follows_stable_back(place):
    switched_back(place)
    done = place.install_sh("update", "--auto")
    assert done.returncode == 0 and place.head() == place.v122, done.stderr


def test_another_channel_behind_is_refused_too(place):
    place.config("[hermes]\nrust_agent = true\n")
    done = place.install_sh("update", "--channel", "stable")
    assert place.head() == place.v131
    assert "stable " + CANNOT in done.stderr
    assert place.head() == place.v131 and git(place.dir, "status", "--porcelain") == ""


def test_a_branch_that_went_back_never_takes_a_sealed_vault_to_a_version_without_its_keys(place):
    """The same door for the vault's keys: only the counter server's order was checked before."""
    put(place.new, "bridge-rs/SEALED_KEYS_VERSION", "1\n")
    commit(place.new, "with the vault's sealed keys")
    git(place.new, "checkout", "-q", "stable")
    git(place.new, "merge", "-q", "--ff-only", "pre-test")
    assert place.install_sh("update", "--channel", "stable").returncode == 0
    sealed = place.head()
    put(place.tmp, ".local/share/hermes-bridge/keys.sealed.json", "{}")
    git(place.new, "reset", "-q", "--hard", place.v122)
    done = place.install_sh("update", "--auto")
    assert place.head() == sealed and "sealed" in done.stderr


def test_the_update_says_the_true_reason_not_a_failed_download(monkeypatch, capsys, tmp_path):
    from bipinstall import upgrade
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("BIPAGENTS_PULL_FAILED", "1")
    monkeypatch.setenv("BIPAGENTS_REFUSED", f"0123456789ab {CANNOT}. BipAgents stays on its current version.")
    args = type("Args", (), {"check": False, "auto": True, "all": False})()
    assert upgrade._main_locked(args, None, None, None, None, None, None) == 1
    said = capsys.readouterr().out
    assert CANNOT in said and "could not be downloaded" not in said


def test_the_marker_is_there_and_never_goes_down():
    """Removing or lowering it would let a switched place go back to it, or stop its updates."""
    now = int((ROOT / MARKER).read_text().splitlines()[0])
    assert now >= 1 and MARKER in (ROOT / "install.sh").read_text()
    tags = subprocess.run(["git", "-C", str(ROOT), "tag", "--sort=-creatordate"], capture_output=True, text=True)
    for tag in tags.stdout.split()[:50] if tags.returncode == 0 else []:
        shown = subprocess.run(["git", "-C", str(ROOT), "show", f"{tag}:{MARKER}"], capture_output=True, text=True)
        first = shown.stdout.splitlines()[0].strip() if shown.returncode == 0 and shown.stdout else ""
        if first.isdigit():
            assert now >= int(first), f"lower than {tag}'s"
            return


def test_a_full_copy_stays_too_when_its_branch_goes_back(place):
    """A copy with the whole history sees its branch behind it (`merge-base --is-ancestor`): the other way it moves."""
    place.config("[hermes]\nrust_agent = true\n")
    switched_back(place)
    git(place.new, "reset", "-q", "--hard", "pre-test")
    git(place.dir, "fetch", "-q", "--unshallow", "origin", env=place.env)
    git(place.new, "reset", "-q", "--hard", place.v122)
    done = place.install_sh("update", "--auto")
    assert done.returncode == 0 and place.head() == place.v131, done.stderr
    assert f"stable went back to {place.v122[:12]}, which {CANNOT}" in done.stderr
    assert place.installer_calls()[-1] == "-m bipinstall update --auto"
    place.config("[hermes]\nrust_agent = false\n")
    assert place.install_sh("update", "--auto").returncode == 0 and place.head() == place.v122
