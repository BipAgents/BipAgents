"""The card under an answer about the app (bridge-rs open_screen.rs; Alex 24/12: « On peut se connecter à Gmail ? » opened
the calendar), the engine's own turn end to end: the agent reads `app_help`, the page then has one `open_screen` item under
its reply; the help gives it no way in words when a card opens it; the call only lists the screens this place has."""
import json

import pytest

from bbkit.common import AUTH, last_message
from test_empty_sessions import idle
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send


@pytest.mark.parametrize("asked", [{"screen": "tools.mail"}, {"screen": "tools.google_calendar"}, {}])
def test_the_tool_asked_about_opens_under_the_reply(bridges, asked):
    seen = []

    def model(body):
        if not body.get("stream"):
            return {"content": "Gmail"}
        if last_message(body)["role"] != "tool":
            seen.append(next(t["function"] for t in body["tools"] if t["function"]["name"].endswith("app_help")))
            call = {"name": seen[0]["name"], "arguments": json.dumps({"topic": "apps_tools", "lang": "fr"} | asked)}
            return {"tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": call}]}
        seen.append(str(last_message(body)["content"]))
        return {"content": "Oui, dans « Tes boîtes mail » ; ton agenda est dans « Calendrier iPhone »."}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        assert send(b, root, "gmail-question", "On peut se connecter à Gmail ?").status_code == 200
        idle(b, root)
        items = page(b, root)["items"]
    finally:
        fake.stop()
    schema, answer = seen[0], seen[1]
    screens = schema["parameters"]["properties"]["screen"]["enum"]
    assert "tools.notion" in screens and "tools.google_calendar" not in screens   # off on this place
    assert "shows the card" in answer and "Where" not in answer and "⊞+" not in answer
    cards = [i for i in items if i["kind"] == "open_screen"]
    assert [(c["screen"], c["text"]) for c in cards] == [("tools.mail", "Tes boîtes mail")]
    assert items.index(cards[0]) == len(items) - 1
