import asyncio
import os
import signal
import threading
from contextlib import closing

from bbkit.common import sse
from bbkit.servers import wait_until
from test_cards_resume import MAIL_TOOL, allow_card, card_in_a_turn, resumed
from test_mail_cards import mail_cards


def test_an_admitted_card_followup_is_not_restarted_after_a_crash(bridges, fakes):
    gate = threading.Event()
    run, session = "run_crash", "api_crash"
    b, card = card_in_a_turn(bridges, fakes, session, run, [
        sse("tool.completed", run_id=run, tool=MAIL_TOOL), gate,
        sse("run.completed", run_id=run, output="Valide la carte.")])
    original = fakes.hermes.override
    keys, admitted = [], []

    async def observe(request):
        if request.method == "POST" and request.path.endswith("/v1/runs") and b"<!--bip:card" in request.body:
            keys.append(request.header("idempotency-key"))
            response = await fakes.hermes.handle(request)
            admitted.append(response.status_code)
            if len(keys) == 1:
                await asyncio.sleep(60)
            return response
        result = original(request) if original else None
        return await result if asyncio.iscoroutine(result) else result

    fakes.hermes.override = observe
    try:
        allow_card(b, card)
        assert not mail_cards(b)
    finally:
        gate.set()
    assert wait_until(lambda: bool(admitted), timeout=25)
    # Kill the bridge after admission but before it receives the run ID.
    os.killpg(b.process.pid, signal.SIGKILL)
    b.process.wait(timeout=5)
    b.start(write=False)

    def notices():
        with closing(b.db()) as db:
            return db.execute("SELECT text FROM outbox WHERE ntfy_id LIKE 'handback:card-unconfirmed-%'").fetchall()

    try:
        assert wait_until(notices, timeout=15), (keys, b.log_tail())
        assert len(notices()) == 1 and len(keys) == 1 and keys[0], keys
        assert len(resumed(fakes, session)) == 1, "duplicate follow-up"
        assert sum(c.upper().startswith("UID MOVE ") for c in fakes.imap.commands) == 1
    finally:
        fakes.hermes.override = original
