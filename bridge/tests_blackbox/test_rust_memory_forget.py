"""Look at what the native bridge actually sends after a memory is removed or replaced."""
import json
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send


@pytest.mark.parametrize("kind", ["user", "notes"])
@pytest.mark.parametrize("operation", ["remove", "replace", "external", "tool", "wrapped"])
def test_removed_memory_is_not_sent_again(bridges, kind, operation):
    # The marker is never typed by a person or echoed by a model.
    old, added, fresh = "Violette731", "Bordure825", "Sentier713"
    extra = "Bocage981"
    action = None
    counter = 0
    target = "user" if kind == "user" else "memory"

    def answer(request):
        nonlocal action, counter
        if request.get("stream") and action:
            name, args = action
            action = None
            counter += 1
            return {"tool_calls": [{"index": 0, "id": f"tc_memory_{counter}", "type": "function",
                                    "function": {"name": name, "arguments": json.dumps(args)}}]}
        return {"content": "Compte rendu."}

    model = MockOpenAI(answer).start()
    try:
        external = operation == "external"
        b = _setup_rust_bridge(bridges, model.url, coexist=external)
        b.stop()
        hub = b.config["agents"]["Wellness"]["hermes_url"].split("/p/")[0]
        b.config["hermes"].update(hub_url=hub, bin=str(bridges.fakebin / "hermes"))
        b.config["agents"]["Wellness"].update(hermes_url=hub + "/p/wellness")
        root = Path(b.config["hermes"]["home"]) / "profiles" / "wellness"
        source = root / "memories" / ("USER.md" if kind == "user" else "MEMORY.md")
        source.write_text(old)
        b.start()
        route = f"/v1/agents/wellness/memory/{kind}"
        thread = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]

        def update(entries):
            if external:
                source.write_text("\n§\n".join(entries))
            else:
                r = b.put(route, json={"entries": entries}, headers=AUTH)
                assert r.status_code == 200 and r.json()["entries"] == entries

        def ask(key, new=False, text="Quel jour ?"):
            nonlocal thread
            before = len(model.calls)
            r = send(b, "new" if new else thread, "memory-" + key, text, instructions="Réponds en français.")
            assert r.status_code == 200
            thread = r.json()["thread"]
            assert wait_until(lambda: len(model.calls) > before and page(b, thread)["pending"]["run"] is None,
                              timeout=15)
            return [x for x in model.calls[before:] if x.get("stream")]

        def via_tool(operations):
            args = {"target": target, "operations": operations}
            if operation == "wrapped":
                return "tool_call", {"calls": [{"name": "memory", "arguments": args}]}
            return "memory", args

        system = ask("initial")[0]["messages"][0]
        assert old in str(system)
        snapshots = list((b.data / "prompt-cache" if external else root).rglob(".prompt-day.json"))
        assert len(snapshots) == 1
        snapshot = snapshots[0]
        obsolete = snapshot.read_bytes()
        assert old.encode() in obsolete
        if operation in ("tool", "wrapped"):
            action = via_tool([{"action": "add", "content": added}])
            before_add, after_add = ask("store")
            assert before_add["messages"][0] == after_add["messages"][0] == system
            assert added in source.read_text()
        else:
            update([old, added])
        added_once = ask("additional")[0]["messages"]
        assert added_once[0] == system and added in str(added_once[-1])
        update([old, added, extra])
        added_twice = ask("another")[0]["messages"]
        assert added_twice[:len(added_once)] == added_once
        checked = []
        if operation in ("tool", "wrapped"):
            action = via_tool([{"action": "remove", "old_text": x} for x in (old, added)])
            first, second = ask("forget")
            assert old in str(first) and "op(s) applied" in str(second["messages"][-1])
            checked.append(("same_turn", second))
        else:
            update([extra, fresh] if operation == "replace" else [extra])
        assert old not in source.read_text() and added not in source.read_text()
        checked.append(("same_thread", ask("later")[0]))
        # A stale snapshot on disk must not resurrect the removed entry on restart.
        b.stop()
        snapshot.write_bytes(obsolete)
        b.start()
        checked.append(("restart", ask("restart")[0]))
        original_thread = thread
        checked.append(("new_thread", ask("fresh", new=True)[0]))
        first_after = next(i for i, c in enumerate(model.calls) if c is checked[0][1])
        auxiliary = [x for x in model.calls[first_after:] if not x.get("stream")]
        assert old not in str(auxiliary) and added not in str(auxiliary)
        visible = page(b, original_thread)["items"]
        # The timeline deliberately keeps the original tool-call metadata. Only
        # projection to a *model* is filtered. The visible chat text is unchanged.
        words = [row.get("text") for row in visible]
        assert old not in str(words) and added not in str(words)
        if operation in ("tool", "wrapped"):
            assert old in str(visible) and added in str(visible)
        assert any(row.get("text") == "Compte rendu." for row in visible)
        leaks = {stage: [i for i, m in enumerate(call["messages"]) if old in str(m) or added in str(m)]
                 for stage, call in checked}
        print("MEMORY_CHECK", kind, operation, "exposed_message_positions", leaks, "auxiliary", len(auxiliary), flush=True)
        assert not any(leaks.values())
        for _, call in checked:
            assert extra in str(call)
            if operation == "replace":
                assert fresh in str(call)
            assert "Réponds en français." in str(call)
        if external:
            assert source.read_text() == extra
            assert not (root / "memories/.prompt-day.json").exists()
        assert old not in snapshot.read_text() and added not in snapshot.read_text()

        # Forgetting memory is not search-and-replace over conversation history.
        thread = original_thread
        deliberate = f"Je cite {old} volontairement."
        ask("quote", text=deliberate)
        retained = ask("retained")[0]
        assert str(retained).count(old) == 1 and deliberate in str(retained)
        assert [row.get("text") for row in page(b, thread)["items"]].count(deliberate) == 1
    finally:
        model.stop()


def test_daily_memory_cache_warns_once_per_failure_until_it_recovers(bridges):
    model = MockOpenAI(lambda _: {"content": "Bien reçu."}).start()
    try:
        b = _setup_rust_bridge(bridges, model.url)
        root = Path(b.config["hermes"]["home"]) / "profiles" / "wellness"
        folder = root / "memories"
        source = folder / "USER.md"
        snapshot = folder / ".prompt-day.json"
        temporary = folder / ".prompt-day.json.tmp"
        marker = "Fictif8127"
        thread = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]

        def ask(key):
            before = len(model.calls)
            assert send(b, thread, "warning-" + key, "Quel jour ?").status_code == 200
            assert wait_until(lambda: len(model.calls) > before and page(b, thread)["pending"]["run"] is None,
                              timeout=15)
            return next(c for c in model.calls[before:] if c.get("stream"))

        source.write_text(marker)
        assert marker in str(ask("start"))
        source.write_text("")
        for stage, obstacle in (("write", temporary), ("rename", snapshot), ("create", folder)):
            if stage == "rename":
                snapshot.unlink()
            if stage == "create":
                # A regular file prevents creation of the cache directory.
                snapshot.unlink()
                folder.rename(root / "held-memories")
                folder.touch()
            else:
                obstacle.mkdir()
            for attempt in ("first", "repeat"):
                assert marker not in str(ask(stage + attempt))
            if stage == "create":
                folder.unlink()
            else:
                obstacle.rmdir()
            assert marker not in str(ask(stage + "recover"))
            assert marker not in snapshot.read_text()

        warnings = [line for line in b.log_path.read_text().splitlines() if "could not save daily memory cache" in line]
        assert all(marker not in line and str(root) not in line and str(b.home) not in line for line in warnings)
        events = [json.loads(line) for line in warnings]
        assert all(event["level"] == "warning" for event in events)
        stages = [event["stage"] for event in events]
        print("CACHE_WARNING", stages, flush=True)
        assert stages == ["write", "rename", "create"]
    finally:
        model.stop()


@pytest.mark.parametrize("wrapper", ["direct", "single", "batch"])
def test_memory_keeps_useful_calls_and_errors_until_revoked(bridges, wrapper):
    """A refused add is still useful. Its capacity error also includes an automatic copy of memory."""
    queue = []
    calls = []

    def answer(request):
        if request.get("stream") and queue:
            name, args = queue.pop(0)
            function = {"name": name, "arguments": json.dumps(args)}
            calls.append(function)
            return {"tool_calls": [{"index": 0, "id": f"tc_{len(calls)}", "type": "function",
                                    "function": function}]}
        return {"content": "Bien reçu."}

    model = MockOpenAI(answer).start()
    try:
        b = _setup_rust_bridge(bridges, model.url)
        root = Path(b.config["hermes"]["home"]) / "profiles" / "wellness"
        source = root / "memories" / "USER.md"
        source.write_text("AutreSouvenir12")
        thread = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]

        def ask(key, op=None):
            if op:
                args = {"target": "user", "operations": [op]}
                item = {"name": "memory", "arguments": args}
                queue.append(("memory", args) if wrapper == "direct" else
                             ("tool_call", item if wrapper == "single" else {"calls": [item]}))
            before = len(model.calls)
            assert send(b, thread, "retain-" + key, "Quel jour ?").status_code == 200
            assert wait_until(lambda: len(model.calls) > before and page(b, thread)["pending"]["run"] is None,
                              timeout=15)
            return [x["messages"] for x in model.calls[before:] if x.get("stream")][-1]

        def functions(messages):
            return [item["function"] for m in messages for item in m.get("tool_calls", [])]

        old, refused, new = "Ancienne714", "Refus823" + "z" * 2500, "Nouvelle291"
        stored = ask("stored", {"action": "add", "content": old})
        assert old in source.read_text()
        full = ask("full", {"action": "add", "content": refused})
        assert "exceeds character limit" in full[-1]["content"] and old in full[-1]["content"]
        unchanged = ask("retry")
        assert "AutreSouvenir12" in str(unchanged)
        replaced = ask("replaced", {"action": "replace", "old_text": old, "content": new})
        assert new in source.read_text() and old not in source.read_text()
        b.restart()
        final = ask("after")
        checks = {
            "accepted": functions(stored) == calls[:1],
            "refused": functions(full) == calls[:2],
            "prefix": unchanged[:len(full)] == full,
            "kept_error": all("exceeds character limit" in str(m) and refused in str(m) for m in (replaced, final)),
            "kept_new": all(new in str(functions(m)) for m in (replaced, final)),
            "revoked": all(old not in str(m) for m in (replaced, final)),
        }
        print("SELECTIVE", wrapper, checks, flush=True)
        assert all(checks.values())
    finally:
        model.stop()
