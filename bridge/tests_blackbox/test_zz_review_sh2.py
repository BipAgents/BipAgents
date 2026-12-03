"""Short re-review of shares-holder 99424d165 (2/12): R1 closed for real? Copy into bridge/tests_blackbox/ beside
test_zz_review_sh.py (the branch carries it) and run with BRIDGE_CMD = the branch's bridge.

R3: podman down for a while (holders can't be made, `podman ps` fails), a read revoked meanwhile, podman back: the
old sandbox container (made with the revoked read) must still go.
R4: only the `podman ps` that lists the agent's sandbox fails once, right after a revoke whose holder WAS made: the
mark « sandbox to redo » must survive that failure (refresh_one drops it when `ps` fails: `unwrap_or_default`).
"""
from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_sandbox import holder_of, isolated, started, terminal

PS_VIE = ["ps", "-a", "-q", "--filter", "label=hermes-agent=1", "--filter", "label=hermes-profile=vie"]


def removed(bridge, container):
    return any(a[:2] == ["rm", "-f"] and container in a[2:] for a in bridge.commands.of("podman"))


def test_r3_podman_down_for_a_while_then_back_the_old_sandbox_still_goes(bridges, fakes):
    bridge, hub, _ = isolated(bridges, fakes)
    started(bridge, hub, ["vie", "wellness"])
    assert wait_until(lambda: holder_of(bridge, "vie") == ["bipagents-share-wellness:/lecture/wellness:ro"], timeout=15)
    # podman down: no holder made, no listing, for the first calls (two minute rounds at least), then back
    bridge.commands.rule("podman", ["create", "--replace"], exit=125, stderr="Error: podman down", times=6)
    bridge.commands.rule("podman", PS_VIE, exit=125, stderr="Error: podman down", times=2)
    bridge.commands.rule("podman", ["ps", "-a", "--filter"], exit=125, stderr="Error: podman down", times=1)
    bridge.commands.rule("podman", PS_VIE, stdout="c0ffee\n")
    put = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "wellness", "on": True})
    assert put.status_code == 200, put.text
    # podman back: Vie's holder made as the rules want it, its argument back, its old sandbox removed
    # (holder_of counts a failed create too: wait on the removal itself, podman is back after ~3 rounds)
    assert wait_until(lambda: removed(bridge, "c0ffee"), timeout=420), bridge.commands.of("podman")[-20:]
    assert holder_of(bridge, "vie") == []
    assert wait_until(lambda: any(a.startswith("--volumes-from=bipagents-lecture-")
                                  for a in terminal(hub, "vie").get("docker_extra_args", [])), timeout=90)


def test_r4_a_failed_listing_never_drops_the_sandbox_to_redo(bridges, fakes):
    bridge, hub, _ = isolated(bridges, fakes)
    started(bridge, hub, ["vie", "wellness"])
    assert wait_until(lambda: holder_of(bridge, "vie") == ["bipagents-share-wellness:/lecture/wellness:ro"], timeout=15)
    bridge.commands.rule("podman", PS_VIE, exit=125, stderr="Error: timed out waiting for lock", times=1)
    bridge.commands.rule("podman", PS_VIE, stdout="c0ffee\n")
    put = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "wellness", "on": True})
    assert put.status_code == 200, put.text
    assert wait_until(lambda: holder_of(bridge, "vie") == [], timeout=15)
    # the first listing fails; the next round must list again and remove it
    assert wait_until(lambda: removed(bridge, "c0ffee"), timeout=150), \
        "the old sandbox (it mounts the revoked read) was forgotten after one failed `podman ps`"
