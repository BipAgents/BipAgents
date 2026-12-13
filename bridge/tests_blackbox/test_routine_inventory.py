"""Inject wire bytes before a JSON object can hide duplicate members."""
import json

import pytest
from starlette.responses import JSONResponse, Response

from bbkit.common import HERMES_KEY
from bbkit.hermes_jobs import HermesJobs, assert_inert, listed, restart_and_wait_for_scan
from bbkit.servers import wait_until


JOB = {"id": "live", "prompt": "Check.", "enabled": True, "schedule": {"kind": "interval", "minutes": 180}}


def inventory_reply(fault, position):
    # With last-member-wins decoding, the staged row would match on recheck
    # and the very same live source would seem to be gone on confirmation.
    row = json.dumps(JOB, separators=(",", ":"))
    rows = "[]" if position == 3 else "[" + row + "]"
    if fault == "list":
        # A false empty discovery could even suppress future scans.
        live = "[" + row + "]"
        first, last = ("[]", live) if position == 2 else (live, "[]")
        body = '{"jobs":' + first + ',"jobs":' + last + '}'
    elif fault == "id":
        ids = (r'"id":"live","\u0069d":"other"' if position == 3
               else r'"id":"other","\u0069d":"live"')
        body = "[" + row.replace('"id":"live"', ids) + "]"
    else:
        body = '{"jobs":' + rows + '}'
    status = {"partial": 206, "missing": 404}.get(fault, 200)
    return Response(body, status_code=status, media_type="application/json")


@pytest.mark.parametrize("position", [1, 2, 3])
@pytest.mark.parametrize("fault", ["list", "id", "partial", "missing"])
def test_inventory_proof_at_each_get(bridges, fakes, position, fault):
    hermes = fakes.hermes
    source = HermesJobs([JOB])
    witness = HermesJobs([], prefix="/p/zzinventory")
    bridge = bridges.new()
    bridge.config["agents"]["zzinventory"] = {"hermes_url": hermes.url + witness.prefix, "hermes_key": HERMES_KEY}
    injected = []

    def intercept(seen):
        if seen.path == witness.path:
            return witness(seen)
        if seen.path == source.path and seen.method == "GET" and len(hermes.seen(source.path, "GET")) == position:
            reply = inventory_reply(fault, position)
            injected.append(position)
            return reply
        if seen.path == source.path + "/live" and seen.method == "DELETE":
            # A positive receipt while the source clock is still live.
            return JSONResponse({"ok": True})
        return source(seen)

    hermes.override = intercept
    bridge.start()
    registry = bridge.state_dir / "routines.json"

    def read():
        return json.loads(registry.read_text()) if registry.exists() else {}

    assert wait_until(lambda: "zzinventory" in read().get("migrated", []), timeout=15), bridge.log_tail()
    witness.check(hermes, "GET")
    assert injected == [position] and source.rows == [JOB]
    trace = ("GET",) * position if position < 3 else ("GET", "GET", "DELETE live", "GET")
    source.check(hermes, *trace)
    assert_inert(bridge, "live")
    book = read()
    legacy = position == 1 and fault == "missing"
    assert ("wellness" in book["migrated"]) is legacy
    assert not book["routines"]
    if position == 1:
        assert not book.get("transfers")
    else:
        [copy] = book["transfers"]
        assert copy["routine"]["id"] == "live" and copy["deleting"] is (position == 3)

    hermes.override = source
    if legacy or position == 3:
        # Discovery 404 ends scanning. An uncertain DELETE stays claimed even
        # when a later truthful inventory shows the active source again.
        restart_and_wait_for_scan(bridge)
        source.check(hermes, *trace, *(() if legacy else ("GET",)))
        assert source.rows == [JOB] and read().get("transfers") == book.get("transfers")
        assert ("wellness" in read()["migrated"]) is legacy
        assert_inert(bridge, "live")
    else:
        bridge.restart()
        assert wait_until(lambda: "wellness" in read()["migrated"], timeout=15), bridge.log_tail()
        source.check(hermes, *trace, "GET", "GET", "DELETE live", "GET")
        assert not source.rows and not read().get("transfers")
        assert [r["id"] for r in listed(bridge)] == ["live"]
