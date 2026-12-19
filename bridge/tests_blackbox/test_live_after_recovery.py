"""A confirmed after_call must survive interruption of the hang-up."""
import json
import time

import pytest

from bbkit.common import AUTH, HERMES_KEY
from bbkit.mcp import call, give_token, text_of
from bbkit.servers import wait_until

ASKED = "Tu peux me trouver deux loueurs de vélos à Annecy ?"
PROMISED = "J'en ai deux, près du lac. Je t'envoie les liens après l'appel."
WHAT = "Les liens des deux loueurs de vélos à Annecy dont on a parlé, en français, un par ligne"


def start(bridge, session="s1"):
    started = bridge.post("/v1/live/calls/start", headers=AUTH, json={"agent": "wellness", "session": session})
    assert started.status_code == 200, started.text
    return started.json()["live_session"]


def hang_up(bridge, live, session="s1", **more):
    ended = bridge.post("/v1/live/calls", headers=AUTH,
                        json={"agent": "wellness", "session": session, "live_session": live, **more})
    assert ended.status_code == 200 and ended.json() == {"ok": True}, ended.text


def said(hermes, live, *lines):
    """The call's own session as the agent's server keeps it: the person and the agent in turn."""
    hermes.messages[("", live)] = [{"role": "user" if i % 2 == 0 else "assistant", "content": line}
                                   for i, line in enumerate(lines)]


def noted(bridge, live):
    """What is kept on the call under way for after it (« live-calls/open.json »): None when the call is not there."""
    path = bridge.state_dir / "live-calls" / "open.json"
    if not path.exists():
        return None
    for one in json.loads(path.read_text())["calls"]:
        if one["live_session"] == live:
            return one.get("after", [])
    return None


def records(bridge, live, session="s1"):
    listed = bridge.get("/v1/live/calls", headers=AUTH, params={"agent": "wellness", "session": session})
    assert listed.status_code == 200, listed.text
    return [r for r in listed.json()["calls"] if r["id"] == live]


def landed(bridge, live):
    """The call's record once the call is in its conversation (no turn of it still going on)."""
    done = lambda: [r for r in records(bridge, live) if not r["working"]]   # noqa: E731
    assert wait_until(done, timeout=20), records(bridge, live)
    record, = records(bridge, live)
    return record


def after_turns(hermes):
    return [r for r in hermes.started.values() if isinstance(r["input"], str) and "bip:after-call" in r["input"]]


def turns_in(hermes, session="s1"):
    """Every turn started in the conversation: no test here writes a message, so each one is the bridge's own."""
    return [r for r in hermes.started.values() if r["session_id"] == session]


def recaps(bridge, session="s1"):
    path = bridge.state_dir / "call-recaps" / "wellness" / f"{session}.txt"
    return path.read_text() if path.exists() else ""


def owed(seen, why):
    assert seen, why


@pytest.fixture
def call_ready(bridge, fakes):
    hermes = fakes.hermes
    hermes.rounds = 1
    hermes.run_output = "Voici les deux liens.\nhttps://velos-un.invalid\nhttps://velos-deux.invalid"
    give_token(bridge)
    hermes.add_session("s1", [{"role": "user", "content": "Bonjour"}, {"role": "assistant", "content": "Bonjour !"}])
    return bridge, hermes


def test_a_thing_noted_is_made_once_whoever_says_the_end_again(call_ready):
    """`after_call` called: kept on the call, then ONE turn in the conversation with what was noted and the call's
    words. The end said three times (an app that retries): still one turn, one record, one recap."""
    bridge, hermes = call_ready
    live = start(bridge)
    answer = call(bridge, "after_call", {"what": WHAT})
    assert not answer["isError"] and "as soon as the call ends" in text_of(answer)
    assert noted(bridge, live) == [WHAT]
    said(hermes, live, ASKED, PROMISED)
    hang_up(bridge, live)
    assert wait_until(lambda: after_turns(hermes), timeout=20)
    turn, = after_turns(hermes)
    assert turn["session_id"] == "s1" and WHAT in turn["input"] and ASKED in turn["input"]
    assert noted(bridge, live) is None                       # taken with the call: not there to be made again
    landed(bridge, live)
    for _ in range(2):
        hang_up(bridge, live)
    time.sleep(4)                                            # past the end's own poll (3 s)
    assert len(after_turns(hermes)) == 1 and len(turns_in(hermes)) == 1
    assert len(records(bridge, live)) == 1
    assert recaps(bridge).count(PROMISED) <= 1               # one recap at most, until a written message takes it


@pytest.mark.parametrize("reply", [PROMISED, None])
def test_a_confirmed_note_survives_a_missing_user_row(call_ready, reply):
    bridge, hermes = call_ready
    live = start(bridge)
    assert not call(bridge, "after_call", {"what": WHAT})["isError"]
    # A previous bridge could lose the input but still call the tool and speak.
    hermes.messages["", live] = [{"role": "assistant", "content": reply}] if reply else []
    hang_up(bridge, live)
    assert wait_until(lambda: after_turns(hermes), timeout=12)
    turn, = after_turns(hermes)
    assert turn["session_id"] == "s1" and WHAT in turn["input"]
    if reply:
        assert reply in turn["input"]


def test_a_thing_noted_is_still_made_after_a_restart_before_the_end(call_ready):
    """Noted, the bridge restarted while the call is under way, then the hang-up: made, once."""
    bridge, hermes = call_ready
    live = start(bridge)
    assert not call(bridge, "after_call", {"what": WHAT})["isError"]
    bridge.restart()
    assert noted(bridge, live) == [WHAT]
    said(hermes, live, ASKED, PROMISED)
    hang_up(bridge, live)
    assert wait_until(lambda: after_turns(hermes), timeout=20)
    time.sleep(4)
    turn, = after_turns(hermes)
    assert turn["session_id"] == "s1" and WHAT in turn["input"]


def test_a_thing_noted_is_still_made_when_the_end_failed_first(call_ready):
    """The agent's server refuses the bridge while the call ends (its key changed a moment), then the app says the end
    again: the call lands, and what was noted is still made. At 058120f58 the call under way is taken, with what was
    noted, before the end is known to succeed."""
    bridge, hermes = call_ready
    live = start(bridge)
    assert not call(bridge, "after_call", {"what": WHAT})["isError"]
    said(hermes, live, ASKED, PROMISED)
    hermes.keys[""] = "another-key"
    try:
        hang_up(bridge, live)
        assert wait_until(lambda: bridge.logged("live call not put in its conversation"), timeout=20)
    finally:
        hermes.keys[""] = HERMES_KEY
    assert records(bridge, live) == [] and not after_turns(hermes)
    hang_up(bridge, live)
    landed(bridge, live)
    owed(wait_until(lambda: after_turns(hermes), timeout=20),
         "an end that failed: `take_open` removed the call and its `after` first (live_calls.rs end_inner), the "
         "second end finds nothing noted")
    assert len(after_turns(hermes)) == 1
    [turn] = after_turns(hermes)
    assert turn["session_id"] == "s1" and WHAT in turn["input"]
    hang_up(bridge, live)
    time.sleep(4)
    assert after_turns(hermes) == [turn]
    assert len(records(bridge, live)) == 1


@pytest.mark.slow
def test_a_thing_noted_is_still_made_when_the_bridge_restarts_while_the_end_waits(call_ready):
    """A turn of the call still going on at the hang-up (the bridge waits for it), the bridge restarted meanwhile, the
    turn's answer written, the end said again: the record is no longer « still working », and what was noted is made."""
    bridge, hermes = call_ready
    live = start(bridge)
    assert not call(bridge, "after_call", {"what": WHAT})["isError"]
    said(hermes, live, ASKED)                                # the agent has not answered yet
    hang_up(bridge, live, run_id="run_l1")
    assert wait_until(lambda: [r for r in records(bridge, live) if r["working"]], timeout=20)
    bridge.restart()
    said(hermes, live, ASKED, PROMISED)
    hang_up(bridge, live)
    record = landed(bridge, live)
    assert record["lines"][-1]["text"] == PROMISED
    owed(wait_until(lambda: after_turns(hermes), timeout=20),
         "a restart while the end waited for the call's last turn: what was noted was only in memory by then")
    assert len(after_turns(hermes)) == 1
    [turn] = after_turns(hermes)
    assert turn["session_id"] == "s1" and WHAT in turn["input"]
    hang_up(bridge, live)
    time.sleep(4)
    assert after_turns(hermes) == [turn]
    assert len(records(bridge, live)) == 1
