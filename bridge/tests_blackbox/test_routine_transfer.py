"""Transfers must stay off the bridge's clock until Hermes has proved removal."""
import json
import time
from datetime import datetime, timezone

import pytest
from starlette.responses import JSONResponse

from bbkit.common import HERMES_KEY
from bbkit.hermes_jobs import HermesJobs, assert_inert, listed, restart_and_wait_for_scan
from bbkit.servers import wait_until

JOB = {"id": "old_1", "name": "Courrier", "prompt": "Relève le courrier.", "enabled": True,
       "schedule": {"kind": "interval", "minutes": 180}}


@pytest.mark.slow
def test_transferred_deadline_fires_once_without_a_manual_request(bridges, fakes):
    hermes = fakes.hermes
    hermes.rounds, hermes.run_output = 1, "[SILENT]"
    source = HermesJobs([JOB])
    due = None

    def once(seen):
        nonlocal due
        if due is None and seen.path == source.path and seen.method == "GET":
            # Set the deadline relative to discovery, independent of process startup time.
            due = int(seen.at) + 15
            source.rows[0]["schedule"] = {"kind": "once", "run_at": datetime.fromtimestamp(due, timezone.utc).isoformat()}
        return source(seen)

    hermes.override = once
    bridge = bridges.new().start()
    assert wait_until(lambda: listed(bridge), timeout=15), bridge.log_tail()
    assert source.rows == []
    transfer = ("GET", "GET", "DELETE old_1", "GET")
    source.check(hermes, *transfer)
    assert wait_until(lambda: any(r["state"] == "completed" and r["last_status"] == "silent"
                                  for r in listed(bridge)), timeout=50), bridge.log_tail()
    [done] = listed(bridge)
    assert (done["id"], done["state"], done["next_run_at"]) == ("old_1", "completed", None)
    [start] = [r for r in hermes.seen("/v1/runs", "POST") if r.path == "/v1/runs"]
    assert due is not None and start.at >= due
    [turn] = hermes.started.values()
    assert JOB["prompt"] in turn["input"] and "<!--bip:routine" in turn["input"]
    assert done["last_session_id"] == turn["session_id"] and done["last_run_at"]
    source.check(hermes, *transfer, "RUN")
    restart_and_wait_for_scan(bridge)
    assert listed(bridge) == [done]
    source.check(hermes, *transfer, "RUN")
    assert list(hermes.started.values()) == [turn]


@pytest.mark.parametrize("fault,expected", [
    ("changed", ("GET", "GET")),
    ("duplicate", ("GET", "GET")),
    ("delete_failed", ("GET", "GET", "DELETE old_1")),
    ("still_present", ("GET", "GET", "DELETE old_1", "GET")),
    ("malformed", ("GET", "GET", "DELETE old_1", "GET")),
    ("ambiguous", ("GET", "GET", "DELETE old_1", "GET")),
    ("unavailable", ("GET", "GET", "DELETE old_1", "GET")),
])
def test_unconfirmed_hermes_job_waits_for_healthy_inventory(bridges, fakes, fault, expected):
    hermes = fakes.hermes
    source = HermesJobs([JOB])
    changed = dict(JOB, prompt="Autre consigne.")
    injected = []

    def faulty(seen):
        if seen.path == source.path and seen.method == "GET":
            if fault in ("changed", "duplicate") and len(hermes.seen(source.path, "GET")) == 2:
                source.rows[:] = [changed] if fault == "changed" else [JOB, changed]
                injected.append(fault)
            if not source.rows:
                # The DELETE really took effect. None of these replies proves it.
                status, body = {"malformed": (200, {"jobs": [{}]}),
                                "ambiguous": (200, {"jobs": [], "items": [JOB]}),
                                "unavailable": (503, {"jobs": []})}[fault]
                reply = JSONResponse(body, status_code=status)
                injected.append(fault)
                return reply
        if seen.path == source.path + "/old_1" and seen.method == "DELETE":
            if fault in ("still_present", "delete_failed"):
                reply = JSONResponse({"ok": fault == "still_present"},
                                     status_code=200 if fault == "still_present" else 503)
                injected.append(fault)
                return reply
        return source(seen)

    hermes.override = faulty
    bridge = bridges.new().start()
    warning = "Hermes transfer incomplete, check both clocks before retry"
    assert wait_until(lambda: bridge.logged(warning), timeout=15), bridge.log_tail()
    assert injected == [fault]
    remaining = {"changed": [changed], "duplicate": [JOB, changed],
                 "delete_failed": [JOB], "still_present": [JOB]}.get(fault, [])
    assert source.rows == remaining
    assert_inert(bridge, JOB["id"])
    source.check(hermes, *expected)

    def pending():
        book = json.loads((bridge.state_dir / "routines.json").read_text())
        assert "wellness" not in book["migrated"] and not book["routines"]
        [copy] = book["transfers"]
        assert copy["deleting"] is (fault not in ("changed", "duplicate"))
        assert (copy["routine"]["id"], copy["routine"]["prompt"]) == (JOB["id"], JOB["prompt"])
        return copy

    before = pending()
    responses = len(source.listings)
    hermes.override = source  # now a healthy, truthful GET, including an empty list after a real deletion
    restart_and_wait_for_scan(bridge)
    if not remaining:
        assert [row["id"] for row in listed(bridge)] == [JOB["id"]]
        assert not hermes.started
        source.check(hermes, *expected, "GET")
        return
    assert_inert(bridge, JOB["id"])
    source.check(hermes, *expected, "GET")
    assert source.listings[responses:] == [remaining]
    assert source.rows == remaining and pending() == before


@pytest.mark.parametrize("guard", ["coexist", "preexisting", "shared_url", "native"])
def test_no_hermes_job_request_on_a_protected_or_ambiguous_route(bridges, fakes, guard):
    bridge = bridges.new()
    if guard == "coexist":
        bridge.config["hermes"]["coexist_hermes"] = True
    elif guard == "preexisting":
        (bridge.root / "existing-hermes.json").write_text('{"preexisting":true}')
    elif guard == "shared_url":
        bridge.config["agents"]["other"] = {"hermes_url": fakes.hermes.url, "hermes_key": HERMES_KEY}
    else:
        bridge.config["hermes"]["rust_agent"] = True

    # A local, long overdue deadline is skipped after the migration pass. Wait for
    # that observable tick so an unstarted scheduler cannot make a negative test pass.
    local = dict(JOB, id="local", agent="wellness", next_run=time.time() - 3 * 3600)
    bridge.state_dir.mkdir(parents=True, exist_ok=True)
    (bridge.state_dir / "routines.json").write_text(json.dumps({"routines": [local]}))
    source = HermesJobs([JOB])
    fakes.hermes.override = source
    bridge.start()
    assert wait_until(lambda: listed(bridge)[0]["last_status"] == "missed", timeout=15), bridge.log_tail()
    assert [row["id"] for row in listed(bridge)] == ["local"]
    if guard == "shared_url":
        assert listed(bridge, "other") == []
    assert source.rows == [JOB]
    source.check(fakes.hermes)
    assert not [r for r in fakes.hermes.seen() if "/api/jobs" in r.path]


@pytest.mark.parametrize("stage", ["first", "verify"])
@pytest.mark.parametrize("bad", ["missing", "conflict", "broken_row", "error", "partial"])
def test_bad_inventory_neither_completes_nor_claims_and_allows_a_clean_restart(bridges, fakes, stage, bad):
    hermes = fakes.hermes
    source = HermesJobs([JOB])
    # A separate, last profile proves the first sweep finished even on early return.
    witness = HermesJobs([], prefix="/p/zzcheck")
    bridge = bridges.new()
    bridge.config["agents"]["zzcheck"] = {"hermes_url": hermes.url + witness.prefix, "hermes_key": HERMES_KEY}
    injected = []
    position = 1 if stage == "first" else 2

    def inventory(seen):
        if seen.path == source.path and seen.method == "GET" and len(hermes.seen(source.path, "GET")) == position:
            injected.append(bad)
            return JSONResponse({
                "missing": {"error": "inventory not ready"},
                "conflict": {"jobs": [] if stage == "first" else [JOB], "items": [dict(JOB, prompt="Changed")]},
                "broken_row": {"jobs": [JOB, None]},
                "error": {"jobs": [] if stage == "first" else [JOB], "error": "not ready"},
                "partial": {"jobs": [] if stage == "first" else [JOB], "has_more": True},
            }[bad])
        if seen.path == witness.path:
            return witness(seen)
        return source(seen)

    hermes.override = inventory
    bridge.start()
    registry = bridge.state_dir / "routines.json"

    def read():
        return json.loads(registry.read_text()) if registry.exists() else {}

    assert wait_until(lambda: "zzcheck" in read().get("migrated", []), timeout=15), bridge.log_tail()
    witness.check(hermes, "GET")
    assert injected == [bad] and source.rows == [JOB]
    assert_inert(bridge, JOB["id"])
    initial = ("GET",) * position
    source.check(hermes, *initial)
    book = read()
    assert "wellness" not in book["migrated"] and not book["routines"]
    if stage == "first":
        assert not book.get("transfers")
    else:
        [copy] = book["transfers"]
        assert copy["deleting"] is False
        assert (copy["routine"]["id"], copy["routine"]["prompt"]) == (JOB["id"], JOB["prompt"])

    # An unclaimed copy may proceed after validating the exact original again.
    bridge.restart()
    assert wait_until(lambda: "wellness" in read().get("migrated", []), timeout=15), bridge.log_tail()
    witness.check(hermes, "GET")
    source.check(hermes, *initial, "GET", "GET", "DELETE old_1", "GET")
    assert injected == [bad] and source.rows == [] and not hermes.started
    [moved] = listed(bridge)
    assert moved["id"] == JOB["id"]
    book = read()
    assert not book.get("transfers") and book["migrated"].count("wellness") == 1
    [saved] = book["routines"]
    assert (saved["id"], saved["prompt"]) == (JOB["id"], JOB["prompt"])


@pytest.mark.parametrize("reply", ["error", "partial", "wrong_total", "pending", "denied", "contradiction"])
def test_a_misleading_empty_list_never_arms_a_second_clock(bridges, fakes, reply):
    hermes = fakes.hermes
    source = HermesJobs([JOB])
    injected = []
    bad_ack = reply in ("pending", "denied", "contradiction")

    def misleading(seen):
        if seen.path == source.path + "/old_1" and seen.method == "DELETE":
            # The source stays active, even though its gateway accepts the request.
            injected.append("delete")
            if reply == "pending":
                return JSONResponse({"ok": True}, status_code=202)
            if reply == "denied":
                return JSONResponse({"ok": False})
            if reply == "contradiction":
                return JSONResponse({"ok": True, "error": "busy"})
            return JSONResponse({"ok": True})
        if seen.path == source.path and seen.method == "GET" and injected:
            injected.append("empty")
            extra = {"error": {"error": "not ready"}, "partial": {"has_more": True},
                     "wrong_total": {"total": 1}}.get(reply, {})
            return JSONResponse({"jobs": [], **extra})
        return source(seen)

    hermes.override = misleading
    bridge = bridges.new().start()
    warning = "Hermes transfer incomplete, check both clocks before retry"
    assert wait_until(lambda: bridge.logged(warning), timeout=15), bridge.log_tail()
    assert injected == (["delete"] if bad_ack else ["delete", "empty"])
    expected = ("GET", "GET", "DELETE old_1") + (() if bad_ack else ("GET",))
    source.check(hermes, *expected)
    registry = bridge.state_dir / "routines.json"

    def suspended():
        assert source.rows == [JOB]
        assert_inert(bridge, JOB["id"])
        book = json.loads(registry.read_text())
        assert not book["routines"] and "wellness" not in book["migrated"]
        [copy] = book["transfers"]
        assert copy["deleting"] is True and copy["routine"]["id"] == JOB["id"]
        return copy

    before = suspended()
    hermes.override = source
    restart_and_wait_for_scan(bridge)
    source.check(hermes, *expected, "GET")
    assert suspended() == before


@pytest.mark.slow
@pytest.mark.parametrize("fault", ["confirm_unavailable", "delete_reply_lost"])
def test_routine_never_vanishes_from_both_clocks(bridges, fakes, fault):
    hermes = fakes.hermes
    source = HermesJobs([JOB])
    injected = []

    def faulty(seen):
        if injected:
            return source(seen)
        if fault == "confirm_unavailable" and seen.path == source.path and seen.method == "GET" and not source.rows:
            injected.append(fault)
            return JSONResponse({"jobs": []}, status_code=503)
        if fault == "delete_reply_lost" and seen.method == "DELETE" and seen.path == source.path + "/old_1":
            source(seen)
            injected.append(fault)
            return JSONResponse({"error": "gateway restarting"}, status_code=503)
        return source(seen)

    hermes.override = faulty
    bridge = bridges.new().start()
    assert wait_until(lambda: injected, timeout=20), bridge.log_tail()
    assert source.rows == [], "the source job was deleted"
    hermes.override = source
    restart_and_wait_for_scan(bridge)
    assert wait_until(lambda: listed(bridge), timeout=10), bridge.log_tail()
    assert source.rows == []
    assert [r["id"] for r in listed(bridge)] == ["old_1"]
    assert listed(bridge)[0]["next_run_at"]
