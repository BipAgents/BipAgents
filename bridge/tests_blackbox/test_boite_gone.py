"""The Boîte is gone in 1.2 (Alex 28/11 and 29/11, passation-pro/liste-1-2.md): what lived only there shows in the
conversation of the agent concerned, and the exchange between agents keeps only its line.

- The place's own cards (space, suggestions, a relative's rules: card_place.rs `MAIN_ONLY`) show in their agent's main
  conversation; a space card's answer keeps what it freed as the line under it (« 230 Mo libérés »).
- A turn that starts by writing to another agent gets no first word of the app's (« J'écris à un autre agent… »):
  its exchange's line says it (threads/layout.rs)."""
import json

from bbkit.common import AUTH


def get(bridge, path, **params):
    answer = bridge.get(path, headers=AUTH, params={"agent": "wellness", **params})
    assert answer.status_code == 200, answer.text
    return answer.json()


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

