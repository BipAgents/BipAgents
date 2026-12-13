"""A compatibility routine start in the pilot: the deadline is claimed first, then the gateway answers the start.

An explicit refusal before any run exists must leave a sign. A start the gateway may have taken is never sent again.
The fake gateway's own ledger of runs says which of the two happened, never the HTTP status alone."""
from contextlib import closing
import json
import struct
import time

import pytest
from starlette.responses import JSONResponse

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_notifications_journal import journal
from test_triggers import with_main

MARK = "Bilan 4471."
PERIOD = 7200
# Answers given before a run exists, as the bridge reads them: NotRun::Gone, then NotRun::Refused.
REFUSALS = {
    "gone": (410, {"error": {"message": "Session is gone", "code": "gone"}}),
    "deleted": (409, {"error": {"message": "Session not found", "code": "not_found"}}),
}


def prepare(bridges, fakes, answer):
    """A due compatibility routine of a Hermes agent. `answer(seen, n)` is the gateway's reply to its nth start
    request, None for the fake's ordinary one. Each start request is recorded with the routine as saved by then."""
    with_main(fakes)
    posts, claims = [], []
    b = bridges.new()
    b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
    b.start()
    made = b.post("/v1/agents/wellness/routines", headers=AUTH,
                  json={"name": "Bilan", "schedule": "every 2h", "prompt": MARK})
    assert made.status_code == 200, made.text
    rid = made.json()["job"]["id"]
    quiet = len(journal(b))  # not due yet: whatever the journal holds now is not about this occurrence
    b.stop()
    path = b.state_dir / "routines.json"
    data = json.loads(path.read_text())
    row = next(r for r in data["routines"] if r["id"] == rid)
    first = int(time.time()) - 300
    row.update(next_run=first, repeat=3, approx=False, last_status="previous", last_run=first - PERIOD)
    path.write_text(json.dumps(data))

    def current():
        book = json.loads(path.read_text())
        return next(r for r in book["routines"] if r["id"] == rid), book.get("attempts", {}).get(rid)

    def gate(seen):
        if seen.method != "POST" or not seen.path.endswith("/v1/runs") or MARK.encode() not in seen.body:
            return None
        try:
            claims.append(current())
        except Exception as exc:  # noqa: BLE001 - reported by the claim check below
            claims.append(exc)
        posts.append(seen.header("idempotency-key"))
        return answer(seen, len(posts))

    fakes.hermes.override = gate
    return b, row, current, posts, claims, quiet


def runs(fakes):
    """The gateway's ledger: the runs it created for this routine."""
    return [run for run, r in fakes.hermes.started.items() if MARK in (r.get("input") or "")]


def notices(b, rid, quiet):
    with closing(b.db()) as db:
        told = [x[0] for x in db.execute("SELECT ntfy_id FROM outbox WHERE ntfy_id LIKE ?", (f"routine:{rid}:%",))]
    return told, len(journal(b)) - quiet


def claimed(b, before, posts, claims):
    """The first start request left only after the durable claim of this occurrence, without a native attempt."""
    assert wait_until(lambda: posts, timeout=60), b.log_tail()
    assert not isinstance(claims[0], Exception), claims[0]
    row, attempt = claims[0]
    assert attempt is None, "native start: not the compatibility path"
    assert row["last_session"] and row["repeat"] == before["repeat"] - 1, row
    assert row["next_run"] == before["next_run"] + PERIOD and row["last_run"] >= before["next_run"], row
    return row


def state(b, before, current, quiet):
    row, attempt = current()
    frame = row.get("frame") or {}
    told, noted = notices(b, before["id"], quiet)
    return dict(last_status=row.get("last_status"), repeat=row.get("repeat"), next_run=row.get("next_run"),
                attempt=attempt is not None, failures=frame.get("failures") or 0, retry_at=frame.get("retry_at"),
                outbox=told, journal=noted)


def exact_notice(before, at_start, after, posts):
    """Match this clock claim rather than an unrelated journal notification."""
    stamp = struct.pack(">d", at_start["last_run"]).hex()
    key = f"routine:{before['id']}:dispatch-{stamp}:ended"
    assert after["outbox"] == [key], after
    assert len(posts) == 1 and posts[0], "one dispatch with an idempotency key"
    assert after["repeat"] == at_start["repeat"] and after["next_run"] == at_start["next_run"], after
    assert not after["retry_at"] and not after["attempt"], after


@pytest.mark.slow
@pytest.mark.parametrize("case", sorted(REFUSALS))
def test_refusal_before_any_run_leaves_a_sign(bridges, fakes, case):
    status, body = REFUSALS[case]
    refusing = [True]
    b, before, current, posts, claims, quiet = prepare(
        bridges, fakes, lambda seen, n: JSONResponse(body, status_code=status) if refusing[0] else None)
    b.start(write=False)
    at_start = claimed(b, before, posts, claims)
    found = {}

    def sign():
        now = state(b, before, current, quiet)
        signs = dict(
            given_back=now["repeat"] == before["repeat"] and now["next_run"] == before["next_run"],
            failure=now["failures"] > 0, retry=bool(now["retry_at"]), notice=bool(now["outbox"] or now["journal"]))
        if any(signs.values()):
            found.update(signs)
        return bool(found)

    # Longer than one tick of the routines' clock (20 s) after the refusal.
    wait_until(sign, timeout=30, interval=0.2)
    after = state(b, before, current, quiet)
    print("\nRV13_REFUS_COMPAT", json.dumps(dict(case=case, status=status, posts=len(posts), runs=len(runs(fakes)),
                                                  before=dict(repeat=before["repeat"], next_run=before["next_run"]),
                                                  after=after, signs=found), ensure_ascii=False))
    assert not runs(fakes), "the refusing gateway created a run"
    assert found, (
        f"occurrence claimed then refused before any run ({status}, gateway runs 0) left no sign: "
        f"last_status {after['last_status']!r}, repeat {before['repeat']} -> {after['repeat']}, "
        f"deadline given back False, failures {after['failures']}, retry {after['retry_at']}, "
        f"outbox {len(after['outbox'])}, journal {after['journal']}")
    # Whatever the sign, one occurrence is at most one run and one unit, once the gateway accepts again.
    refusing[0] = False
    time.sleep(45)
    final = state(b, before, current, quiet)
    assert len(runs(fakes)) <= 1 and final["repeat"] >= before["repeat"] - 1, final
    assert len(runs(fakes)) == 0 or final["repeat"] == before["repeat"] - 1, final
    exact_notice(before, at_start, final, posts)
    assert final["last_status"] in {"start refused", "dispatch unconfirmed"}, final
    assert final["failures"] == int(final["last_status"] == "start refused"), final
    if case == "gone":
        assert final["last_status"] == "start refused", final


@pytest.mark.slow
@pytest.mark.parametrize("case", ["accepted-503", "bare-502"])
def test_possible_start_is_never_sent_again(bridges, fakes, case):
    async def taken(seen):
        # The run exists at the gateway. Only its answer says otherwise (Hermes' restart: X-Should-Retry: false).
        await fakes.hermes.handle(seen)
        return JSONResponse({"error": "gateway restarting"}, status_code=503, headers={"X-Should-Retry": "false"})

    def answer(seen, n):
        if n > 1:
            return None  # a repeated start would become a real second run in the ledger
        if case == "accepted-503":
            return taken(seen)
        return JSONResponse({"error": "gateway restarting"}, status_code=502)

    b, before, current, posts, claims, quiet = prepare(bridges, fakes, answer)
    b.start(write=False)
    at_start = claimed(b, before, posts, claims)
    expected = 1 if case == "accepted-503" else 0
    assert wait_until(lambda: len(runs(fakes)) == expected, timeout=5)
    time.sleep(25)  # more than one tick of the routines' clock
    b.restart(write=False)
    time.sleep(22)
    after = state(b, before, current, quiet)
    print("\nRV13_DEPART_POSSIBLE", json.dumps(dict(case=case, posts=len(posts), runs=len(runs(fakes)), after=after),
                                                 ensure_ascii=False))
    # The bridge cannot tell these two answers apart: neither may be turned into a second start.
    assert len(posts) == 1, "start request sent again after an answer that does not prove the run absent"
    assert len(runs(fakes)) == expected
    assert not after["attempt"] and not after["retry_at"], after
    assert after["repeat"] == before["repeat"] - 1 and after["next_run"] == before["next_run"] + PERIOD, after
    assert current()[0]["last_run"] == at_start["last_run"]
    assert len(after["outbox"]) <= 1 and after["journal"] <= 1, after
    exact_notice(before, at_start, after, posts)
    assert after["last_status"] == "dispatch unconfirmed" and after["failures"] == 0, after
