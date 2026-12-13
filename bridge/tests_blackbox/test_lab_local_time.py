"""Private 1.3 bridge, SQLite and loopback model. Keep the actual requests in memory only."""
import json
import threading
from hashlib import sha256

from bbkit.common import AUTH, tasks
from bbkit.fakes import split_now
from bbkit.mcp import call, text_of
from bbkit.servers import wait_until
from test_empty_sessions import idle
from test_lab_pilot import AGENT, get, pilot
from test_now_line import assert_now_in
from test_routine_context import app_routine
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send


def compact(data):
    return json.dumps(data, ensure_ascii=False, separators=(",", ":")).encode()


def check_prefix(before, after):
    messages = compact(before["messages"])[:-1]
    tools = compact(before["tools"])
    assert compact(after["messages"]).startswith(messages)
    assert compact(after["tools"]) == tools
    print("LOCAL_PREFIX", len(messages), len(tools), sha256(messages + tools).hexdigest())


def check_turn(body, zone, literal):
    messages = body["messages"]
    assert messages[0]["role"] == "system" and zone not in messages[0]["content"]
    # A minute boundary during MCP discovery can add a separate clock-only tail.
    user = next(m["content"] for m in reversed(messages) if m["role"] == "user" and literal in m["content"])
    line, tail = split_now(user)
    assert_now_in(line, zone)
    assert tail.count(literal) == 1 and "<!--bip:now " not in tail
    print("LOCAL_TURN", zone, "messages", len(messages), "literal", tail.count(literal))


def test_queue_reads_zone_at_dispatch_then_restarts_without_rewriting_history(bridges):
    entered, release = threading.Event(), threading.Event()
    calls = []

    def model(body):
        if body.get("stream"):
            calls.append(body)
            if len(calls) == 1:
                entered.set()
                assert release.wait(25)
        return {"content": "Bien reçu."}

    fake = MockOpenAI(model).start()
    try:
        b = pilot(bridges, fake)
        thread = get(b, "/v1/threads/main")["id"]
        root = f"/v1/threads/{thread}"
        words = ["Une question.", "Le 31/12/1999 à 23:59.\nEt le 1er janvier ?", "Et après ?"]

        def wrote(n):
            return send(b, thread, f"local-queue-{n}", words[n], agent=AGENT, after=n == 1).json()

        def move(zone):
            # Change only time.json, leaving the synthetic profile, calendar and tools fixed.
            tmp = b.data / "time.fixture"
            tmp.write_text(json.dumps(dict(auto=False, device="Asia/Tokyo", time_zone=zone)))
            tmp.replace(b.data / "time.json")

        def settled(n):
            return len(calls) == n and get(b, root + "/timeline")["pending"]["run"] is None

        move("Europe/Paris")
        assert wrote(0)["state"] == "started" and entered.wait(10)
        assert wrote(1)["state"] == "queued"
        with b.db() as db:
            plan, = db.execute("SELECT plan FROM lab_dispatch WHERE client_id='local-queue-1'").fetchone()
            assert "Europe/Paris" in json.loads(plan)["notes"]
        move("America/New_York")
        release.set()
        assert wait_until(lambda: settled(2), timeout=30), b.log_tail(15)
        assert wrote(1)["state"] == "known"
        b.restart()
        move("Asia/Tokyo")
        assert wrote(2)["state"] == "started"
        assert wait_until(lambda: settled(3), timeout=20), b.log_tail(15)
        for n, zone in enumerate(["Europe/Paris", "America/New_York", "Asia/Tokyo"]):
            check_turn(calls[n], zone, words[n])
            if n:
                check_prefix(calls[n - 1], calls[n])
        for route in ["/timeline", "/changes"]:
            items = get(b, root + route)["items"]
            assert "<!--bip:now " not in json.dumps(items, ensure_ascii=False)
            people = [item["text"] for item in items if item.get("role") == "person"]
            assert people == words
    finally:
        release.set()
        fake.stop()


def test_native_task_handback_and_routine_use_person_even_with_separate_schedule(bridges):
    calls = []

    def model(body):
        if body.get("stream"):
            calls.append(body)
        replies = ["Bonjour.", "Rapport du trajet.", "Ton trajet est prêt.", "Bilan du matin."]
        return {"content": replies[max(0, len(calls) - 1)]}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
        b.restart()
        thread = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]

        def device(zone):
            result = b.put("/v1/time/device", headers=AUTH, json={"time_zone": zone})
            assert result.status_code == 200 and result.json()["time_zone"] == zone
            return result.json()

        device("Europe/Paris")
        first = send(b, thread, "local-start", "Bonjour")
        assert first.status_code == 200
        idle(b, thread)
        job = app_routine(b, "Le matin", "Donne le bilan du matin.")
        assert device("Asia/Tokyo")["routines_zone"] == "Europe/Paris"
        result = call(b, "start_task", {"title": "Trajet", "instructions": "Vérifie le trajet."},
                      session=first.json()["tip"])
        assert not result["isError"], text_of(result)
        assert wait_until(lambda: tasks(b) and tasks(b)[0].get("handed_back"), timeout=40)
        assert len(calls) == 3
        check_turn(calls[0], "Europe/Paris", "Bonjour")
        check_turn(calls[1], "Asia/Tokyo", "Vérifie le trajet.")
        check_turn(calls[2], "Asia/Tokyo", "Rapport du trajet.")
        assert b.post(f"/v1/routines/{job['id']}/run", headers=AUTH).status_code == 200
        assert wait_until(lambda: len(calls) == 4, timeout=30)
        check_turn(calls[3], "Asia/Tokyo", "Donne le bilan du matin.")
        assert "<!--bip:now " not in json.dumps(page(b, thread)["items"])
    finally:
        fake.stop()
