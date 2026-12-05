"""An agent that starts another on a task (agent_messages.rs `start`), beyond the red tests of the review of
bridge-work-1-2 (29/11, test_review_bw12_red.py): the health agent is started and reports back like any other unless
isolated (Alex 05/12), a project agent is never started (friends read its conversation),
and the stop of a conversation reaches what was started from a task launched there, in a third agent."""
import json

from bbkit.common import AUTH, tasks
from bbkit.servers import wait_until
from test_review_bw12_red import PLAN, call_in_session, linked, two_agents
from test_agent_messages import TOKENS, ask, give_tokens


def test_a_health_agent_is_started_with_back_like_any_other_unless_isolated(bridges, fakes):
    """Alex 05/12: the health agent has no rule of its own. Not isolated, it is started with `back` and its report
    comes back like any other's; isolated by the person, it is not started, and the refusal says it is isolated, never
    « pas joignable ». Red before (94d6e3b13, 53e919aee): refused for its health."""
    bridge = two_agents(bridges, fakes)
    health = bridge.state_dir / "health"
    health.mkdir(exist_ok=True)
    (health / "agents.json").write_text(json.dumps({"agents": ["coach"]}))
    fakes.hermes.rounds = 1000
    fakes.hermes.runs["r1"] = []
    text, failed = ask(bridge, "quotidien", target="bip/coach", start=True, back=True, message=PLAN)
    assert not failed and "Its report comes back to you here when it ends." in text, text
    [task] = tasks(bridge, "coach")
    assert task.get("report_to", {}).get("agent") == "quotidien", task
    isolate = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "coach", "on": True})
    assert isolate.status_code == 200, isolate.text
    give_tokens(bridge, TOKENS)                                     # registered again (its list changed)
    text, failed = ask(bridge, "quotidien", target="bip/coach", start=True, back=True, message=PLAN + " Encore.")
    assert failed and "Coach is isolated: you can change that on its page." in text, text
    assert "joignable" not in text and "health" not in text, text
    assert len(tasks(bridge, "coach")) == 1


def test_a_project_agent_is_never_started(bridges, fakes):
    bridge = two_agents(bridges, fakes)
    (bridge.state_dir / "project-agents.json").write_text(
        json.dumps({"projects": {"coach": {"created": 1.0, "ends": 4102444800.0, "lang": "fr"}}}))
    text, failed = ask(bridge, "quotidien", target="bip/coach", start=True, message=PLAN)
    assert failed and ("project agent" in text or "other people talk to" in text), text
    assert tasks(bridge, "coach") == []


def test_the_stop_reaches_what_a_launched_task_started_in_a_third_agent(bridges, fakes):
    """Budget starts Quotidien on a task; Quotidien's task starts Coach. Budget's stop stops both (jobs.rs
    `launched_from`: the task's own `launched.job`), and its page says nothing runs any more."""
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    linked(bridge, fakes, [{"from": "budget", "to": "quotidien"}, {"from": "quotidien", "to": "coach"}])
    for name in ("budget", "quotidien", "coach"):
        fakes.hermes.add_session(f"botchat-{name}", [], title="Bot Chat", agent=name, last_active=1.0)
    fakes.hermes.rounds = 1000
    fakes.hermes.runs["r1"] = []
    fakes.hermes.runs["r2"] = []
    text, failed = ask(bridge, "budget", target="bip/quotidien", start=True, message="Range les factures de 2025 d'Alex par mois.")
    assert not failed, text
    [first] = tasks(bridge, "quotidien")
    text, failed = call_in_session(bridge, "quotidien", first["session_id"],
                                   {"target": "bip/coach", "start": True, "message": PLAN})
    assert not failed, text
    [second] = tasks(bridge, "coach")
    assert second["launched"]["job"] == first["id"], second
    main = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "budget"}).json()["id"]
    page = bridge.get(f"/v1/threads/{main}/timeline", headers=AUTH, params={"agent": "budget"}).json()
    assert page["pending"]["tasks"] == 2, page["pending"]
    stopped = bridge.post(f"/v1/threads/{main}/stop", headers=AUTH, json={"agent": "budget"})
    assert stopped.status_code == 200 and stopped.json().get("tasks") == 2, stopped.text
    assert wait_until(lambda: all(fakes.hermes.started[j["run_id"]]["status"] == "cancelled" for j in (first, second)),
                      timeout=20)
    assert wait_until(lambda: bridge.get(f"/v1/threads/{main}/timeline", headers=AUTH,
                                         params={"agent": "budget"}).json()["pending"]["tasks"] == 0, timeout=30)
