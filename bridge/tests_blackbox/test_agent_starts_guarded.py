"""An agent that starts another on a task (agent_messages.rs `start`), beyond the red tests of the review of
bridge-work-1-2 (29/11, test_review_bw12_red.py): an agent holding its person's health data is started without
`back` (its report never goes to another agent), a project agent is never started (friends read its conversation),
and the stop of a conversation reaches what was started from a task launched there, in a third agent."""
import json

from bbkit.common import AUTH, tasks
from bbkit.servers import wait_until
from test_review_bw12_red import PLAN, call_in_session, linked, two_agents
from test_agent_messages import ask


def test_a_health_agent_is_started_without_back(bridges, fakes):
    """1.2 (rules.rs v2): a health agent is kept completely closed (never written to nor started by another agent,
    even stronger than starting without `back`)."""
    bridge = two_agents(bridges, fakes)
    health = bridge.state_dir / "health"
    health.mkdir(exist_ok=True)
    (health / "agents.json").write_text(json.dumps({"agents": ["coach"]}))
    fakes.hermes.rounds = 1000
    fakes.hermes.runs["r1"] = []
    text, failed = ask(bridge, "quotidien", target="bip/coach", start=True, back=True, message=PLAN)
    assert failed and "health" in text, text
    assert tasks(bridge, "coach") == []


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
