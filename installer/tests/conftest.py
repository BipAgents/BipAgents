"""Fixtures shared by the installer's tests."""
import os
import subprocess
import sys
from pathlib import Path

import pytest

from release_signing import Key


_BLOCKED_HOST_SERVICES = frozenset({"launchctl", "systemctl"})


@pytest.fixture(autouse=True)
def _guard_against_real_host_services(monkeypatch):
    """N6 guard: installer tests must NEVER invoke real `launchctl`, `systemctl`, or real network SearXNG
    installs against the developer's Mac/Linux host (even if a test forgets to mock `search`)."""
    real_run = subprocess.run
    real_popen = subprocess.Popen

    def _check_cmd(args):
        if isinstance(args, (list, tuple)) and args:
            exe = os.path.basename(str(args[0]))
            if exe in _BLOCKED_HOST_SERVICES:
                raise RuntimeError(
                    f"N6 test isolation guard blocked real host command: {args!r}. "
                    "Mock `run_cmd`, `hermes.Runner.run`, or `bipinstall.search` in this test."
                )

    def _guarded_run(args, *a, **kw):
        _check_cmd(args)
        return real_run(args, *a, **kw)

    class _GuardedPopen(real_popen):
        def __init__(self, args, *a, **kw):
            _check_cmd(args)
            super().__init__(args, *a, **kw)

    monkeypatch.setattr(subprocess, "run", _guarded_run)
    monkeypatch.setattr(subprocess, "Popen", _GuardedPopen)

    try:
        from bipinstall import search as _search
        real_install = _search._install_direct_release

        def _guarded_install_direct_release(release_dir, pin, exec_cmd, **kw):
            # Allow unit tests that pass their own fake `exec_cmd`; block real subprocess network installs!
            if getattr(exec_cmd, "__name__", "") == "<lambda>" and getattr(exec_cmd, "__module__", "") == _search.__name__:
                raise RuntimeError(
                    "N6 test isolation guard blocked real network SearXNG install in tests. "
                    "Mock `bipinstall.search.ensure_local_search` or pass `direct_installer`/`run_cmd`."
                )
            return real_install(release_dir, pin, exec_cmd, **kw)

        monkeypatch.setattr(_search, "_install_direct_release", _guarded_install_direct_release)
    except Exception:
        pass


@pytest.fixture
def signer(monkeypatch):
    """A throwaway release key pinned in place of BipAgents' own (installer/bipinstall/release_key.py): the fake
    releases a test makes are signed with it, as the release workflows sign the real ones."""
    from bipinstall import release_key
    made = Key()
    monkeypatch.setattr(release_key, "PUBLIC_KEY", made.public)
    return made



# Tests marked `linux` need Linux itself (openat2, /proc/self/fdinfo and mountinfo, mount namespaces, fusectl, GNU
# rsync 3): skipped elsewhere (the release battery's Mac lane), run on the build server by the battery's
# « Installeur (Linux, espaces de montage) » suite (scripts/release-battery/server.sh: `pytest -m linux` under
# `unshare -rm`, Python 3.12).
LINUX_ONLY = ("Linux only (openat2, /proc, mountinfo, mount namespaces): run by the release battery's « Installeur "
              "(Linux, espaces de montage) » suite on the build server")


def pytest_configure(config):
    config.addinivalue_line("markers", "linux: needs Linux itself; skipped elsewhere, run by the battery's Linux "
                                       "installer suite (pytest -m linux, under unshare -rm)")
    config.addinivalue_line("markers", "bridge_build: needs the bridge's release build (skipped without one): run by "
                                       "the battery's Linux installer suite with the one the build server made")


def pytest_collection_modifyitems(config, items):
    if sys.platform.startswith("linux"):
        return
    skip = pytest.mark.skip(reason=LINUX_ONLY)
    for item in items:
        if item.get_closest_marker("linux") is not None:
            item.add_marker(skip)

