"""The agent answers « Merci ! » with an emoji and no words: a reaction for an app that draws them (`reply_react`), the
emoji as its words for one from before (1.3, 1.3.1), which showed no answer at all; and an answer for the quick talk."""
import json

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
import test_rooms as rooms
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send

HEART = "❤️"


@pytest.fixture
def thanked(bridges, fakes):
    """A bridge whose agent answers everything with a heart."""
    calls = []

    def reply(body):
        if not any(t["function"]["name"] == "respond" for t in body.get("tools") or []):
            return {"content": "Title"}
        calls.append(body)
        return {"tool_calls": [{"index": 0, "id": "react1", "type": "function",
                                "function": {"name": "respond", "arguments": json.dumps({"emoji": HEART})}}]}

    model = MockOpenAI(reply).start()
    try:
        # (a group has two agents)
        yield _setup_rust_bridge(bridges, model.url, prepare=lambda b: rooms.three_agents(b.config, fakes)), calls
    finally:
        model.stop()


@pytest.mark.parametrize("reacts", [True, False])
def test_in_a_conversation(thanked, reacts):
    b, calls = thanked
    thread = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
    assert send(b, thread, "thanks_001", "Merci !", **({"reply_react": 1} if reacts else {})).is_success
    assert wait_until(lambda: calls and not page(b, thread)["pending"]["run"], timeout=25)
    items = page(b, thread, reply_react=1)["items"]
    if reacts:
        assert [i["reactions"][0]["emoji"] for i in items] == [HEART]
    else:
        assert [(i["role"], i["text"]) for i in items] == [("person", "Merci !"), ("agent", HEART)]
        assert not any("reactions" in i for i in items)
    assert "bip:reacts" not in json.dumps(calls[0]["messages"])
    # the quick talk follows its message to that answer (Android opened the app after 30 s: « running » without end)
    state = b.get(f"/v1/threads/{thread}/sends/thanks_001", headers=AUTH, params={"agent": "wellness"}).json()
    assert (state["state"], state["reply"]["text"], state["next"]) == ("reply", HEART, None), state
    assert state["reply"]["id"] == items[-1]["id"]


@pytest.mark.parametrize("reacts", [True, False])
def test_in_a_group(thanked, reacts):
    b, calls = thanked
    room = rooms.room_of(b, "wellness", "coach")["id"]
    body = {"text": "@wellness Merci !", "client_id": "thanks_002", **({"reply_react": 1} if reacts else {})}
    assert b.post(f"/v1/threads/room:{room}/messages", headers=AUTH, json=body).is_success
    assert wait_until(lambda: calls and rooms.quiet(b, room), timeout=25)
    items = rooms.messages(b, room, reply_react=1)["items"]
    if reacts:
        assert [i["reactions"][0]["emoji"] for i in items] == [HEART]
    else:
        assert [i["text"] for i in items] == ["@wellness Merci !", HEART] and "reactions" not in items[0]
