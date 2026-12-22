"""A git killed in an install's folder (memory, the machine cut) leaves its lock, and every update after it failed there
for ever (review of 22/12: 24 out of 24). install.sh removes such a lock once it is over an hour old and no git of the
account runs; never one that may be in use. A checkout killed half-way also leaves files of the next version in place,
which git then takes for changes made by hand: they go back, a real change by hand never does."""
import os
import random
import signal
import subprocess
import time

import pytest

from test_channels import NEW, World, commit, git

LOCKS = ("shallow.lock", "index.lock", "HEAD.lock", "config.lock", "refs/heads/main.lock")


class Place(World):
    """An install on 0.1; the version after, 1500 files changed and 1500 new ones, is ordered to it."""

    def __init__(self, tmp):
        super().__init__(tmp)
        git(self.new, "config", "uploadpack.allowAnySHA1InWant", "true")
        (self.new / "same").write_text("the same in both versions")
        self.files(1500)
        self.stable = commit(self.new, "0.1 with its files")
        self.files(3000)
        self.next = commit(self.new, "0.2")
        self.gits(1)   # (other tests' git, on the same account)
        assert self.install_sh(BIPAGENTS_REPO=NEW, BIPAGENTS_TO=self.stable).returncode == 0
        assert self.head() == self.stable

    def files(self, count):
        for n in range(count):
            (self.new / ("f%d" % n)).write_text(str(random.random()) * 100)

    def fetched(self):
        git(self.dir, "fetch", "--depth", "1", "-q", "origin", self.next, env=self.env)

    def written(self, name, size=None):
        """What a checkout killed there leaves of the next version's `name`: all of it, or its first `size` bytes."""
        (self.dir / name).write_bytes((self.new / name).read_bytes()[:size])

    def gits(self, code):
        """What pgrep answers: 0, a git of the account runs; 1, none; 127, no pgrep here."""
        said = self.tmp / "bin" / "pgrep"
        said.write_text("#!/bin/sh\nexit %d\n" % code)
        said.chmod(0o755)

    def lock(self, name, age):
        path = self.dir / ".git" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch()
        self.aged(age)
        return path

    def aged(self, age):
        for path in (self.dir / ".git").rglob("*.lock"):
            os.utime(path, (time.time() - age,) * 2)

    def ordered(self):
        return self.install_sh("update", "--auto", BIPAGENTS_TO=self.next)

    def killed(self, *args, after=None):
        """git `args` in the install's folder, killed while it holds a lock (once the file `after` is there); False: it
        ended before."""
        run = subprocess.Popen(["git", "-C", str(self.dir), *args], env=self.env, start_new_session=True,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        while run.poll() is None:
            if (self.dir / after).exists() if after else (self.dir / ".git/shallow.lock").exists():
                os.killpg(run.pid, signal.SIGKILL)
                break
        run.wait()
        return any((self.dir / ".git").rglob("*.lock"))


@pytest.fixture
def place(tmp_path):
    return Place(tmp_path)


@pytest.mark.parametrize("what", ["fetch", "checkout"])
def test_the_update_after_a_git_really_killed_goes_through_an_hour_later(place, what):
    for _ in range(20):
        if what == "fetch":
            killed = place.killed("fetch", "--depth", "1", "-q", "origin", place.next)
        else:
            place.fetched()
            killed = place.killed("checkout", "-q", "-B", "main", "FETCH_HEAD", after="f1600")
        if killed:
            break
        git(place.dir, "checkout", "-qf", "-B", "main", place.stable, env=place.env)
    else:
        pytest.fail("git never killed in time")
    place.ordered()
    assert place.head() == place.stable, "too recent: a git may still have it"
    place.aged(3700)
    done = place.ordered()
    assert (done.returncode, place.head()) == (0, place.next), done.stderr
    assert not list((place.dir / ".git").rglob("*.lock"))
    assert not git(place.dir, "status", "--porcelain", env=place.env)


@pytest.mark.parametrize("size", [None, 700, 0])
def test_a_half_written_version_is_taken_up_again(place, size):
    """Files of the next version already there, whole or cut: one it changes (f1), one it adds (f2000)."""
    place.fetched()
    place.written("f0")
    place.written("f1", size)
    place.written("f2000", size)
    place.lock("index.lock", 3700)
    done = place.ordered()
    assert (done.returncode, place.head()) == (0, place.next), done.stderr
    assert (place.dir / "f1").read_text() == (place.new / "f1").read_text()
    assert (place.dir / "f2000").read_text() == (place.new / "f2000").read_text()


def test_what_was_written_by_hand_is_never_put_back(place):
    place.fetched()
    place.written("f0")
    for name in ("f1", "f2000", "mine"):
        (place.dir / name).write_text("by hand")
    place.lock("index.lock", 3700)
    place.ordered()
    assert place.head() == place.stable
    assert [(place.dir / name).read_text() for name in ("f1", "f2000", "mine")] == ["by hand"] * 3
    assert "f0" not in git(place.dir, "status", "--porcelain", env=place.env).split()


def test_a_file_the_next_version_leaves_alone_keeps_what_was_cut_from_it_by_hand(place):
    """Its start only, as a checkout killed there would leave, but that checkout had no reason to write it."""
    place.fetched()
    cut = (place.dir / "same").read_bytes()[:10]
    (place.dir / "same").write_bytes(cut)
    place.lock("index.lock", 3700)
    place.ordered()
    assert (place.head(), (place.dir / "same").read_bytes()) == (place.next, cut)


@pytest.mark.parametrize("name", LOCKS)
def test_each_lock_an_hour_old_goes_and_is_told(place, name):
    lock = place.lock(name, 3700)
    done = place.ordered()
    assert (done.returncode, place.head()) == (0, place.next), done.stderr
    assert not lock.exists() and name in done.stderr


@pytest.mark.parametrize("age, gits", [(3000, 1), (90000, 0), (90000, 127), (90000, 2)])
def test_a_lock_that_may_be_in_use_stays(place, age, gits):
    """Under an hour old, a git of the account running, or pgrep unable to say."""
    lock = place.lock("index.lock", age)
    place.gits(gits)
    place.ordered()
    assert lock.exists() and place.head() == place.stable


def test_the_real_pgrep_sees_a_git_that_runs(place):
    (place.tmp / "bin" / "pgrep").unlink()
    lock = place.lock("index.lock", 90000)
    with subprocess.Popen(["git", "-C", str(place.dir), "cat-file", "--batch"], stdin=subprocess.PIPE) as waiting:
        place.ordered()
        waiting.stdin.close()
    assert lock.exists() and place.head() == place.stable
