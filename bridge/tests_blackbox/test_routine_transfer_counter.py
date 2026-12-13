"""Only a transferable Hermes clock may enter preparation or lose its source."""
import json

import pytest

from bbkit.common import HERMES_KEY
from bbkit.hermes_jobs import HermesJobs, assert_inert, listed, restart_and_wait_for_scan
from bbkit.servers import wait_until


JOB = {"id": "budget", "prompt": "Fais le point.", "enabled": True, "state": "scheduled",
       "schedule": {"kind": "interval", "minutes": 180}}
FUTURE = {"kind": "once", "run_at": "2099-01-01T12:00:00+00:00"}
PAST = {"kind": "once", "run_at": "2000-01-01T12:00:00+00:00"}


def start_scan(bridges, hermes, source):
    # The last agent's durable marker proves wellness has finished its pass.
    witness = HermesJobs([], prefix="/p/zzcheck")
    bridge = bridges.new()
    bridge.config["agents"]["zzcheck"] = {"hermes_url": hermes.url + witness.prefix, "hermes_key": HERMES_KEY}
    hermes.override = lambda seen: witness(seen) if seen.path == witness.path else source(seen)
    bridge.start()
    registry = bridge.state_dir / "routines.json"

    def read():
        return json.loads(registry.read_text()) if registry.exists() else {}

    assert wait_until(lambda: "zzcheck" in read().get("migrated", []), timeout=15), bridge.log_tail()
    witness.check(hermes, "GET")
    return bridge, read


@pytest.mark.parametrize("changes", [
    {"repeat": {"times": 2, "completed": 2}},
    {"schedule": FUTURE, "repeat": {"times": 1, "completed": 1}},
    {"repeat": {"times": 1, "completed": 2}},
    {"repeat": {"times": "2", "completed": 0}},
    {"repeat": {"times": 3, "completed": None}},
    {"repeat": {"times": 4294967296, "completed": 0}},
    {"repeat": {"completed": 1}},
    {"repeat": 3},
    {"enabled": "true"},
    {"next_run_at": None},
    {"script": "report.py"},
    {"prompt": "   "},
    {"schedule": {"kind": "interval"}},
    {"schedule": PAST},
])
def test_unusable_job_is_rediscovered_after_source_repair(bridges, fakes, changes):
    hermes = fakes.hermes
    original = dict(JOB, **changes)
    source = HermesJobs([original])
    bridge, read = start_scan(bridges, hermes, source)
    assert source.rows == [original] and source.listings == [[original]]
    assert_inert(bridge, JOB["id"])
    source.check(hermes, "GET")
    first = read()
    assert "wellness" not in first["migrated"] and not first["routines"] and not first.get("transfers")

    fixed = dict(JOB, repeat={"times": 5, "completed": 3})
    source.rows[:] = [fixed]
    bridge.restart()
    assert wait_until(lambda: "wellness" in read()["migrated"], timeout=15), bridge.log_tail()
    source.check(hermes, "GET", "GET", "GET", "DELETE budget", "GET")
    assert source.listings == [[original], [fixed], [fixed], []] and not source.rows
    [moved] = listed(bridge)
    assert (moved["id"], moved["repeat"], moved["state"]) == ("budget", 2, "scheduled")
    assert moved["next_run_at"] and not read().get("transfers") and not hermes.started


def test_blocked_job_does_not_hide_siblings_or_rearm_an_archive(bridges, fakes):
    hermes = fakes.hermes
    spent = dict(JOB, repeat={"times": 1, "completed": 1})
    archive = dict(spent, id="archive", schedule=PAST, enabled=False, state="completed", next_run_at=None)
    paused = dict(JOB, id="paused", enabled=False, state="paused", next_run_at=None,
                  repeat={"times": 4, "completed": 3})
    a = dict(JOB, id="a", schedule=FUTURE)
    b = dict(JOB, id="b", schedule=FUTURE, repeat={"times": 1, "completed": 0})
    source = HermesJobs([spent, archive, paused, a, b])
    bridge, read = start_scan(bridges, hermes, source)
    trace = ("GET", "GET", "DELETE paused", "GET", "GET", "DELETE a", "GET", "GET", "DELETE b", "GET")
    source.check(hermes, *trace)
    assert source.rows == [spent, archive] and "wellness" not in read()["migrated"]
    assert not read().get("transfers")
    rows = {r["id"]: r for r in listed(bridge)}
    assert set(rows) == {"paused", "a", "b"}
    assert (rows["paused"]["state"], rows["paused"]["repeat"], rows["paused"]["next_run_at"]) == ("paused", 1, None)
    assert rows["a"]["next_run_at"] and rows["a"]["next_run_at"] == rows["b"]["next_run_at"]

    # Hermes has now retired the previously active job. Neither archive
    # should be deleted or grant a resume action, and discovery may finish.
    retired = dict(spent, enabled=False, state="completed", next_run_at=None)
    source.rows[:] = [retired, archive]
    bridge.restart()
    assert wait_until(lambda: "wellness" in read()["migrated"], timeout=15), bridge.log_tail()
    source.check(hermes, *trace, "GET")
    assert source.rows == [retired, archive] and not hermes.started
    assert {r["id"]: r for r in listed(bridge)} == rows
    assert len(read()["routines"]) == 3 and not read().get("transfers")


def test_budget_spent_between_discovery_and_recheck_keeps_the_staged_copy_inert(bridges, fakes):
    hermes = fakes.hermes
    offered = dict(JOB, schedule=FUTURE, repeat={"times": 1, "completed": 0})
    claimed = dict(offered, repeat={"times": 1, "completed": 1})
    source = HermesJobs([offered])

    def claim_on_recheck(seen):
        if seen.path == source.path and seen.method == "GET" and len(source.listings) == 1:
            source.rows[:] = [claimed]
        return source(seen)

    hermes.override = claim_on_recheck
    bridge = bridges.new().start()
    warning = "Hermes transfer incomplete, check both clocks before retry"
    assert wait_until(lambda: bridge.logged(warning), timeout=15), bridge.log_tail()
    registry = bridge.state_dir / "routines.json"
    before = json.loads(registry.read_text())
    [copy] = before["transfers"]
    assert copy["deleting"] is False and copy["routine"]["repeat"] == 1
    assert "wellness" not in before["migrated"] and not before["routines"]
    assert_inert(bridge, JOB["id"])
    hermes.override = source
    restart_and_wait_for_scan(bridge)
    source.check(hermes, "GET", "GET", "GET")
    assert source.listings == [[offered], [claimed], [claimed]] and source.rows == [claimed]
    after = json.loads(registry.read_text())
    assert after["transfers"] == [copy] and "wellness" not in after["migrated"]
    assert_inert(bridge, JOB["id"])
