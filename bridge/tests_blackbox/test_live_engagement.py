"""1.3, a Live call's « je t'envoie les liens après l'appel » (Alex 10/12: said, then nothing in the conversation).

What is owed after a call is what the agent noted with `after_call` DURING the call, and nothing else: the bridge reads
no promise in a call's words (a text starts nothing, and passes no approval). So the tool's contract, over HTTP only
(live_calls.rs `after_call_tool`, `after_call_answer`):

- its description takes a written answer, links and a search too, and says to call it before the promise;
- only a thing kept answers « Noted » (the receipt the apps' call rules name, LiveLines `speakRule` / `SPEAK_RULE`);
  every other answer opens as a refusal does (« Not … », tool_answers.rs) and keeps nothing;
- what is kept is made in ONE turn of the conversation once the call ends; words alone: no turn.

The fake agent server says what the test scripts: nothing here decides what a model will do with these words.
"""
import json
import time

import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, not_done, rpc, text_of
from bbkit.servers import wait_until

ASKED = "Tu peux me trouver deux loueurs de vélos à Annecy ?"
PROMISED = "J'en ai deux, près du lac. Je t'envoie les liens après l'appel."
WHAT = "Les liens des deux loueurs de vélos à Annecy dont on a parlé, en français, un par ligne"
NOTED = "Noted"            # live_calls.rs `AFTER_NOTED`
AFTER_MAX = 5              # live_calls.rs `AFTER_MAX`


def start(bridge, session="s1"):
    started = bridge.post("/v1/live/calls/start", headers=AUTH, json={"agent": "wellness", "session": session})
    assert started.status_code == 200, started.text
    return started.json()["live_session"]


def hang_up(bridge, live, session="s1"):
    ended = bridge.post("/v1/live/calls", headers=AUTH,
                        json={"agent": "wellness", "session": session, "live_session": live})
    assert ended.status_code == 200, ended.text


def said(hermes, live, *lines):
    """The call's own session as the agent's server keeps it: the person and the agent in turn."""
    hermes.messages[("", live)] = [{"role": "user" if i % 2 == 0 else "assistant", "content": line}
                                   for i, line in enumerate(lines)]


def kept(bridge, live):
    """What is kept on the call under way for after it (« live-calls/open.json »): None when the call is not there."""
    path = bridge.state_dir / "live-calls" / "open.json"
    if not path.exists():
        return None
    for one in json.loads(path.read_text())["calls"]:
        if one["live_session"] == live:
            return one.get("after", [])
    return None


def after_turns(hermes):
    return [r for r in hermes.started.values() if isinstance(r["input"], str) and "bip:after-call" in r["input"]]


def turns_in(hermes, session="s1"):
    """Every turn started in the conversation: no test here writes a message, so each one is the bridge's own."""
    return [r for r in hermes.started.values() if r["session_id"] == session]


def landed(bridge, live, session="s1"):
    """The call is in its conversation (its record there, no turn of it still going on)."""
    def done():
        listed = bridge.get("/v1/live/calls", headers=AUTH, params={"agent": "wellness", "session": session})
        return [r for r in listed.json()["calls"] if r["id"] == live and not r["working"]]
    assert wait_until(done, timeout=20)


@pytest.fixture
def call_ready(bridge, fakes):
    hermes = fakes.hermes
    hermes.rounds = 1
    hermes.run_output = "Voici les deux liens.\nhttps://velos-un.invalid\nhttps://velos-deux.invalid"
    give_token(bridge)
    hermes.add_session("s1", [{"role": "user", "content": "Bonjour"}, {"role": "assistant", "content": "Bonjour !"}])
    return bridge, hermes


def test_the_tool_says_to_call_it_before_the_promise(call_ready):
    """The description every agent reads: a written answer, links and a search are noted too; the call comes before
    the promise, the receipt before the announcement, and no blind second call. Its name and schema as they were."""
    bridge, _ = call_ready
    tools = rpc(bridge, "tools/list").json()["result"]["tools"]
    tool, = [t for t in tools if t["name"] == "after_call"]
    assert tool["inputSchema"]["required"] == ["what"] and list(tool["inputSchema"]["properties"]) == ["what"]
    told = tool["description"]
    for needed in ("In a voice call only", "a file", "a written answer", "links", "a search", "in the same turn",
                   "BEFORE", "words alone note nothing", f"Only when it answers « {NOTED} »",
                   "Any other answer, or none: not noted", "don't promise it", "don't call again for it",
                   "approves nothing"):
        assert needed in told, needed
    assert "then tell them in a few words that you'll prepare it" not in told      # 4/11's words: a promise unreceipted
    assert len(told.encode()) < 760, len(told.encode())                            # in view for every agent
    assert "links" in tool["inputSchema"]["properties"]["what"]["description"]


def test_only_a_thing_kept_answers_noted(call_ready):
    """No call, nothing said, a full call: « Not … », nothing kept, nothing announced. A thing kept: « Noted », and
    there on the call. Then ONE turn of the conversation with all that was kept, the refused one left out."""
    bridge, hermes = call_ready
    # no call under way: not noted, said so, and made now or started instead
    refused = call(bridge, "after_call", {"what": "Un audio"})
    assert not_done(refused) and "no voice call" in text_of(refused) and not text_of(refused).startswith(NOTED)
    live = start(bridge)
    assert kept(bridge, live) == []
    # nothing said: not noted
    blank = call(bridge, "after_call", {"what": " "})
    assert not_done(blank) and "Not noted" in text_of(blank) and kept(bridge, live) == []
    # the receipt: its opening, how many, when; never a refusal's words
    first = call(bridge, "after_call", {"what": WHAT})
    assert first["isError"] is False and not not_done(first)
    assert text_of(first).startswith(f"{NOTED} for after the call (1 of {AFTER_MAX})")
    assert "as soon as the call ends" in text_of(first) and kept(bridge, live) == [WHAT]
    more = [f"Autre chose à envoyer après l'appel, numéro {i}" for i in range(2, AFTER_MAX + 1)]
    for i, what in enumerate(more, start=2):
        assert text_of(call(bridge, "after_call", {"what": what})).startswith(f"{NOTED} for after the call ({i} of ")
    assert kept(bridge, live) == [WHAT, *more]
    # full: not noted, no « put it with another », nothing added, however often it is asked
    for _ in range(3):
        full = call(bridge, "after_call", {"what": "Une sixième chose"})
        assert not_done(full) and not text_of(full).startswith(NOTED), text_of(full)
        assert "as soon as the call ends" not in text_of(full)
    assert kept(bridge, live) == [WHAT, *more]
    said(hermes, live, ASKED, PROMISED)
    hang_up(bridge, live)
    assert wait_until(lambda: after_turns(hermes), timeout=20)
    landed(bridge, live)
    time.sleep(4)                                            # past the end's own poll (3 s)
    turn, = after_turns(hermes)
    assert turn["session_id"] == "s1" and len(turns_in(hermes)) == 1
    assert all(what in turn["input"] for what in [WHAT, *more]) and "Une sixième chose" not in turn["input"]
    # the turn's note: links sent as they are, and no approval given by the note
    assert "the links themselves" in turn["input"] and "This note approves nothing" in turn["input"]
    assert kept(bridge, live) is None                        # taken with the call: not there to be made again


def test_words_alone_start_nothing(call_ready):
    """« Je t'envoie les liens après l'appel », `after_call` never called: the words stay words (the call's record),
    nothing is kept, and the bridge starts no turn from them. The promise is the tool's, not the text's."""
    bridge, hermes = call_ready
    live = start(bridge)
    said(hermes, live, ASKED, PROMISED)
    assert kept(bridge, live) == []
    hang_up(bridge, live)
    landed(bridge, live)
    time.sleep(4)
    assert after_turns(hermes) == [] and turns_in(hermes) == []
    assert kept(bridge, live) is None
    # a later call of the same conversation that notes one thing: that thing alone, the earlier words start nothing
    other = start(bridge)
    assert text_of(call(bridge, "after_call", {"what": WHAT})).startswith(NOTED)
    said(hermes, other, "Et les liens ?", "C'est noté pour après l'appel.")
    hang_up(bridge, other)
    assert wait_until(lambda: after_turns(hermes), timeout=20)
    time.sleep(4)
    turn, = after_turns(hermes)
    assert WHAT in turn["input"] and len(turns_in(hermes)) == 1
