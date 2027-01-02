"""« Puis-je utiliser ton calendrier ? », then « Oui » (tool_asks.rs), on our engine: the turn goes on with the tool (1/1,
real models: told « on for you now », GLM and DeepSeek never found it and gave up; the engine listed a turn's tools once)."""
import json
import sys
import time

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_calendar import COPY
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="Linux black-box run only")
PEOPLE = {"contacts": [{"id": "c1", "name": "Hélène Martin", "phones": [{"label": "mobile", "value": "06 00 00 00 12"}]}]}


def call(name, arguments, wrapped):
    """The tool called by its name, or through the tool search's `tool_call` as models also do."""
    name, arguments = ("tool_call", {"name": name, "arguments": arguments}) if wrapped else (name, arguments)
    return {"tool_calls": [{"index": 0, "id": f"tc_{name[-8:]}", "type": "function",
                            "function": {"name": name, "arguments": json.dumps(arguments)}}]}


@pytest.mark.parametrize("wrapped", [False, True], ids=["by_name", "through_tool_call"])
@pytest.mark.parametrize("tool,copy,use,arguments,found", [
    ("calendar", COPY, "mcp__bipagents__calendar_list", {"from": "2026-10-22", "to": "2026-10-22"}, "Dentiste"),
    ("contacts", PEOPLE, "mcp__bipagents__contacts_search", {"query": "Hélène"}, "06 00 00 00 12"),
], ids=["calendar", "contacts"])
def test_the_turn_goes_on_with_the_tool_just_turned_on(bridges, tool, copy, use, arguments, found, wrapped):
    said, had = [], []

    def model(body):
        last = body["messages"][-1]
        here = [t["function"]["name"] for t in body.get("tools") or []]
        if last["role"] != "tool":
            if said or not here:
                return {"content": "OK"}
            had.append(use in here)
            return call("mcp__bipagents__ask_for_tool", {"tool": tool, "why": "Pour te répondre."}, wrapped)
        said.append(str(last["content"]))
        had.append(use in here)
        return call(use, arguments, wrapped) if len(said) == 1 else {"content": "Voilà."}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        sent = b.post("/v1/threads/main/messages", headers=AUTH,
                      json={"agent": "wellness", "client_id": "asks-a-tool-1", "text": "Regarde pour moi"})
        assert sent.status_code in (200, 201, 202), sent.text
        cards = lambda: [c for c in b.get("/v1/approvals", headers=AUTH).json()["items"] if c["run_id"].startswith("bip-tool-")]  # noqa: E731
        assert wait_until(cards, timeout=30), b.log_tail(20)
        # as the apps do it: the phone's permission given, the card's « Oui », then the first copy, a moment later
        [card] = cards()
        done = b.post(f"/v1/tools/requests/{card['request_id']}", headers=AUTH, json={"allow": True, "phone_ready": True})
        assert done.status_code == 200, done.text
        time.sleep(3)
        assert b.put(f"/v1/{tool}", json=copy, headers=AUTH).status_code == 200
        assert wait_until(lambda: len(said) == 2, timeout=30), (said, b.log_tail(20))
        assert "is on for you now" in said[0] and had == [False, True, True], (said, had)
        assert found in said[1], said
    finally:
        fake.stop()
