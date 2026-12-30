"""A step that failed stays « failed » once the conversation is read again, on the Rust engine: a tool's error, a refusal
of the bridge's own tools, and both once their answers are erased (30 days). The other tests of it give the fake Hermes'
own answers (`{"error": …}`), which this engine never writes."""
import json
import sqlite3
from pathlib import Path

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send

ABSENT = "outil_" + "x" * 200   # no such tool; its error names it, long enough to be erased


def test_a_failed_step_stays_failed(bridges):
    calls = [("skills_list", {}), (ABSENT, {}),
             ("mcp__bipagents__start_task", {"title": "Courses", "instructions": "fais"})]

    def answer(request):
        if not request.get("stream") or not calls:
            return {"content": "Voilà."}
        name, arguments = calls.pop(0)
        return {"tool_calls": [{"index": 0, "id": f"tc_{len(calls)}", "type": "function",
                                "function": {"name": name, "arguments": json.dumps(arguments)}}]}

    model = MockOpenAI(answer).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url)
        thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        assert send(bridge, thread, "failed-steps-1", "Fais la liste").status_code == 200

        def items():
            return page(bridge, thread)["items"]

        def steps():
            return {i["tool"]["name"]: i["tool"]["status"] for i in items() if i["kind"] == "tool"}

        assert wait_until(lambda: items()[-1].get("text") == "Voilà.", timeout=20), items()
        wanted = {"skills_list": "done", ABSENT: "failed", "mcp__bipagents__start_task": "failed"}
        assert steps() == wanted, items()
        # 40 days later: the answers erased, what they were stays
        bridge.stop()
        store = Path(bridge.config["hermes"]["home"]) / "profiles" / "wellness" / "state.db"
        with sqlite3.connect(store) as db:
            db.execute("UPDATE messages SET timestamp = timestamp - 40 * 86400, active = 0, compacted = 1")
        bridge.env_extra["BIP_TEST_OLD_RESULTS_SECONDS"] = "1"
        bridge.start()

        def erased():
            with sqlite3.connect(f"file:{store}?mode=ro", uri=True, timeout=30) as db:
                return db.execute("SELECT count(*) FROM messages WHERE content LIKE '%erased after 30 days%'").fetchone()[0]
        assert wait_until(lambda: erased() == 2, timeout=60), erased()
        assert steps() == wanted, items()
    finally:
        model.stop()
