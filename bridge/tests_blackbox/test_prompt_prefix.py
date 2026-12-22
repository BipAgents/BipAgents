"""What a turn sent is sent again as it was by the next one: the model's provider reads its cache up to the first change
(22/12: numbers counted from the end changed the last six messages at every turn)."""
import json

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send


def test_a_new_turn_keeps_what_the_last_one_sent(bridges):
    calls = []

    def reply(body):
        if not body.get("stream"):
            return {"content": "Title"}
        calls.append(body)
        return {"content": f"Réponse {len(calls)}."}

    model = MockOpenAI(reply).start()
    try:
        b = _setup_rust_bridge(bridges, model.url)
        thread = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        for n in range(1, 9):
            # an app from before in the middle: the same prompt, the same tools
            extra = {} if n in (4, 5) else {"reply_react": 1}
            assert send(b, thread, f"prefix_00{n}", f"Question {n}", **extra).is_success
            assert wait_until(lambda: len(calls) == n and not page(b, thread)["pending"]["run"], timeout=25)
        for last, now in zip(calls, calls[1:]):
            assert now["tools"] == last["tools"]
            # (the system prompt has its own tests)
            assert json.dumps(now["messages"][1:len(last["messages"])]) == json.dumps(last["messages"][1:])
        marked = [m for m in calls[-1]["messages"] if "] Question" in str(m["content"])]
        assert len(marked) == 8, "every message of the person's can be quoted"
        assert not any(m["content"].startswith("[") for m in calls[-1]["messages"] if m["role"] == "assistant")
    finally:
        model.stop()
