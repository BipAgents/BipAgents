"""One approval, one mail move. Check the follow-up itself, not unrelated notifications."""
import threading
import time
from contextlib import closing

import pytest
from starlette.responses import JSONResponse

from bbkit.common import sse
from bbkit.servers import wait_until
from test_cards_inline import page
from test_cards_resume import MAIL_TOOL, allow_card, card_in_a_turn, resumed
from test_mail_cards import mail_cards, thread_of


@pytest.mark.parametrize("reject", [False, True], ids=["normal", "gone"])
def test_card_followup_is_accounted_for(bridges, fakes, reject):
    gate = threading.Event()
    run, session = "run_resume_probe", "api_resume_probe"
    b, card = card_in_a_turn(bridges, fakes, session, run, [
        sse("tool.completed", run_id=run, tool=MAIL_TOOL), gate,
        sse("run.completed", run_id=run, output="Valide la carte.")])
    target = "<r1@banque.example>"
    posts = []
    original = fakes.hermes.override

    def moved():
        return (fakes.imap.message_ids("Trash") == [target]
                and target not in fakes.imap.message_ids("INBOX")
                and len(fakes.imap.message_ids("INBOX")) == 2)

    def notices():
        with closing(b.db()) as db:
            return [tuple(r) for r in db.execute(
                "SELECT agent, session_id, ntfy_id, text FROM outbox WHERE ntfy_id LIKE 'handback:card-unconfirmed-%'")]

    def observe(request):
        if request.method == "POST" and request.path.endswith("/v1/runs") and b"<!--bip:card" in request.body:
            posts.append(request.json()["session_id"])
            if reject:
                return JSONResponse({"error": {"message": "Session is gone", "code": "gone"}}, status_code=410)
        return original(request) if original else None

    try:
        fakes.hermes.override = observe
        thread = thread_of(b, session, agent="coach")
        allow_card(b, card)
        assert not mail_cards(b)
        assert wait_until(moved, timeout=20)
        assert not notices() and not posts
    finally:
        gate.set()
    assert wait_until(lambda: bool(posts), timeout=25)
    if reject:
        assert wait_until(notices, timeout=12), "follow-up refused without a notice"
        [row] = notices()
        assert row[:2] == ("coach", session)
        assert row[3] and target not in row[3] and "410" not in row[3] and "banque.example" not in row[3]
        assert wait_until(lambda: sum(item.get("kind") == "boite" and item.get("text") == row[3] for item in page(b, thread, "coach")["items"]) == 1)
    else:
        assert wait_until(lambda: resumed(fakes, session), timeout=12)
        time.sleep(3)
        assert not notices()
    expected = notices()
    b.stop()
    b.start(write=False)
    time.sleep(5)
    assert notices() == expected and not mail_cards(b)
    assert posts == [session] and len(resumed(fakes, session)) == int(not reject)
    assert moved()
    assert sum(c.upper().startswith("UID MOVE ") for c in fakes.imap.commands) == 1


@pytest.mark.parametrize("unknown", [False, True], ids=["reading-share", "unreadable-grants"])
def test_failed_followup_on_a_nonprivate_agent_is_local_and_never_resent(bridges, fakes, unknown):
    import json
    gate = threading.Event()
    run, session = "run_local_notice", "api_local_notice"
    b, card = card_in_a_turn(bridges, fakes, session, run, [
        sse("tool.completed", run_id=run, tool=MAIL_TOOL), gate,
        sse("run.completed", run_id=run, output="Valide la carte.")])
    posts = []
    original = fakes.hermes.override
    registry = b.state_dir / "read-shares.json"

    def refuse(request):
        if request.method == "POST" and request.path.endswith("/v1/runs") and b"<!--bip:card" in request.body:
            posts.append(request.json()["session_id"])
            return JSONResponse({"error": {"message": "gone"}}, status_code=410)
        return original(request) if original else None

    try:
        fakes.hermes.override = refuse
        thread = thread_of(b, session, agent="coach")
        allow_card(b, card)
        assert wait_until(lambda: fakes.imap.message_ids("Trash") == ["<r1@banque.example>"], timeout=20)
        assert not posts
        registry.write_text("{" if unknown else json.dumps(
            {"shares": {"probe": {"agent": "coach", "ends": time.time() + 3600}}}))
    finally:
        gate.set()

    def local():
        return [r for r in page(b, thread, "coach")["items"]
                if r.get("kind") == "notice" and r["notice"]["code"] == "card_unconfirmed"]

    def no_outbox():
        with closing(b.db()) as db:
            assert not db.execute("SELECT id FROM outbox WHERE ntfy_id LIKE 'handback:card-unconfirmed-%'").fetchall()

    assert wait_until(local, timeout=30)
    [notice] = local()
    assert notice["notice"]["text"] and "banque.example" not in json.dumps(notice)
    assert card["run_id"] not in json.dumps(notice)
    no_outbox()
    b.stop()
    registry.unlink()
    b.start(write=False)
    time.sleep(4)
    assert local() == [notice]
    no_outbox()
    assert posts == [session] and not resumed(fakes, session)
    assert sum(c.upper().startswith("UID MOVE ") for c in fakes.imap.commands) == 1


def test_an_owner_notice_never_reaches_a_read_only_household(bridges, fakes):
    import json
    from bbkit.common import AUTH
    from test_shared_agents import SHARED, SESSION, alex_and_marie, share
    a, b = alex_and_marie(bridges, fakes)
    share(a, b)
    assert b.post("/v1/shared-agents/cuisine__alex/add", headers=AUTH).status_code == 200
    now = time.time()
    notice = {"key": "handback:card-unconfirmed-" + "ab" * 32, "session": SESSION, "at": now + 5,
              "owner_only": True, "notify": False, "next": 0.0}
    (a.state_dir / "card-places.json").write_text(json.dumps({
        "bip-mail-probe": {"agent": "cuisine", "session": SESSION, "report": SESSION, "at": now, "followup": notice}}))
    own = page(a, "main", "cuisine")["items"]
    [item] = [row for row in own if (row.get("notice") or {}).get("code") == "card_unconfirmed"]
    received = b.get("/v1/threads/main/timeline", headers=AUTH, params=SHARED)
    assert received.status_code == 200 and received.json()["items"]
    assert item["id"] not in received.text and "card_unconfirmed" not in received.text
    assert item["notice"]["text"] not in json.dumps(received.json(), ensure_ascii=False)


@pytest.mark.parametrize("receipt", [False, True], ids=["before-first-send", "lost-receipt"])
def test_share_starting_after_a_failure_keeps_one_notice_for_the_owner(bridges, fakes, receipt):
    import json
    from bbkit.common import AUTH
    from test_shared_agents import SHARED, SESSION, alex_and_marie, share
    a, b = alex_and_marie(bridges, fakes)
    share(a, b)
    assert b.post("/v1/shared-agents/cuisine__alex/add", headers=AUTH).status_code == 200
    a.stop()
    # The simple household fixture does not run card_place::watch. Enable
    # management on the owner only, preserving both agents and their URLs.
    from conftest import managed_install
    managed_install(a, fakes, agents=())
    a.write_config()
    assert a.config["hermes"]["hub_url"] and a.config["hermes"]["bin"]
    # Persisted, originally private, group. The bridge now restarts with a reader.
    key = "handback:card-unconfirmed-" + "ea" * 32
    now = time.time()
    notice = dict(key=key, session=SESSION, at=now, notify=False, next=0.0)
    place = dict(agent="cuisine", session=SESSION, report=SESSION, at=now, followup=notice)
    registry = a.state_dir / "card-places.json"
    registry.write_text(json.dumps({"bip-mail-one": place, "bip-mail-two": place}))
    if receipt:
        with closing(a.db()) as db, db:
            db.execute("INSERT INTO outbox(id,agent,ntfy_id,text,created_at,session_id) VALUES(?,?,?,?,?,?)",
                       ("prior_notice", "cuisine", key, "Already stored.", "2026-01-10T00:00:00Z", SESSION))
    a.start(write=False)

    def transitioned():
        stored = json.loads(registry.read_text())
        rows = [stored[name].get("followup") for name in ("bip-mail-one", "bip-mail-two")]
        return all(not n for n in rows) if receipt else all(n and n.get("owner_only") for n in rows)

    assert wait_until(transitioned, timeout=20)
    for check_restart in (False, True):
        if check_restart:
            a.stop()
            a.start(write=False)
        own = page(a, "main", "cuisine")["items"]
        notices = [r for r in own if (r.get("notice") or {}).get("code") == "card_unconfirmed"]
        assert len(notices) == int(not receipt)
        with closing(a.db()) as db:
            assert db.execute("SELECT COUNT(*) FROM outbox WHERE ntfy_id=?", (key,)).fetchone()[0] == int(receipt)
        received = b.get("/v1/threads/main/timeline", headers=AUTH, params=SHARED)
        assert received.status_code == 200 and "card_unconfirmed" not in received.text


def test_an_accepted_card_turn_with_a_truncated_receipt_does_not_restart(bridges, fakes):
    """Hermes accepted the POST. Losing the body must not create another turn or mail action."""
    import asyncio
    from starlette.responses import StreamingResponse

    gate = threading.Event()
    run, session = "run_ack_probe", "api_ack_probe"
    b, card = card_in_a_turn(bridges, fakes, session, run, [
        sse("tool.completed", run_id=run, tool=MAIL_TOOL), gate,
        sse("run.completed", run_id=run, output="Valide la carte.")])
    original = fakes.hermes.override
    keys = []
    accepted = []

    async def observe(request):
        if request.method == "POST" and request.path.endswith("/v1/runs") and b"<!--bip:card" in request.body:
            keys.append(request.header("idempotency-key"))
            response = await fakes.hermes.handle(request)
            accepted.append(response.status_code)
            if len(keys) == 1:
                async def truncated():
                    yield b'{"run_id":"'
                    await asyncio.sleep(0.25)

                return StreamingResponse(truncated(), status_code=202, headers={"content-length": "128"})
            return response
        result = original(request) if original else None
        return await result if asyncio.iscoroutine(result) else result

    def notices():
        with closing(b.db()) as db:
            return list(db.execute("SELECT ntfy_id FROM outbox WHERE agent='coach' AND session_id=? "
                                   "AND ntfy_id LIKE 'handback:card-unconfirmed-%'", (session,)))

    fakes.hermes.override = observe
    try:
        allow_card(b, card)
        assert not mail_cards(b)
        assert not keys and not notices()
    finally:
        gate.set()
    assert wait_until(lambda: bool(accepted), timeout=25)
    assert wait_until(lambda: len(keys) > 1 or notices(), timeout=20)
    assert accepted == [202]
    assert len(keys) == 1 and keys[0]
    assert len(resumed(fakes, session)) == 1
    [notice] = notices()
    b.stop()
    b.start(write=False)
    time.sleep(5)
    assert len(keys) == 1 and len(resumed(fakes, session)) == 1
    assert [r[0] for r in notices()] == [notice[0]]
    assert sum(c.upper().startswith("UID MOVE ") for c in fakes.imap.commands) == 1
