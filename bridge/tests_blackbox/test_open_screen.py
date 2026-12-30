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


@pytest.mark.parametrize("asked, calls, reply, section", [
    # told from what the bridge put beside the message, no tool called
    ("C'est quand l'anniversaire de Marc Delorme ?", [], "Le 14 mars. Tu veux que je te le rappelle ?", "dates"),
    # told from a page read
    ("Il aime quoi déjà ?", [("notebook_read", {"page": "Marc Delorme"})], "Les vinyles de soul, et il est végétarien.", "tastes"),
    # the page used for something else, or something done in the turn: no card
    ("Marc Delorme vient dîner, je fais quoi ?", [("notebook_read", {"page": "Marc Delorme"})],
     "Il est végétarien : risotto aux champignons, tarte à la courge ou curry de pois chiches, avec une salade et une mousse.", None),
    ("Marc Delorme a changé de date", [("notebook_write", {"page": "Marc Delorme", "section": "dates", "facts": ["Fête : 25 avril"]})],
     "C'est noté : anniversaire le 14 mars, fête le 25 avril.", None),
])
def test_a_reply_that_tells_a_page_of_the_carnet_opens_it(bridges, asked, calls, reply, section):
    def model(body):
        if not body.get("stream"):
            return {"content": "Marc"}
        done = sum(m["role"] == "tool" for m in body["messages"])
        if done < len(calls):
            name, arguments = calls[done]
            name = next(t["function"]["name"] for t in body["tools"] if t["function"]["name"].endswith(name))
            return {"tool_calls": [{"index": 0, "id": f"c{done}", "type": "function", "function": {"name": name, "arguments": json.dumps(arguments)}}]}
        return {"content": reply}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        assert b.patch("/v1/notebook/settings", json={"language": "fr"}, headers=AUTH).status_code == 200
        made = b.post("/v1/notebook/page", json={"kind": "person", "title": "Marc Delorme"}, headers=AUTH).json()
        rev = made["rev"]
        for name, text in [("dates", "- Anniversaire : 14 mars"), ("tastes", "- Végétarien\n- Fan de vinyles de soul")]:
            put = b.put("/v1/notebook/section", json={"path": made["path"], "section": name, "text": text, "rev": rev}, headers=AUTH)
            assert put.status_code == 200, put.text
            rev = put.json()["rev"]
        root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        assert send(b, root, "carnet-question", asked).status_code == 200
        idle(b, root)
        items = page(b, root)["items"]
        cards = [i for i in items if i["kind"] == "open_screen"]
        if section is None:
            assert cards == []
            return
        assert [(c["screen"], c["text"], c["page"]["path"], c["page"]["section"]) for c in cards] == [
            ("carnet.page", "Marc Delorme", "Personnes/Marc Delorme.md", section)]
        kinds = [i["kind"] for i in items if i["kind"] != "tool"]
        assert kinds == ["message", "message", "open_screen"] + ["carnet_line"] * bool(calls), kinds
        # erased: the card goes with its page
        assert b.delete("/v1/notebook/page", params={"path": made["path"]}, headers=AUTH).status_code == 200
        assert not [i for i in page(b, root)["items"] if i["kind"] == "open_screen"]
    finally:
        fake.stop()
