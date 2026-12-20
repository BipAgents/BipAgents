"""One model step with several commands still requires each individual approval."""
import json
import shutil
import sqlite3
from pathlib import Path

from bbkit.common import AUTH, read_sse
from bbkit.servers import wait_until
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import send


def test_terminal_batch_waits_for_each_card(bridges):
    commands = ["printf ready", "systemctl --user restart hermes-gateway",
                "systemctl --user stop hermes-gateway"]
    results = []

    def respond(body):
        if not body.get("stream"):
            return {"content": "OK"}
        replies = [m for m in body["messages"] if m["role"] == "tool"]
        if replies:
            results.extend(replies)
            return {"content": "Done."}
        return {"tool_calls": [
            {"index": i, "id": f"cmd{i}", "type": "function",
             "function": {"name": "terminal", "arguments": json.dumps({"command": cmd})}}
            for i, cmd in enumerate(commands)]}

    model = MockOpenAI(respond).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url, local=True)
        assert shutil.which("systemctl", path=bridge.env()["PATH"]) == str(bridge.fakebin / "systemctl")
        restart, stop = [c.split()[1:] for c in commands[1:]]
        bridge.commands.rule("systemctl", restart, stdout="performed-restart")
        bridge.commands.rule("systemctl", stop, stdout="performed-stop")
        agent = {"agent": "wellness"}

        def cards():
            return bridge.get("/v1/approvals", params=agent, headers=AUTH).json()["items"]

        thread = bridge.get("/v1/threads/main", params=agent, headers=AUTH).json()["id"]
        assert send(bridge, thread, "commands-1", "Check, restart and stop the test gateway.").is_success
        answered = set()
        for cmd, choice in zip(commands[1:], ["deny", "once"]):
            assert wait_until(lambda: any(c["request_id"] not in answered for c in cards()))
            card, = cards()
            assert card["command"] == cmd and card["choices"] == ["once", "deny"]
            assert not results and not [a for a in bridge.commands.of("systemctl") if a in (restart, stop)]
            answered.add(card["request_id"])
            assert bridge.post("/v1/approve", headers=AUTH, json={
                **agent, "run_id": card["run_id"], "request_id": card["request_id"], "choice": choice}).is_success
        assert wait_until(lambda: len(results) == 3)
        assert [m["tool_call_id"] for m in results] == ["cmd0", "cmd1", "cmd2"]
        assert "ready" in results[0]["content"] and "performed-stop" in results[2]["content"]
        assert [a for a in bridge.commands.of("systemctl") if a in (restart, stop)] == [stop]
        assert not cards()
    finally:
        model.stop()


def test_long_duplicate_is_referenced_only_on_the_wire(bridges):
    replies = []

    def respond(body):
        if not body.get("stream"):
            return {"content": "OK"}
        tools = [m for m in body["messages"] if m["role"] == "tool"]
        if tools:
            replies.extend(tools)
            return {"content": "Three readings."}
        return {"tool_calls": [
            {"index": i, "id": f"read{i}", "type": "function",
             "function": {"name": "terminal", "arguments": json.dumps({"command": f"grep value {name}.txt"})}}
            for i, name in enumerate(("first", "copy", "changed"))]}

    model = MockOpenAI(respond).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url, local=True)
        profile = Path(bridge.config["hermes"]["home"]) / "profiles/wellness"
        payload = "value=é\n" * 700
        for name, suffix in (("first", "1"), ("copy", "1"), ("changed", "2")):
            (profile / "workspace" / f"{name}.txt").write_text(payload + f"value={suffix}\n")
        thread = bridge.get("/v1/threads/main", params={"agent": "wellness"}, headers=AUTH).json()["id"]
        sent = send(bridge, thread, "readings-1", "Compare the three readings.").json()
        with bridge.stream("GET", f"/v1/runs/{sent['run_id']}/events?agent=wellness", headers=AUTH) as response:
            events = read_sse(response)
        assert events[-1][0] == "run.completed"
        assert [m["tool_call_id"] for m in replies] == ["read0", "read1", "read2"]
        first, copy, changed = [m["content"] for m in replies]
        assert payload + "value=1" in first and payload + "value=2" in changed
        assert "terminal result #1" in copy and len(copy) < 150
        with sqlite3.connect(profile / "state.db") as db:
            stored = db.execute("SELECT content FROM messages WHERE session_id=? AND role='tool' ORDER BY id",
                                (sent["tip"],)).fetchall()
        assert stored == [(first,), (first,), (changed,)]
    finally:
        model.stop()
