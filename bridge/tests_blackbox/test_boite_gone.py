"""The Boîte is gone in 1.2 (Alex 28/11 and 29/11, passation-pro/liste-1-2.md): what lived only there shows in the
conversation of the agent concerned, and the exchange between agents keeps only its line.

- The place's own cards (space, suggestions, a relative's rules: card_place.rs `MAIN_ONLY`) show in their agent's main
  conversation; a space card's answer keeps what it freed as the line under it (« 230 Mo libérés »).
- A turn that starts by writing to another agent gets no first word of the app's (« J'écris à un autre agent… »):
  its exchange's line says it (threads/layout.rs)."""
import json
import time

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_storage import FIVE_GB, approve, offer, podcasts, space_cards


def get(bridge, path, **params):
    answer = bridge.get(path, headers=AUTH, params={"agent": "wellness", **params})
    assert answer.status_code == 200, answer.text
    return answer.json()


def test_a_space_card_shows_in_the_main_conversation_and_its_answer_says_what_it_freed(bridges, fakes):
    fakes.hermes.v0225 = True
    fakes.hermes.add_session("api_main", [{"role": "user", "content": "Bonjour"}, {"role": "assistant", "content": "Salut"}],
                             title="Bot Chat", last_active=10, started_at=1)
    bridge = bridges.new().start()
    main = get(bridge, "/v1/threads/main")["id"]
    podcasts(bridge, 20)
    offer(bridge, int(FIVE_GB * 0.81))
    bridge.post("/v1/storage/measure", headers=AUTH)
    [card] = space_cards(bridge)

    def waiting():
        return [a for a in get(bridge, f"/v1/threads/{main}/timeline")["pending"]["approvals"] or []
                if a["run_id"] == card["run_id"]]

    assert wait_until(waiting, timeout=10), "the space card in Wellness's main conversation"
    assert approve(bridge, card, "keep_last:5").status_code == 200
    items = get(bridge, f"/v1/threads/{main}/timeline")["items"]
    answered = [i for i in items if i["kind"] == "approval" and i["approval"]["run_id"] == card["run_id"]]
    assert answered, [i["kind"] for i in items]
    result = answered[0]["approval"]["result"]
    assert result in ("15 Ko libérés", "15 KB freed"), result
    assert not waiting()
    time.sleep(3)   # (a resumed turn starts within 2 s, card_place.rs RESUME_GATHER)
    assert not fakes.hermes.seen("/v1/runs", "POST"), "its route did it: no turn of the agent's after it"


def test_a_turn_that_starts_by_writing_to_another_agent_gets_no_first_word_of_the_apps(bridges, fakes):
    fakes.hermes.v0225 = True
    call = lambda cid, name, args: {"role": "assistant", "content": "", "tool_calls": [  # noqa: E731
        {"id": cid, "function": {"name": name, "arguments": json.dumps(args)}}]}
    result = lambda cid, name: {"role": "tool", "content": "ok", "tool_call_id": cid, "tool_name": name}  # noqa: E731
    fakes.hermes.add_session("api_main", [
        {"role": "user", "content": "Demande à Coach mon plan"},
        call("c0", "mcp__bipagents__message_agent", {"target": "bip/coach", "message": "Le plan ?"}),
        result("c0", "mcp__bipagents__message_agent"),
        {"role": "assistant", "content": "Coach dit : 3 séances."},
        {"role": "user", "content": "Et la météo ?"},
        call("c1", "weather", {"city": "Lyon"}), result("c1", "weather"),
        {"role": "assistant", "content": "Soleil."},
    ], title="Bot Chat", last_active=10, started_at=1)
    bridge = bridges.new().start()
    main = get(bridge, "/v1/threads/main")["id"]
    items = get(bridge, f"/v1/threads/{main}/timeline")["items"]
    tools = {(i.get("tool") or {}).get("name"): i for i in items if i["kind"] == "tool"}
    assert "ack" not in (tools["mcp__bipagents__message_agent"].get("layout") or {}), tools
    assert tools["weather"]["layout"]["ack"] == {"line": tools["weather"]["id"], "index": 0}, "another call keeps it"


def test_the_time_zone_question_after_a_trip_is_a_card_in_the_agents_main_conversation(bridges, fakes):
    """The Boîte's « Tu es maintenant à l'heure de Tokyo… » (dates/mod.rs): a card of the bridge in the main
    conversation of the agent whose routine comes first; « Oui » moves the routines, the card goes."""
    fakes.hermes.v0225 = True
    fakes.hermes.add_session("api_main", [{"role": "user", "content": "Bonjour"}, {"role": "assistant", "content": "Salut"}],
                             title="Bot Chat", last_active=10, started_at=1)
    bridge = bridges.new().start()
    main = get(bridge, "/v1/threads/main")["id"]
    made = bridge.post("/v1/agents/wellness/routines", headers=AUTH,
                       json={"name": "Point du matin", "schedule": "every day at 7:30", "prompt": "Résume mes e-mails."})
    assert made.status_code in (200, 201), made.text
    assert bridge.put("/v1/time/device", headers=AUTH, json={"time_zone": "Europe/Paris"}).status_code == 200
    moved = bridge.put("/v1/time/device", headers=AUTH, json={"time_zone": "Asia/Tokyo"}).json()
    assert moved["question"] is not None, moved

    def waiting():
        return [a for a in get(bridge, f"/v1/threads/{main}/timeline")["pending"]["approvals"] or []
                if a["run_id"].startswith("bip-time-")]

    assert wait_until(waiting, timeout=10), "the question in Wellness's main conversation"
    [card] = waiting()
    assert card["choices"] == ["once", "deny"] and card["bip_time"]["to"] == "Asia/Tokyo", card
    answered = bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": card["run_id"],
                                                              "request_id": card["request_id"], "choice": "once"})
    assert answered.status_code == 200, answered.text
    after = bridge.get("/v1/time", headers=AUTH).json()
    assert after["question"] is None and after["routines_zone"] == "Asia/Tokyo", after
    assert wait_until(lambda: not waiting(), timeout=10)
