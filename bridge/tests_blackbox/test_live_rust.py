"""A Live call from the Android screen. Only the OpenAI endpoint is fake."""
import json
import sqlite3
import threading
import time
from pathlib import Path

import pytest

from bbkit.common import AUTH, read_sse
from bbkit.servers import wait_until
from test_live_after_recovery import hang_up, noted, records, recaps
from test_rust_agent_122_parity import MockOpenAI, _persistent_messages, _setup_rust_bridge
from test_threads_send import page, send

ASK = "Send me a list of fruit after the call."
PROMISE = "I will send you the list after the call."
NOTE = "Write a list of three fruits in English."
RESULT = "Apples, pears and peaches."
TOOL = "mcp__bipagents__after_call"


@pytest.mark.parametrize("when", [
    "first", "no_brief", "noted", "unnoted", "unnoted_silent", "streaming", "heard",
    "before_tool", "before_tool_with_id", "brief_write_error", "warm_in_flight",
])
def test_android_hangup(bridges, when):
    unnoted = when.startswith("unnoted")
    release = threading.Event()
    entered = threading.Event()
    timed_out = threading.Event()
    closing, receipt, tools = [], [], []

    def pause():
        entered.set()
        if not release.wait(15):
            timed_out.set()

    def respond(body):
        last = _persistent_messages(body["messages"])[-1]
        text = last.get("content") or ""
        if "<!--bip:warm" in text:
            if when == "warm_in_flight":
                pause()
            return {"content": "OK"}
        if "<!--bip:after-call" in text:
            closing.append(text)
            return {"content": "[SILENT]" if when == "unnoted_silent" else RESULT}
        if last["role"] == "tool":
            receipt.append(text)
            if when == "streaming":
                pause()
            if when == "heard":
                return {"parts": [PROMISE], "after_first_chunk": pause}
            return {"content": PROMISE}
        if ASK in text:
            tools.extend(t["function"]["name"] for t in body["tools"])
            if unnoted:
                return {"content": PROMISE}
            if when == "before_tool":
                pause()
            tool = {"index": 0, "id": "fruit", "type": "function",
                    "function": {"name": TOOL, "arguments": json.dumps({"what": NOTE})}}
            if when == "before_tool_with_id":
                # During silence the native stream need not have sent a run id yet.
                return {"parts": ["One moment."], "after_first_chunk": pause, "tool_calls": [tool]}
            return {"tool_calls": [tool]}
        return {"content": "Hello."}

    model = MockOpenAI(respond).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url)
        assert bridge.get("/health").json()["engine"] == "rust"
        agent = {"agent": "wellness"}
        thread = bridge.get("/v1/threads/main", headers=AUTH, params=agent).json()["id"]
        params = dict(agent)
        if when not in ("first", "no_brief"):
            sent = send(bridge, thread, "initial-conversation", "Hello").json()
            with bridge.stream("GET", f"/v1/runs/{sent['run_id']}/events?agent=wellness", headers=AUTH) as response:
                read_sse(response)
            params["session"] = sent["tip"]
        brief = (bridge.get("/v1/live/brief", headers=AUTH, params=params).json() if when != "no_brief"
                 else {"session": None, "text": "<!--bip:now today-->"})
        if when == "first":
            assert brief["session"]  # existing phones use only this to decide whether to hang up
        body, now = brief["text"].rsplit("<!--bip:now ", 1)
        prelude = ("<!--bip:now " + now + "\n<!--bip:live\n" + body.strip().replace("-->", "→")
                   + "\n\nCall after_call before promising. End your goodbye with <!--bip:end-->")
        start = bridge.post("/v1/live/calls/start", headers=AUTH,
                            json={**agent, "session": brief["session"], "prelude": prelude}).json()
        live = start["live_session"]
        session = brief["session"] or start.get("session")
        assert session and session != live
        if when == "warm_in_flight":
            # Keep the scratch session in flight through the real turn and hang-up.
            assert entered.wait(10)
        with bridge.stream("POST", "/v1/live/turns", headers=AUTH,
                           json={**agent, "live_session": live, "text": prelude + "\n\n" + ASK,
                                 "attachments": []}) as response:
            assert response.status_code == 200
            if when in ("streaming", "heard", "before_tool", "before_tool_with_id"):
                assert entered.wait(10)
                # The last reply has not finished yet. Android leaves the run going.
                run = None
                if when != "before_tool":
                    for line in response.iter_lines():
                        if line.startswith("data: ") and "run_id" in line:
                            data = json.loads(line[6:])
                            if when != "heard" or PROMISE in data.get("delta", ""):
                                run = data["run_id"]
                                break
                    assert run and not timed_out.is_set()
                end = {"started_at": time.time() - 5}
                if run:
                    end["run_id"] = run
                hang_up(bridge, live, session, **end)
                assert wait_until(lambda: any(r["working"] for r in records(bridge, live, session)), timeout=5)
                hang_up(bridge, live, session, **end)  # retry while waiting for the same turn
                if when == "before_tool_with_id":
                    # The next call is already open when the first one's tool arrives.
                    other = bridge.post("/v1/live/calls/start", headers=AUTH,
                                        json={**agent, "session": session}).json()["live_session"]
                release.set()
            else:
                events = read_sse(response)
                assert PROMISE in "".join(d["delta"] for e, d in events if e == "assistant.delta")
                assert noted(bridge, live) == ([] if unnoted else [NOTE])
                if when == "brief_write_error":
                    # Simulate an unavailable recap directory after the tool receipt.
                    (bridge.state_dir / "call-recaps" / "wellness" / f"{session}.txt").mkdir(parents=True)
                hang_up(bridge, live, session, started_at=time.time() - 5)
        assert not timed_out.is_set()
        assert TOOL in tools
        assert wait_until(lambda: closing, timeout=12)
        if when == "warm_in_flight":
            assert not timed_out.is_set()
            release.set()
        assert len(closing) == 1 and ASK in closing[0] and PROMISE in closing[0], closing
        if not unnoted:
            assert len(receipt) == 1 and "Noted for after the call" in receipt[0], receipt
            assert NOTE in closing[0]
        else:
            assert not receipt and "Pending notes:\n(none)" in closing[0]
        if when == "before_tool_with_id":
            assert noted(bridge, other) == []
            hang_up(bridge, other, session)
            assert wait_until(lambda: noted(bridge, other) is None, timeout=5)
            assert not records(bridge, other, session)
        if when != "brief_write_error":
            assert PROMISE in recaps(bridge, session)
        if when == "unnoted_silent":
            assert wait_until(lambda: bridge.logged("after the call: silent"), timeout=12)
            assert all(i.get("text") not in (RESULT, "[SILENT]") for i in page(bridge, thread)["items"])
        else:
            assert wait_until(lambda: any(i.get("text") == RESULT for i in page(bridge, thread)["items"]), timeout=12)
        items = page(bridge, thread)["items"]
        record, = [i["call"] for i in items if i["kind"] == "call"]
        assert record["id"] == live and not record["working"]
        assert record["lines"][0] == {"role": "user", "text": ASK}
        assert record["lines"][-1] == {"role": "assistant", "text": PROMISE}
        if when == "first":
            # A second launch from outside the chat must continue the same thread.
            again = bridge.get("/v1/live/brief", headers=AUTH, params=agent).json()
            assert again["session"] == session
            second = bridge.post("/v1/live/calls/start", headers=AUTH,
                                 json={**agent, "session": session, "prelude": prelude}).json()["live_session"]
            assert second != live
            with bridge.stream("POST", "/v1/live/turns", headers=AUTH,
                               json={**agent, "live_session": second, "text": prelude + "\n\n" + ASK}) as response:
                read_sse(response)
            assert noted(bridge, second) == [NOTE]
            hang_up(bridge, second, session, started_at=time.time() - 5)
            assert wait_until(lambda: sum(i.get("text") == RESULT for i in page(bridge, thread)["items"]) == 2,
                              timeout=12)
            assert {i["call"]["id"] for i in page(bridge, thread)["items"] if i["kind"] == "call"} == {live, second}
            assert len(closing) == 2
    finally:
        release.set()
        model.stop()


@pytest.mark.parametrize("failure", ["input", "reply", "call", "result", "locked", "provider"])
def test_live_failure_is_safe_to_read_aloud(bridges, failure):
    """Old phones read the error string verbatim. Keep the event and the run id."""
    requests = []

    def respond(body):
        if "About to be shown:" in str(body["messages"][-1]["content"]):   # an English promise to French words, checked
            return {"content": "KEEP"}
        requests.append(body["messages"])
        if len(requests) == 1:
            if failure == "provider":
                return {"http_status": 401}
            if failure in ("call", "result"):
                return {"tool_calls": [{"index": 0, "id": "fruit", "type": "function",
                                        "function": {"name": TOOL, "arguments": json.dumps({"what": NOTE})}}]}
        return {"content": PROMISE}

    model = MockOpenAI(respond).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url)
        agent = {"agent": "wellness"}
        live = bridge.post("/v1/live/calls/start", headers=AUTH, json=agent).json()["live_session"]
        path = Path(bridge.config["hermes"]["home"]) / "profiles/wellness/state.db"
        conditions = {
            "input": "NEW.role='user'",
            "reply": "NEW.role='assistant' AND NEW.tool_calls IS NULL",
            "call": "NEW.role='assistant' AND NEW.tool_calls IS NOT NULL",
            "result": "NEW.role='tool'",
        }

        def turn(text):
            with bridge.stream("POST", "/v1/live/turns", headers=AUTH,
                               json={**agent, "live_session": live, "text": text}) as response:
                assert response.status_code == 200
                return read_sse(response)

        with sqlite3.connect(path) as db:
            if failure == "locked":
                db.execute("BEGIN IMMEDIATE")
            elif failure in conditions:
                db.execute(f"CREATE TRIGGER reject_write BEFORE INSERT ON messages WHEN {conditions[failure]} "
                           "BEGIN SELECT RAISE(FAIL, 'test write refused'); END")
            # The hidden instructions must not decide the language of the spoken error.
            events = turn("<!--bip:live\nPlease write that down for me and check the time today.-->\n"
                          "Envoie-moi une liste de fruits après notre appel.")
        assert len(requests) == (0 if failure in ("input", "locked") else 1)
        assert noted(bridge, live) == ([NOTE] if failure == "result" else [])
        assert events[-1][0] == "run.failed", events
        end = events[-1][1]
        assert end["run_id"] and end["status"] == "failed"
        # After the tool may have acted, never « couldn't save that »: the person would repeat it.
        assert end["error"] == ("Je n’ai pas pu répondre." if failure in ("provider", "call", "result")
                                else "Je n’ai pas pu enregistrer ça.")
        assert not any(e == "assistant.completed" for e, _ in events)
        if failure in ("call", "result"):
            assert any(e == "tool.started" for e, _ in events) == (failure == "result")
            with sqlite3.connect(path) as db:
                db.execute("DROP TRIGGER reject_write")
            assert turn("Merci.")[-1][0] == "assistant.completed"
            # Replay must never leave the provider with a call missing its result.
            history = requests[-1]
            ids = [t["id"] for m in history for t in m.get("tool_calls", [])]
            assert ids == [m["tool_call_id"] for m in history if m["role"] == "tool"]
            assert ids == (["fruit"] if failure == "result" else [])
            assert noted(bridge, live) == ([NOTE] if failure == "result" else [])
    finally:
        model.stop()
