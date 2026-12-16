"""A later run must not revive the first replies to abandoned sends."""
import threading
from contextlib import closing
from datetime import datetime, timedelta, timezone

from bbkit.mcp import call, text_of
from bbkit.servers import wait_until
from test_lab_pilot import ANSWER, get, send
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge

AGENT = "wellness"


def test_two_task_starts_leave_old_first_replies_in_place(bridges):
    entered, finish, tasks = threading.Event(), threading.Event(), threading.Event()

    def model(body):
        if body.get("stream"):
            if "bip:task-rules" in str(body["messages"]):
                tasks.wait(30)
            else:
                entered.set()
                assert finish.wait(20)
        return {"content": ANSWER}

    fake = MockOpenAI(model).start()
    try:
        bridge = _setup_rust_bridge(bridges, fake.url)
        bridge.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
        bridge.restart()
        thread = get(bridge, "/v1/threads/main", agent=AGENT)["id"]
        root = f"/v1/threads/{thread}"
        # Inherited sends whose original run ended without storing their prompt.
        old = [f"lost-{n}" for n in range(16)]
        with closing(bridge.db()) as db, db:
            for n, client in enumerate(old):
                stamp = (datetime.now(timezone.utc) - timedelta(hours=20-n)).isoformat()
                db.execute("INSERT INTO thread_sends(agent,client_id,thread_id,text,created_at) VALUES(?,?,?,?,?)",
                           (AGENT, client, thread, f"Old request {n}", stamp))
                db.execute("INSERT INTO thread_instant(agent,client_id,thread_id,text,by_model,created_at) VALUES(?,?,?,?,2,?)",
                           (AGENT, client, thread, f"Old first reply {n}", stamp))

        seen = []
        expected = []
        for city in ("Lyon", "Lille"):
            before = get(bridge, root + "/changes", agent=AGENT)
            assert [r["client_id"] for r in before["items"] if r.get("not_sent")] == old
            assert [r["answers"] for r in before["items"] if r.get("instant")] == expected
            entered.clear()
            finish.clear()
            client = f"weekend-{city}"
            request = f"Find five weekend trips near {city} with links."
            sent = send(bridge, thread, client, request, agent=AGENT)
            assert sent.status_code == 200 and entered.wait(10), sent.text
            # Keep the first line as line_beside does, without a model race or a 20 s rate limit.
            with closing(bridge.db()) as db, db:
                db.execute("INSERT INTO thread_instant(agent,client_id,thread_id,text,by_model,created_at) VALUES(?,?,?,?,2,?)",
                           (AGENT, client, thread, f"Looking near {city}.", datetime.now(timezone.utc).isoformat()))
            job = call(bridge, "start_task", {"title": city, "instructions": request}, session=sent.json()["tip"])
            assert not job["isError"], text_of(job)
            expected.append(client)
            delta = get(bridge, root + "/changes", agent=AGENT, since=before["sync_cursor"], compact=1)
            assert delta["pending"]["run"]["run_id"] == sent.json()["run_id"]
            assert delta["pending"]["background"]
            for order in (delta["order"], [r["id"] for r in get(bridge, root + "/timeline", agent=AGENT)["items"]]):
                seen.append([key for key in order if key.startswith("i_")])
            finish.set()
            assert wait_until(lambda: get(bridge, root + "/timeline", agent=AGENT)["pending"]["run"] is None, timeout=10)
        assert seen == [["i_weekend-Lyon"]] * 2 + [["i_weekend-Lyon", "i_weekend-Lille"]] * 2
    finally:
        finish.set()
        tasks.set()
        fake.stop()
