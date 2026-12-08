"""Sub-tasks invisible (1.2, Alex 28/11: « Plus rien à l'écran »): the agent goes on answering while a long work
runs in the background, nothing of that work is shown (no small Bips, no tasks' route, no budget), the stop of a
conversation stops the agent and everything it launched there, and a hidden, hard money limit ends a task, the agent
then saying in one line what it found (passation-pro/liste-1-2.md, briefs/analyse-risques-nettoyage-1-2.md)."""
import threading
import time

from bbkit.common import AUTH, sse, tasks
from bbkit.mcp import call, give_token, rpc, text_of
from bbkit.servers import wait_until

SESSION = "api_main"


def user(text):
    return {"role": "user", "content": text}


def agent(text):
    return {"role": "assistant", "content": text}


def setup(bridges, fakes, jobs=None):
    fakes.hermes.v0225 = True
    fakes.hermes.add_session(SESSION, [user("Bonjour"), agent("Salut")], title="Bot Chat", last_active=10, started_at=1)
    bridge = bridges.new()
    if jobs is not None:
        bridge.config["jobs"] = jobs
    bridge.start()
    give_token(bridge)
    main = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()
    return bridge, main["id"]


def send(bridge, thread, client_id, text):
    body = {"agent": "wellness", "client_id": client_id, "text": text}
    return bridge.post(f"/v1/threads/{thread}/messages", headers=AUTH, json=body)


def page(bridge, thread):
    answer = bridge.get(f"/v1/threads/{thread}/timeline", headers=AUTH, params={"agent": "wellness"})
    assert answer.status_code == 200, answer.text
    return answer.json()


def start_from(bridge, fakes, thread, run_id, title="Comparer les mutuelles"):
    """The person asks in the main conversation; its turn (`run_id`, held open) starts a background task."""
    gate = threading.Event()
    fakes.hermes.runs[run_id] = [sse("run.started", run_id=run_id),
                                 sse("tool.started", run_id=run_id, tool="mcp_bipagents_start_task", preview="x"),
                                 gate, sse("run.completed", run_id=run_id, output="Je m'en occupe en arrière-plan.")]
    sent = send(bridge, thread, "C1D00000-0000-4000-8000-00000000A001", "Compare les mutuelles pour moi")
    assert sent.status_code == 200 and sent.json()["state"] == "started", sent.text
    assert wait_until(lambda: fakes.hermes.seen(f"/v1/runs/{run_id}/events"))
    time.sleep(0.3)
    started = call(bridge, "start_task", {"title": title, "instructions": "Compare dix mutuelles santé pour Alex."})
    assert not started["isError"], text_of(started)
    [task] = tasks(bridge)
    assert task["state"] == "running" and task["from_session"] == SESSION
    return gate, task


def test_the_agent_answers_while_its_task_works(bridges, fakes):
    bridge, thread = setup(bridges, fakes)
    fakes.hermes.rounds = 1000   # the task works on
    gate, task = start_from(bridge, fakes, thread, "r1")
    gate.set()
    # its turn there is over (« Je m'en occupe en arrière-plan. »): the conversation is the person's again
    assert wait_until(lambda: page(bridge, thread)["pending"]["run"] is None, timeout=20)
    # the person writes again: a turn of its own, at once, in the main conversation (never queued behind the task)
    fakes.hermes.runs["r3"] = [sse("run.started", run_id="r3"), sse("run.completed", run_id="r3", output="Oui !")]
    again = send(bridge, thread, "C1D00000-0000-4000-8000-00000000A002", "Et tu as vu mon message de ce matin ?")
    assert again.status_code == 200 and again.json()["state"] == "started", again.text
    assert again.json()["run_id"] == "r3" and fakes.hermes.started["r3"]["session_id"] == SESSION
    assert fakes.hermes.started[task["run_id"]]["status"] == "running", "the task goes on meanwhile"


def test_a_long_browsing_turn_goes_to_the_background(bridges, fakes):
    """Navigation included (Alex's 4th answer, 28/11): a turn that browses for long is steered, like any long turn,
    to hand the rest to a background task; the conversation is free again for the person. Since 08/12 after 90 s of
    work (here 1 s), never after a count of actions (test_long_work.py)."""
    bridge = bridges.new()
    bridge.config["jobs"] = {"handoff_seconds": 1}
    bridge.start()
    calls = []
    for n in range(20):
        calls += [sse("tool.started", run_id="run_b", tool="mcp_stealth_navigate", preview=f"page {n}"),
                  sse("tool.completed", run_id="run_b", tool="mcp_stealth_navigate", error=False)]
    fakes.hermes.runs["run_b"] = calls[:6] + [1.4] + calls[6:] + [sse("run.completed", run_id="run_b", output="ok")]
    bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_b"})
    assert wait_until(lambda: fakes.hermes.steers, timeout=15)
    assert fakes.hermes.steers[0]["body"]["input"].startswith("[bipagents:handoff] This is long:")


def test_the_stop_stops_the_agent_and_what_it_launched(bridges, fakes):
    bridge, thread = setup(bridges, fakes)
    fakes.hermes.rounds = 1000
    gate, task = start_from(bridge, fakes, thread, "r1")
    stopped = bridge.post(f"/v1/threads/{thread}/stop", headers=AUTH, json={"agent": "wellness"})
    assert stopped.status_code == 200, stopped.text
    assert stopped.json() == {"stopped": True, "run_id": "r1", "tasks": 1}
    assert fakes.hermes.started["r1"]["status"] == "cancelled"
    assert fakes.hermes.started[task["run_id"]]["status"] == "cancelled", "the task it launched stops too"
    gate.set()
    assert wait_until(lambda: tasks(bridge)[0]["state"] not in ("running", "stopping"), timeout=30)
    assert tasks(bridge)[0]["reason"] == "stopped"
    # nothing goes on behind a stop: no message comes back for it
    time.sleep(1.0)
    assert [r for r in fakes.hermes.started if r not in ("r1", task["run_id"])] == []


def test_the_money_limit_cuts_and_the_agent_says_in_one_line_what_it_found(bridges, fakes):
    bridge, thread = setup(bridges, fakes, jobs={"limit_eur": 0.01})   # five times that here (a home install)
    fakes.hermes.rounds, fakes.hermes.step = 50, 60_000
    gate, task = start_from(bridge, fakes, thread, "r1")
    gate.set()
    run = task["run_id"]
    assert wait_until(lambda: fakes.hermes.seen(f"/v1/runs/{run}/stop", "POST"), timeout=45)
    # the agent's own short turn in the conversation that asked: one line, what it found, that it stopped there
    assert wait_until(lambda: [r for r, s in fakes.hermes.started.items() if s.get("session_id") == SESSION
                               and "<!--bip:task-limit" in str(s.get("input"))], timeout=45)
    [said] = [s for s in fakes.hermes.started.values() if "<!--bip:task-limit" in str(s.get("input"))]
    assert "ONE line" in said["input"] and "Comparer les mutuelles" in said["input"]
    done = tasks(bridge)[0]
    assert (done["state"], done["reason"]) == ("done", "limit"), done
    # never a « Continuer (+0,20 €) », nor a task's push of its own
    assert not [p for p in fakes.apns.payloads() if p.get("t") == "task"]


def test_nothing_of_the_tasks_is_shown(bridges, fakes):
    bridge, thread = setup(bridges, fakes)
    fakes.hermes.rounds = 1000
    gate, task = start_from(bridge, fakes, thread, "r1")
    gate.set()
    # an app before 1.2 reads `GET /v1/jobs`: nothing listed, the task running all the same
    assert bridge.get("/v1/jobs", headers=AUTH).json() == {"jobs": []}
    for gone in (("POST", "/v1/agents/wellness/jobs"), ("POST", f"/v1/jobs/{task['id']}/pause"),
                 ("POST", f"/v1/jobs/{task['id']}/resume"), ("POST", f"/v1/jobs/{task['id']}/start"),
                 ("POST", f"/v1/jobs/{task['id']}/seen"), ("DELETE", f"/v1/jobs/{task['id']}")):
        answer = bridge.request(gone[0], gone[1], headers=AUTH, json={} if gone[0] == "POST" else None)
        assert answer.status_code in (404, 405), (gone, answer.status_code)
    assert "jobs" not in bridge.get("/v1/status", headers=AUTH).json()
    shown = page(bridge, thread)
    assert "bips" not in shown and not [i for i in shown["items"] if i["kind"] == "bips"]
    tools = {t["name"]: t for t in rpc(bridge, "tools/list").json()["result"]["tools"]}
    assert "propose_task" not in tools
    assert "budget_eur" not in tools["start_task"]["inputSchema"]["properties"]
    assert "budget" not in tools["start_task"]["description"]
    autonomous = bridge.get("/v1/autonomous", headers=AUTH).json()
    assert not {"approved", "budgets_eur", "budgets_tokens"} & set(autonomous)
    assert not [i for i in autonomous["items"] if i["kind"] in ("task", "mail_scan")]
