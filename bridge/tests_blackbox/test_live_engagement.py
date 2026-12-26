"""1.3, a Live call's « je t'envoie les liens après l'appel » (Alex 10/12: said, then nothing in the conversation).

One turn of the original conversation reviews the transcript and any notes together.
The bridge never decides from the words whether there was a promise.

- its description takes a written answer, links and a search too, and says to call it before the promise;
- only a thing kept answers « Noted » (the receipt the apps' call rules name, LiveLines `speakRule` / `SPEAK_RULE`);
  every other answer opens as a refusal does (« Not … », tool_answers.rs) and keeps nothing;
- a silent answer leaves no message or notification.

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


def test_empty_call_never_starts_a_turn(call_ready):
    bridge, hermes = call_ready
    live = start(bridge)
    said(hermes, live)
    hang_up(bridge, live)
    assert wait_until(lambda: not (bridge.state_dir / "live-calls" / "open.json").exists())
    hang_up(bridge, live)
    time.sleep(1)
    assert not turns_in(hermes)


@pytest.mark.parametrize("reply,noted,restart", [
    (PROMISED, False, False),
    (PROMISED, True, False),
    (PROMISED, False, True),
    ("Je ne t'enverrai rien.", False, False),
    ("Il fait beau.", False, False),
    ("Paul a dit « Je t'envoie les liens après l'appel ».", False, False),
    ("Si tu confirmes, je t'enverrai les liens.", False, False),
])
def test_one_review_in_the_original_conversation(bridge, fakes, monkeypatch, reply, noted, restart):
    """Simulate Hermes persisting the hidden input and final reply, including silence, on completion."""
    from test_notifications_journal import journal
    from test_threads import get, texts
    from test_threads_more import main_session

    give_token(bridge)
    main_session(fakes, [{"role": "user", "content": "Bonjour"}])
    hermes = fakes.hermes
    hermes.rounds = 1
    links = ["https://velos-un.invalid", "https://velos-deux.invalid"]
    owed = reply == PROMISED
    hermes.run_output = "\n".join(links) if owed else "[SILENT]"
    original = hermes._runs

    async def persist(seen, agent, parts, method):
        response = await original(seen, agent, parts, method)
        if method == "GET" and len(parts) == 3 and response.status_code == 200:
            result = json.loads(response.body)
            if result.get("status") == "completed" and result.get("output"):
                run = hermes.started[parts[2]]
                session = run["session_id"]
                hermes.messages[agent, session].extend([
                    {"role": "user", "content": run["input"]},
                    {"role": "assistant", "content": result["output"]},
                ])
                hermes.sessions[agent][session]["message_count"] += 2
        return response

    monkeypatch.setattr(hermes, "_runs", persist)

    def timeline():
        return get(bridge, "/v1/threads/main/timeline", agent="wellness")

    before = timeline()
    sid = "api_main"
    live = start(bridge, sid)
    if noted:
        hermes.start_busy = 1  # retry a rejected start with the same idempotency key
        assert not call(bridge, "after_call", {"what": WHAT})["isError"]
    if restart:
        from test_live_after_recovery import hang_up as end_running, records
        said(hermes, live, ASKED)
        end_running(bridge, live, sid, run_id="run_l1")
        assert wait_until(lambda: any(r["working"] for r in records(bridge, live, sid)), timeout=20)
        bridge.restart()
    said(hermes, live, ASKED, reply)
    hermes.messages["", live].insert(1, {"role": "tool", "content": "private tool payload"})
    hang_up(bridge, live, sid)
    landed(bridge, live, sid)
    expected = "after the call: made" if owed else "after the call: silent"
    assert wait_until(lambda: bridge.logged(expected), timeout=20)
    if restart:
        bridge.restart()
    hang_up(bridge, live, sid)
    time.sleep(1)
    turn, = turns_in(hermes, sid)
    assert after_turns(hermes) == [turn] and turn["status"] == "completed"
    attempts = hermes.seen("/v1/runs", "POST")
    keys = [r.header("Idempotency-Key") for r in attempts]
    assert len(keys) == 1 + int(noted) and len(set(keys)) == 1 and keys[0].startswith("bip-live-")
    prompt = turn["input"]
    assert reply in prompt and ASKED in prompt and prompt.count(WHAT) == int(noted)
    assert ("[SILENT]" in prompt) != noted and "private tool payload" not in prompt
    assert "mcp__bipagents__after_call" in turn["model_options"]["closed_tools"]
    after = timeline()
    assert after["thread"]["id"] == before["thread"]["id"]
    shown = "\n".join(t or "" for t in texts(after))
    assert "[SILENT]" not in shown and "bip:after-call" not in shown
    assert all(shown.count(link) == int(owed) for link in links)
    assert len(journal(bridge)) == int(owed)
    assert all(n["c"] == before["thread"]["id"] for n in journal(bridge))


@pytest.mark.parametrize("model,level,expected", [
    ("glm-5.3-flash", "low", {"enabled": True, "effort": "medium"}),
    ("glm-5.3-flash", "high", None),
    ("other", "high", None),
])
def test_noted_work_keeps_task_reasoning_and_closes_after_call(call_ready, model, level, expected):
    bridge, hermes = call_ready
    folder = bridge.home / ".hermes" / "profiles" / "wellness"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "config.yaml").write_text(f"model:\n  provider: custom\n  default: {model}\n"
                                         f"  base_url: https://api.eurouter.ai/api/v1\nagent:\n  reasoning_effort: {level}\n")
    live = start(bridge)
    assert not call(bridge, "after_call", {"what": WHAT})["isError"]
    said(hermes, live, ASKED, PROMISED)
    hang_up(bridge, live)
    assert wait_until(lambda: bridge.logged("after the call: made"), timeout=20)
    turn, = after_turns(hermes)
    assert turn["model_options"].get("reasoning") == expected
    assert "mcp__bipagents__after_call" in turn["model_options"]["closed_tools"]


@pytest.mark.parametrize("status,code,deleted", [
    (404, "not_found", True), (410, "gone", True), (409, "not_found", True),
    (409, "session_busy", False), (503, "storage_unavailable", False),
])
def test_deleted_conversation_ends_the_reservation_but_temporary_refusals_keep_it(call_ready, status, code, deleted):
    from starlette.responses import JSONResponse

    bridge, hermes = call_ready

    def refuse(seen):
        if seen.method == "POST" and seen.path == "/v1/runs":
            return JSONResponse({"error": {"code": code}}, status_code=status)

    hermes.override = refuse
    live = start(bridge)
    assert not call(bridge, "after_call", {"what": WHAT})["isError"]
    said(hermes, live, ASKED, PROMISED)
    hang_up(bridge, live)
    assert wait_until(lambda: bridge.logged("after the call: not run"), timeout=20)
    path = bridge.state_dir / "live-calls" / "open.json"
    if not deleted:
        entry, = json.loads(path.read_text())["closing"]
        assert entry["live_session"] == live and entry["attempts"] == 1 and entry["retry_at"] > time.time()
    else:
        assert bridge.logged("after the call: not run")[0]["why"] == "the conversation is gone"
        assert not path.exists(), "a deleted conversation must not get a new retry generation"
        bridge.restart()
        hang_up(bridge, live)
        assert wait_until(lambda: bridge.logged("live call already recorded"))
        assert not path.exists()
    assert len(hermes.seen("/v1/runs", "POST")) == 1


def test_repeated_ends_waiting_for_a_busy_conversation_share_one_reservation(call_ready):
    import threading
    from bbkit.common import sse
    from bbkit.fakes import CLOSE

    bridge, hermes = call_ready
    release = threading.Event()
    hermes.runs["busy"] = [sse("run.started", run_id="busy"), release,
                           sse("run.completed", run_id="busy", output="OK"), CLOSE]
    try:
        watched = bridge.post("/v1/watch", headers=AUTH,
                              json={"agent": "wellness", "run_id": "busy", "session_id": "s1"})
        assert watched.status_code == 200 and wait_until(lambda: hermes.event_requests)
        live = start(bridge)
        said(hermes, live, ASKED, PROMISED)
        hang_up(bridge, live)
        assert wait_until(lambda: bridge.logged("live call put in its conversation"))
        hang_up(bridge, live)
        assert wait_until(lambda: bridge.logged("live call already recorded"))
        assert len(bridge.logged("live call put in its conversation")) == 1
        assert not after_turns(hermes)
        book = json.loads((bridge.state_dir / "live-calls" / "open.json").read_text())
        assert [c["live_session"] for c in book["closing"]] == [live]
    finally:
        release.set()
    assert wait_until(lambda: bridge.logged("after the call: made"), timeout=20)
    time.sleep(3)
    assert len(after_turns(hermes)) == 1
