"""Daily ideas turned off in a conversation, on the native engine."""
import json

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge


def tool(name, **args):
    return {"tool_calls": [{"index": 0, "id": "tc_one", "type": "function",
                            "function": {"name": name, "arguments": json.dumps(args)}}]}


@pytest.mark.parametrize("answer", ["Oui", "Non", ""])
def test_a_free_form_refusal_needs_the_persons_own_yes(bridges, answer):
    def reply(body):
        if any(m["role"] == "tool" for m in body["messages"]):
            return {"content": "D’accord."}
        return {**tool("mcp__bipagents__daily_ideas_settings", action="offer_stop"), "content": "Premature confirmation."}

    model = MockOpenAI(reply).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url)
        assert bridge.patch("/v1/notebook/settings", headers=AUTH, json={"language": "fr"}).is_success
        agent = {"agent": "wellness"}
        thread = bridge.get("/v1/threads/main", params=agent, headers=AUTH).json()["id"]
        sent = bridge.post(f"/v1/threads/{thread}/messages", headers=AUTH, json={
            **agent, "client_id": "daily-001", "text": "Tes petites suggestions chaque matin, je m’en passerais bien."})
        assert sent.is_success, sent.text

        def questions():
            return bridge.get("/v1/threads/main/timeline", params=agent, headers=AUTH).json()["pending"]["questions"]

        def enabled():
            return bridge.get("/v1/proactive/ideas", headers=AUTH).json()["enabled"]

        assert wait_until(questions, timeout=10)
        [card] = questions()
        assert enabled()
        assert card["question"] == "Je désactive les idées du jour pour tous tes Bips ?"
        assert card["choices"] == ["Oui", "Non"]
        response = bridge.post("/v1/approve", headers=AUTH, json={
            **agent, "run_id": card["run_id"], "request_id": card["request_id"], "answer": answer})
        assert response.is_success, response.text
        status = "désactivées" if answer == "Oui" else "activées"
        line = f"Les idées du jour sont {status}."
        assert wait_until(lambda: line in bridge.get(
            "/v1/threads/main/timeline", params=agent, headers=AUTH).text, timeout=10)
        assert "Premature confirmation." not in bridge.get("/v1/threads/main/timeline", params=agent, headers=AUTH).text
        assert not any(m["role"] == "tool" for b in model.calls for m in b["messages"])
        assert enabled() == (answer != "Oui")
        assert not questions()
    finally:
        model.stop()
