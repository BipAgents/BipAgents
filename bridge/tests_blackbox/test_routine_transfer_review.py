"""After a delayed confirmation, arm only future occurrences on the original profile."""
import json

import pytest
from starlette.responses import JSONResponse, Response

from bbkit.common import AUTH, HERMES_KEY
from bbkit.hermes_jobs import HermesJobs, assert_inert, listed, restart_and_wait_for_scan
from bbkit.servers import wait_until


JOB = {"id": "hidden_17", "name": "Courrier", "prompt": "private instructions",
       "origin_session_id": "private session", "repeat": {"times": 2, "completed": 1},
       "schedule": {"kind": "interval", "minutes": 180}}
TRACE = ("GET", "GET", "DELETE hidden_17", "GET")
OBSERVED = "Hermes transfer still suspended after inventory"


def registry(bridge):
    return json.loads((bridge.state_dir / "routines.json").read_text())


def notices(bridge, **params):
    response = bridge.get("/v1/autonomous", headers=AUTH, params=params)
    assert response.status_code == 200, response.text
    return [i for i in response.json()["items"] if i["kind"] == "transfer"]


def pending(bridge, stage, named=True):
    assert_inert(bridge, JOB["id"])
    book = registry(bridge)
    assert "wellness" not in book["migrated"] and not book["routines"] and not book.get("attempts")
    [copy] = book["transfers"]
    assert copy["routine"]["repeat"] == 1 and copy["routine"]["prompt"] == JOB["prompt"]
    assert copy["deleting"] is (stage != "prepared")
    assert copy.get("acknowledged", False) is (stage == "unconfirmed")
    [row] = notices(bridge, agent="wellness")
    assert notices(bridge) == [row] and not notices(bridge, plan="no-such-plan")
    assert row["agent"] == "wellness" and row["group"] == "schedule" and row["state"] == "paused"
    assert row["raw_state"] == stage and row["actions"] == [] and row["main_action"] == "open"
    assert row["ref"] == "" and row["next_run"] is None and row["last_run"] is None
    assert row["title"] and (JOB["name"] in row["title"]) is named
    assert "Hermes" in row["when"]["shown"] and row["when"]["shown"] == row["detail"]["description"]
    for private in (JOB["id"], JOB["prompt"], JOB["origin_session_id"], copy["source"], copy["scope"], HERMES_KEY):
        assert private not in json.dumps(row)
    return copy


def interrupted(bridges, hermes, stage):
    source = HermesJobs([JOB])

    def fail(seen):
        if seen.path == source.path and seen.method == "GET":
            position = len(hermes.seen(source.path, "GET"))
            if position == (2 if stage == "prepared" else 3):
                return JSONResponse({"jobs": []}, status_code=503)
        if seen.method == "DELETE" and seen.path == source.path + "/" + JOB["id"] and stage == "uncertain":
            # The deletion was applied, but no positive receipt reached the bridge.
            assert source(seen).status_code == 200
            return JSONResponse({"ok": True}, status_code=503)
        return source(seen)

    hermes.override = fail
    bridge = bridges.new().start()
    warning = "Hermes transfer incomplete, check both clocks before retry"
    assert wait_until(lambda: bridge.logged(warning), timeout=15), bridge.log_tail()
    assert source.rows == ([JOB] if stage == "prepared" else [])
    copy = pending(bridge, stage)
    hermes.override = source
    return bridge, source, copy


@pytest.mark.parametrize("reply", ["absent", "unchanged", "changed", "partial", "duplicate", "missing", "ambiguous"])
def test_only_complete_absence_can_settle_a_delayed_transfer(bridges, fakes, reply):
    hermes = fakes.hermes
    bridge, source, before = interrupted(bridges, hermes, "unconfirmed")
    source.check(hermes, *TRACE)
    if reply in ("unchanged", "changed"):
        source.rows[:] = [JOB if reply == "unchanged" else dict(JOB, prompt="New owner")]
    bad = {"partial": (200, '{"jobs":[],"has_more":true}'), "duplicate": (200, '{"jobs":[],"jobs":[]}'),
           "missing": (404, '{"jobs":[]}'), "ambiguous": (200, '{"jobs":[],"items":[]}')}

    def later(seen):
        if seen.path == source.path and seen.method == "GET" and reply in bad:
            code, raw = bad[reply]
            return Response(raw, status_code=code, media_type="application/json")
        return source(seen)

    hermes.override = later
    restart_and_wait_for_scan(bridge)
    assert not notices(bridge, agent="zzcheck")
    if reply == "absent":
        assert not notices(bridge) and not hermes.started
        [saved] = registry(bridge)["routines"]
        assert saved["next_run"] > before["routine"]["next_run"] and saved["repeat"] == 1
        source.check(hermes, *TRACE, "GET")
        return
    assert pending(bridge, "unconfirmed") == before
    assert [r["status"] for r in bridge.logged(OBSERVED)] == ([] if reply in bad else [reply])
    source.check(hermes, *TRACE, "GET")


def test_lost_receipt_never_causes_another_delete(bridges, fakes):
    bridge, source, before = interrupted(bridges, fakes.hermes, "uncertain")
    restart_and_wait_for_scan(bridge)
    assert not notices(bridge) and not fakes.hermes.started
    [saved] = registry(bridge)["routines"]
    assert saved["next_run"] > before["routine"]["next_run"] and saved["repeat"] == 1
    assert "wellness" in registry(bridge)["migrated"]
    source.check(fakes.hermes, *TRACE[:-1], "GET")


def test_unclaimed_copy_requires_original_profile_and_fresh_check(bridges, fakes):
    bridge, source, before = interrupted(bridges, fakes.hermes, "prepared")
    owner = bridge.config["agents"]["Wellness"]
    owner["hermes_home"] = str(bridge.root / "other")
    restart_and_wait_for_scan(bridge)
    assert pending(bridge, "prepared", named=False) == before
    source.check(fakes.hermes, "GET", "GET", "GET")
    del owner["hermes_home"]
    bridge.restart()
    assert wait_until(lambda: "wellness" in registry(bridge)["migrated"], timeout=15), bridge.log_tail()
    assert not notices(bridge) and not registry(bridge).get("transfers")
    assert [r["id"] for r in listed(bridge)] == [JOB["id"]]
    assert not source.rows and not fakes.hermes.started
    source.check(fakes.hermes, "GET", "GET", "GET", *TRACE)


def test_native_switch_cannot_finish_an_unresolved_scan(bridges, fakes):
    hermes = fakes.hermes
    source = HermesJobs([dict(JOB, script="unsupported.py")])
    bridge = bridges.new()
    hermes.override = source
    bridge.start()
    assert wait_until(lambda: bridge.logged("Hermes job left at source"), timeout=15), bridge.log_tail()
    assert_inert(bridge, JOB["id"])
    bridge.env_extra["BIPAGENTS_RUST_AGENT"] = "wellness"
    witness = HermesJobs([], prefix="/p/zzcheck")
    hermes.override = lambda seen: witness(seen) if seen.path == witness.path else source(seen)
    restart_and_wait_for_scan(bridge)
    witness.check(hermes, "GET")
    assert_inert(bridge, JOB["id"])
    assert "zzcheck" in registry(bridge)["migrated"] and "wellness" not in registry(bridge)["migrated"]
    assert source.rows == [dict(JOB, script="unsupported.py")]
    source.check(hermes, "GET")
    del bridge.env_extra["BIPAGENTS_RUST_AGENT"]
    source.rows[:] = [JOB]
    bridge.restart()
    assert wait_until(lambda: "wellness" in registry(bridge)["migrated"], timeout=15), bridge.log_tail()
    assert [row["id"] for row in listed(bridge)] == [JOB["id"]]
    assert not source.rows and not hermes.started
    source.check(hermes, "GET", *TRACE)


@pytest.mark.parametrize("change", ["native", "other_profile", "legacy"])
def test_claim_survives_without_disclosing_the_former_name(bridges, fakes, change):
    hermes = fakes.hermes
    bridge, source, before = interrupted(bridges, hermes, "unconfirmed")
    bridge.stop()
    if change == "native":
        bridge.env_extra["BIPAGENTS_RUST_AGENT"] = "wellness"
    elif change == "other_profile":
        bridge.config["agents"]["Wellness"]["hermes_home"] = str(bridge.root / "replacement")
    else:
        book = registry(bridge)
        [before] = book["transfers"]
        del before["scope"], before["acknowledged"]
        (bridge.state_dir / "routines.json").write_text(json.dumps(book))
    restart_and_wait_for_scan(bridge)
    assert_inert(bridge, JOB["id"])
    [row] = notices(bridge, agent="wellness")
    assert row["actions"] == [] and row["ref"] == "" and row["state"] == "paused"
    assert row["raw_state"] == ("uncertain" if change == "legacy" else "unconfirmed")
    assert all(value not in json.dumps(row) for value in (JOB["name"], JOB["id"], JOB["prompt"], before["source"]))
    after = registry(bridge)
    assert "wellness" not in after["migrated"] and not after["routines"]
    [copy] = after["transfers"]
    assert copy.get("acknowledged", False) is (change != "legacy")
    assert copy == before
    assert [r["status"] for r in bridge.logged(OBSERVED)] == ([] if change == "native" else ["unverified"])
    source.check(hermes, *TRACE, *(() if change == "native" else ("GET",)))
