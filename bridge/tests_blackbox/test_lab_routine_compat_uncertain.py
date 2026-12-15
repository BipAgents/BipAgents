"""A compatibility routine start in the pilot, after its claim: what a refusal may claim to know.

A muted routine pauses with a quiet line after three failures. An earlier uncertain
attempt always prevents a retry, even when the last response is a refusal."""
from contextlib import closing
import json
import struct
import time
from types import SimpleNamespace

import pytest
from starlette.responses import JSONResponse

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_approval_level import with_device
from test_lab_routine_compat_refusal import PERIOD, REFUSALS, claimed, prepare, runs, state

FAILURES_MAX = 3
# The four sentences of a refusal told as certain (routines.rs `dispatch_failed`).
REFUSED_WORDS = ("a été refusé", "could not start", "konnte nicht starten", "No se pudo iniciar")


def make_due(b, rid, **changes):
    """The routine due again, the bridge stopped: routines.json as its clock will find it."""
    path = b.state_dir / "routines.json"
    book = json.loads(path.read_text())
    row = next(r for r in book["routines"] if r["id"] == rid)
    row.update(next_run=int(time.time()) - 300, **changes)
    path.write_text(json.dumps(book))
    return row


def cards(b):
    items = b.get("/v1/approvals", headers=AUTH, params={"agent": "wellness"}).json()["items"]
    return [c for c in items if c["run_id"].startswith("bip-fix-")]


def told(b, rid):
    with closing(b.db()) as db:
        rows = db.execute("SELECT ntfy_id, text FROM outbox WHERE ntfy_id LIKE ?", (f"routine:{rid}:%",))
        return [tuple(x) for x in rows]


def settled(b, current):
    """The claimed row left `start unconfirmed`, then long enough for a notice or a card to follow."""
    assert wait_until(lambda: current()[0]["last_status"] != "start unconfirmed", timeout=30, interval=0.2), \
        f"claimed occurrence never settled: {current()[0]}\n{b.log_tail()}"
    time.sleep(5)


@pytest.mark.slow
def test_third_refusal_of_a_muted_routine_pauses_without_a_card_or_push(bridges, fakes):
    status, body = REFUSALS["gone"]
    # `prepare` asks for a bridge of its own: one with a phone registered, so that a pushed card can be seen.
    with_phone = SimpleNamespace(new=lambda: with_device(bridges))
    b, made, current, posts, claims, quiet = prepare(
        with_phone, fakes, lambda seen, n: JSONResponse(body, status_code=status))
    rid = made["id"]
    for n in range(1, FAILURES_MAX + 1):
        before = make_due(b, rid, muted=True, repeat=5) if n == 1 else make_due(b, rid)
        b.start(write=False)
        assert wait_until(lambda: len(posts) >= n, timeout=60), b.log_tail()
        at_start = claimed(b, before, posts[n - 1:], claims[n - 1:])
        assert at_start["muted"] is True, at_start
        settled(b, current)
        row = current()[0]
        frame = row.get("frame") or {}
        assert len(posts) == n and not runs(fakes), "one start request per occurrence, no run at the refusing gateway"
        assert row["last_status"] == "start refused" and (frame.get("failures") or 0) == n, row
        assert bool(frame.get("retry_at")) == (n == 1) and current()[1] is None, row
        if n < FAILURES_MAX:
            assert not told(b, rid)
            assert row["enabled"] is True and not frame.get("fix") and cards(b) == [], row
            assert row["next_run"] == before["next_run"] + PERIOD, row
            b.stop()
    assert len(set(posts)) == FAILURES_MAX and all(posts), "each occurrence is its own request"

    assert not row["enabled"] and not row.get("next_run"), row
    assert not cards(b) and not fakes.apns.payloads()
    assert not frame.get("fix"), frame
    [(key, line)] = told(b, rid)
    assert ":frame:" in key and "Bilan" in line and "3" in line
    b.restart(write=False)
    time.sleep(3)
    assert told(b, rid) == [(key, line)] and not cards(b) and not fakes.apns.payloads()
    assert len(posts) == FAILURES_MAX


@pytest.mark.slow
def test_refusal_after_an_earlier_try_stays_unconfirmed(bridges, fakes):
    status, body = REFUSALS["gone"]

    def answer(seen, n):
        if n == 1:
            # Hermes asks for the same request again (store busy, profile draining): the bridge sends its key again.
            return JSONResponse({"error": {"message": "Service unavailable", "code": "unavailable"}}, status_code=503,
                                headers={"Retry-After": "1"})
        if n == 2:
            return JSONResponse(body, status_code=status)
        return None  # a third start would become a real run in the ledger

    b, before, current, posts, claims, quiet = prepare(bridges, fakes, answer)
    b.start(write=False)
    at_start = claimed(b, before, posts, claims)
    assert wait_until(lambda: len(posts) >= 2, timeout=20), b.log_tail()
    settled(b, current)
    time.sleep(20)  # with `settled`, more than one tick of the routines' clock
    b.restart(write=False)
    time.sleep(22)
    after = state(b, before, current, quiet)
    row = current()[0]
    notices = told(b, before["id"])
    print("\nRV13_REFUS_APRES_ESSAI", json.dumps(dict(posts=len(posts), same_key=len(set(posts)) == 1,
                                                       runs=len(runs(fakes)), after=after, enabled=row["enabled"],
                                                       fix=bool((row.get("frame") or {}).get("fix")), notices=notices),
                                                  ensure_ascii=False))
    assert len(posts) == 2 and posts[0] and posts[0] == posts[1], "one retry asked by the gateway, under the same key"
    assert not runs(fakes)
    # The 410 answers the second try only. Told as a refusal, it would count a failure for a start nobody can rule out.
    assert after["last_status"] == "dispatch unconfirmed", (
        f"refusal after an earlier try of the same request settled as certain: last_status {after['last_status']!r}, "
        f"failures {after['failures']}, posts {len(posts)}, gateway runs {len(runs(fakes))}")
    assert after["failures"] == 0 and row["enabled"] is True and not (row.get("frame") or {}).get("fix"), row
    # Never armed again: the occurrence stays consumed, no retry, no native attempt.
    assert not after["retry_at"] and not after["attempt"], after
    assert after["repeat"] == before["repeat"] - 1 and after["next_run"] == before["next_run"] + PERIOD, after
    assert row["last_run"] == at_start["last_run"], row
    # One notice at most, tied to this claim, and never in the words of a certain refusal.
    key = f"routine:{before['id']}:dispatch-{struct.pack('>d', at_start['last_run']).hex()}:ended"
    assert [k for k, _ in notices] == [key] and after["journal"] <= 1, (notices, after)
    assert not [w for w in REFUSED_WORDS if w in notices[0][1]], notices
