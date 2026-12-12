"""Two exhausted conversation turns, including Hermes' internal attempts, move only that conversation."""
import threading

import pytest

from bbkit.common import AUTH, sse
from bbkit.servers import wait_until
from test_threads_send import SESSION, page, send, setup

EMPTY = "⚠️ No reply: custom didn't produce a reply this time, even after retries. Send `continue` to try again."


MARKUP = "<tool_call>health_read</tool_call>"


def scripted(fakes, n, output=EMPTY, *, gate=None, end="run.completed", streamed="", **extra):
    run = f"r{n}"
    # One request and two changed retries, as seen by the bridge with Hermes patches 0010 and 0020.
    fakes.hermes.runs[run] = [sse("run.started", run_id=run),
                              *(sse("model.usage", run_id=run, call=i, totals={"output_tokens": i}) for i in (1, 2, 3)),
                              *([sse("message.delta", run_id=run, delta=streamed)] if streamed else []),
                              *([gate] if gate else []), sse(end, run_id=run, output=output, **extra)]


def turn(bridge, thread, n, **extra):
    response = send(bridge, thread, f"empty-id-{n}", f"Tour {n}", **extra)
    assert response.status_code == 200, response.text
    return response.json()


def idle(bridge, thread):
    assert wait_until(lambda: page(bridge, thread)["pending"].get("run") is None, timeout=15)


@pytest.mark.parametrize("queued", [False, True])
def test_two_exhausted_turns_move_only_at_the_next_send(bridges, fakes, queued):
    bridge, thread = setup(bridges, fakes)
    gate = threading.Event()
    scripted(fakes, 1, streamed=MARKUP * 2)
    scripted(fakes, 2, output=MARKUP, streamed=MARKUP, gate=gate)
    scripted(fakes, 3, "Réponse.")
    scripted(fakes, 4, "Merci.")
    try:
        assert turn(bridge, thread, 1)["tip"] == SESSION
        idle(bridge, thread)
        assert turn(bridge, thread, 2)["tip"] == SESSION
        if queued:
            assert turn(bridge, thread, 3, after=True)["state"] == "queued"
        gate.set()
        if not queued:
            idle(bridge, thread)
            assert not fakes.hermes.created
            assert turn(bridge, thread, 3)["state"] == "started"
        assert wait_until(lambda: "r3" in fakes.hermes.started)
        idle(bridge, thread)
        first, second, third = [fakes.hermes.started[f"r{n}"]["session_id"] for n in (1, 2, 3)]
        assert first == second == SESSION and third != SESSION
        assert turn(bridge, thread, 4)["tip"] == third
        idle(bridge, thread)
        current = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()
        assert (current["id"], current["tip"]) == (thread, third)
        detail = bridge.get(f"/v1/threads/{thread}", headers=AUTH, params={"agent": "wellness"}).json()
        assert [(s["session_id"], s["linked"]) for s in detail["segments"]][-1] == (third, "moved")
        assert len(detail["segments"]) == 2
        items = page(bridge, thread)["items"]
        # "After" already acknowledges a queued message. Moving adds no line or card of its own.
        assert [i["id"] for i in items if i.get("instant")] == (["i_empty-id-3"] if queued else [])
        assert [i.get("text") for i in items if not i.get("instant")] == [
            "Bonjour", "Salut", "Tour 1", "Tour 2", "Tour 3", "Tour 4",
        ]
        assert not fakes.hermes.deleted
    finally:
        gate.set()


@pytest.mark.parametrize("middle", [{"output": "Oui."}, {"output": "Je vérifie\n\n" + EMPTY},
                                    {"end": "run.failed"}, {"end": "run.cancelled"},
                                    {"output": "Exemple " + MARKUP}, {"streamed": "Un fragment."}])
def test_consecutive_means_no_reply_or_stop_or_failure_in_between(bridges, fakes, middle):
    bridge, thread = setup(bridges, fakes)
    for n in range(1, 5):
        scripted(fakes, n, **(middle if n == 2 else {}))
        assert turn(bridge, thread, n)["tip"] == SESSION
        idle(bridge, thread)
    assert not fakes.hermes.created


def test_unrelated_thread_and_retry_after_failed_session_creation(bridges, fakes):
    bridge, thread = setup(bridges, fakes)
    scripted(fakes, 1)
    scripted(fakes, 2, "Autre conversation")
    scripted(fakes, 3)
    scripted(fakes, 4, "Réponse")
    scripted(fakes, 5, "Toujours la même conversation")
    assert turn(bridge, thread, 1)["tip"] == SESSION
    idle(bridge, thread)
    side = turn(bridge, "new", 2)
    idle(bridge, side["thread"])
    assert turn(bridge, thread, 3)["tip"] == SESSION
    idle(bridge, thread)
    fakes.hermes.refuse_new_sessions = True
    assert send(bridge, thread, "empty-id-4", "Tour 4").status_code == 503
    assert len(fakes.hermes.started) == 3
    fakes.hermes.refuse_new_sessions = False
    assert turn(bridge, thread, 4)["tip"] != SESSION
    idle(bridge, thread)
    assert turn(bridge, side["thread"], 5)["tip"] == side["tip"]
