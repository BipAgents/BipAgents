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
