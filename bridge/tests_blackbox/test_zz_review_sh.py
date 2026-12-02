"""Independent review of shares-holder 4045c2b6d (2/12): red tests for the blockers.

Copy into bridge/tests_blackbox/ and run with the black box (BRIDGE_CMD = the branch's bridge):

    BRIDGE_CMD="<bipbridge> serve" BASE_BRIDGE_CMD="<bipbridge of 0e04d4ee0> serve" \
        python -m pytest tests_blackbox/test_zz_review_sh.py -q -p no:cacheprovider

R0 is the control (green on 4045c2b6d: the harness sees a sandbox container removed after a change of reads).
R1 and R2 are red on 4045c2b6d.

Why the sandbox container matters: Hermes 0.23.1 (tools/environments/docker.py `_reuse_environment_fingerprint`)
keys the reuse of a profile's container on its image and its mount arguments (`docker_volumes` and its own mounts),
never on `docker_extra_args`. So `--volumes-from=<holder>` added or removed, or a holder made again, never makes a
new container: the old one, with the mounts it was created with, keeps serving every command until something
removes it (real podman, review log podman-check.log: a running or restarted sandbox still reads a source after its
holder was replaced or removed).
"""
import os
import shlex
import time

from bbkit.common import AUTH
from bbkit.servers import wait_until
from conftest import wait_registered
from test_sandbox import holder_of, isolated, started, terminal

PS_VIE = ["ps", "-a", "-q", "--filter", "label=hermes-agent=1", "--filter", "label=hermes-profile=vie"]


def removed(bridge, container):
    return any(a[:2] == ["rm", "-f"] and container in a[2:] for a in bridge.commands.of("podman"))


def test_r0_control_a_revoked_read_removes_the_old_sandbox_once_calm(bridges, fakes):
    """Control: Wellness set apart, Vie's holder made again without it, and Vie's sandbox container (made with the
    old holder: it still reads /lecture/wellness) removed once Vie does nothing (the minute's round)."""
    bridge, hub, _ = isolated(bridges, fakes)
    bridge.commands.rule("podman", PS_VIE, stdout="c0ffee\n")
    started(bridge, hub, ["vie", "wellness"])
    assert wait_until(lambda: holder_of(bridge, "vie") == ["bipagents-share-wellness:/lecture/wellness:ro"], timeout=15)
    put = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "wellness", "on": True})
    assert put.status_code == 200, put.text
    assert wait_until(lambda: holder_of(bridge, "vie") == [], timeout=15)
    assert wait_until(lambda: removed(bridge, "c0ffee"), timeout=80), bridge.commands.of("podman")[-20:]


def test_r1_a_revoked_read_stays_readable_when_the_holder_cannot_be_made_again(bridges, fakes):
    """R1 (security): Wellness set apart while podman refuses to make Vie's holder again (any `podman create`
    failure: a lock timeout, a full disk). `hold` drops `--volumes-from` from Vie's profile but never schedules its
    sandbox container's removal (`refresh_soon` is only called when the holder WAS made). Hermes keeps reusing that
    container (extra args are not in its reuse fingerprint), created with the old holder: Vie keeps reading
    Wellness's folder after it was set apart, with no end (nothing retries: `heal_holders` remakes from the state,
    `holder_ready` returns once the profile no longer names a holder). Expected: the old container goes once Vie
    is calm, as when the holder is made (R0)."""
    bridge, hub, _ = isolated(bridges, fakes)
    bridge.commands.rule("podman", PS_VIE, stdout="c0ffee\n")
    started(bridge, hub, ["vie", "wellness"])
    assert wait_until(lambda: holder_of(bridge, "vie") == ["bipagents-share-wellness:/lecture/wellness:ro"], timeout=15)
    assert wait_until(lambda: any(a.startswith("--volumes-from=bipagents-lecture-")
                                  for a in terminal(hub, "vie").get("docker_extra_args", [])), timeout=15)
    # from now on podman can't make a holder
    bridge.commands.rule("podman", ["create", "--replace"], exit=125, stderr="Error: timed out waiting for lock")
    put = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "wellness", "on": True})
    assert put.status_code == 200, put.text
    assert wait_until(lambda: not any(a.startswith("--volumes-from=")
                                      for a in terminal(hub, "vie").get("docker_extra_args", [])), timeout=15)
    # the container that still mounts /lecture/wellness must go (red: it never does)
    assert wait_until(lambda: removed(bridge, "c0ffee"), timeout=80), \
        "Vie's sandbox container, made with Wellness's folder, was never removed: the revoked read stays"


def test_r2_a_rollback_to_the_bridge_before_keeps_no_holder_argument(bridges, fakes):
    """R2 (rollback 1.2.1 -> 1.2): the bridge before (0e04d4ee0, `BASE_BRIDGE_CMD`) takes `--volumes-from=
    bipagents-lecture-…` for an argument of the person's and keeps it, beside the /lecture mounts it lists again.
    Real podman (podman-rollback.log): a read the old bridge revokes later stays readable through the holder (it never
    remakes it), and once the holder is gone (a podman reset; or the old bridge deleting a source agent: `podman
    volume rm -f` removes every container using the volume, holders included) every new sandbox of that agent fails
    (`no such container` for volumes-from) and nothing makes it again. Expected: after a start of the bridge before,
    no profile names a holder."""
    base = os.environ.get("BASE_BRIDGE_CMD", "").strip()
    if not base:
        import pytest
        pytest.skip("BASE_BRIDGE_CMD: the bridge before shares-holder (0e04d4ee0), for the rollback")
    bridge, hub, _ = isolated(bridges, fakes)
    started(bridge, hub, ["vie", "wellness"])
    assert wait_until(lambda: any(a.startswith("--volumes-from=bipagents-lecture-")
                                  for a in terminal(hub, "vie").get("docker_extra_args", [])), timeout=15)
    bridge.stop()
    bridge.command = shlex.split(base)
    bridge.start()
    wait_registered(bridge, ["vie", "wellness"])
    # the bridge before mounts what Vie reads in its profile again
    assert wait_until(lambda: "bipagents-share-wellness:/lecture/wellness:ro" in terminal(hub, "vie")["docker_volumes"],
                      timeout=15), terminal(hub, "vie")
    time.sleep(2)
    left = [a for a in terminal(hub, "vie").get("docker_extra_args", []) if a.startswith("--volumes-from=")]
    assert left == [], f"the bridge before keeps the holder argument: {left}"
