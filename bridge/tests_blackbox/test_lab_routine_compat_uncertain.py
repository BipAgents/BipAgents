"""A compatibility routine start in the pilot, after its claim: what a refusal may claim to know.

A muted routine hears no report, yet its third refusal in a row pauses it: the card « Réparer / Arrêter » is raised
and pushed as on the historical path, without any ordinary notice. A refusal that follows an earlier try of the same
request proves nothing about that earlier try: the start stays unconfirmed, is not counted and is never armed again."""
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
from test_notifications_journal import journal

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


def ordinary(b):
    """What the person would read as a report or a notice: the journal's replies and Boîte messages."""
    return [r for r in journal(b) if r.get("type") in ("reply", "boite")]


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
def test_third_refusal_of_a_muted_routine_raises_its_repair_card_without_a_notice(bridges, fakes):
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
        assert not frame.get("retry_at") and current()[1] is None, row
        assert told(b, rid) == [], "a muted routine was told about a refused start"
        if n < FAILURES_MAX:
            # counted in silence: still on, its next deadline kept, no card yet
            assert row["enabled"] is True and not frame.get("fix") and cards(b) == [], row
            assert row["next_run"] == before["next_run"] + PERIOD, row
            b.stop()
    assert len(set(posts)) == FAILURES_MAX and all(posts), "each occurrence is its own request"

    # Third refusal in a row: paused with its card, as the historical path does for a muted routine too.
    fix = frame.get("fix") or {}
    assert (row["enabled"], row.get("next_run"), fix.get("variant"), fix.get("failures"), fix.get("reason")) == \
        (False, None, "repair", FAILURES_MAX, "not_started"), row
    run_id = f"bip-fix-{fix['id']}"

    def pushed():
        return [p for p in fakes.apns.payloads() if run_id in json.dumps(p)]

    wait_until(pushed, timeout=20)
    shown = cards(b)
    pushes = fakes.apns.payloads()
    seen = dict(posts=len(posts), runs=len(runs(fakes)), last_status=row["last_status"], enabled=row["enabled"],
                failures=frame.get("failures"), fix=fix.get("variant"), cards=[c["run_id"] for c in shown],
                card_session=[c.get("session_id") for c in shown], pushed=len(pushed()), pushes=len(pushes),
                outbox=told(b, rid), ordinary=len(ordinary(b)), journal=len(journal(b)) - quiet)
    print("\nRV13_MUET_REPARER", json.dumps(seen, ensure_ascii=False))
    assert pushed(), (
        f"muted routine paused by its third refused start, card {run_id} never pushed: enabled {row['enabled']}, "
        f"failures {frame.get('failures')}, cards waiting {len(shown)}, pushes for it 0, other pushes {len(pushes)}")
    assert [c["run_id"] for c in shown] == [run_id], seen
    [card] = shown
    assert card["choices"] == ["once", "deny"] and card["bip_choices"] == ["repair", "stop"], card
    about = card["bip_fix"]
    assert (about["kind"], about["ref"], about["name"], about["variant"], about["failures"], about["reason"]) == \
        ("routine", rid, "Bilan", "repair", FAILURES_MAX, "not_started"), about
    # The card is the only word: no report, no notice, and nothing more once the clock has turned again.
    time.sleep(25)
    assert told(b, rid) == [], "a muted routine was told about a refused start"
    assert len(pushed()) == 1 and len(fakes.apns.payloads()) == 1, fakes.apns.payloads()
    assert len(posts) == FAILURES_MAX and not runs(fakes), seen
    last = current()[0]
    assert [c["run_id"] for c in cards(b)] == [run_id] and last["enabled"] is False, last
    assert (last["frame"]["failures"], last["frame"]["fix"]["id"]) == (FAILURES_MAX, fix["id"]), last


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
