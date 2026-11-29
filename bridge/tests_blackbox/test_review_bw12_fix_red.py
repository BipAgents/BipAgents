"""Confirmation review of bridge-work-1-2 (8b664933f, 29/11): red blackbox tests for remaining holes
(red on 8b664933f, green after bridge-work-fix2-1-2)."""
import threading
import time

from bbkit.common import AUTH, sse, tasks
from bbkit.mcp import TOKEN, not_done, text_of
from bbkit.servers import wait_until
from test_agent_messages import MCP, TOKENS, ask
from test_review_bw12_red import PLAN, call_in_session, linked, two_agents
from test_subtasks_hidden import setup, start_from


def call_tool_in_session(bridge, who, session, name, arguments):
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": arguments, "_meta": {"hermes-agent/session_id": session}}}
    result = bridge.post(MCP, json=body, headers={"Authorization": f"Bearer {TOKENS[who]}"}).json()["result"]
    return text_of(result), not_done(result) or result.get("isError") is True


def events_seen(fakes, agent, rid):
    return fakes.hermes.seen(f"/p/{agent}/v1/runs/{rid}/events") or fakes.hermes.seen(f"/v1/runs/{rid}/events")


def test_red_a_stopping_task_cannot_launch_another_task_after_stop(bridges, fakes):
    """Stop bypass: Quotidien launches T1 on Coach; user taps Stop on Quotidien (POST /stop returns 200,
    T1 is `stopping / stopped` on disk). Because `stop_launched` never calls `hub.ask_stop` on T1's run
    and `agent_messages.rs` / `asker_stopped` never check `stopped_on_disk` on T1, an in-flight
    `message_agent(start=True)` from T1 still starts T2 on Budget behind the person's stop."""
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    linked(bridge, fakes, [{"from": "quotidien", "to": "coach"}, {"from": "coach", "to": "budget"}])
    for name in ("quotidien", "coach", "budget"):
        fakes.hermes.add_session(f"botchat-{name}", [], title="Bot Chat", agent=name, last_active=1.0)
    fakes.hermes.rounds = 1000
    gate = threading.Event()
    # Keep T1's SSE stream open (Hermes still executing an in-flight MCP tool call when stop arrives)
    fakes.hermes.runs["r1"] = [sse("run.started", run_id="r1"), gate]
    fakes.hermes.runs["r2"] = []
    try:
        text, failed = ask(bridge, "quotidien", target="bip/coach", start=True, message=PLAN)
        assert not failed, text
        [t1] = tasks(bridge, "coach")
        assert wait_until(lambda: events_seen(fakes, "coach", t1["run_id"]), timeout=15)
        time.sleep(0.2)
        main = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "quotidien"}).json()["id"]
        stopped = bridge.post(f"/v1/threads/{main}/stop", headers=AUTH, json={"agent": "quotidien"})
        assert stopped.status_code == 200 and stopped.json().get("tasks") == 1, stopped.text
        assert tasks(bridge, "coach")[0]["state"] == "stopping"
        # In-flight MCP tool call from T1 arrives while T1 is stopping
        text2, failed2 = call_in_session(bridge, "coach", t1["session_id"],
                                         {"target": "bip/budget", "start": True, "message": "Calcule le budget course 2026."})
        assert failed2 and tasks(bridge, "budget") == [], \
            f"a stopping task launched T2 on Budget after Stop returned 200: {text2} / {tasks(bridge, 'budget')}"
    finally:
        gate.set()


def test_red_a_task_started_from_a_pair_turn_is_stopped_by_the_persons_stop(bridges, fakes):
    """Stop hole: Quotidien asks Coach in their pair conversation (no `start`); Coach's pair turn starts
    a task on Budget (`start=True`). `launched` records Coach's hidden pair session (`BipAgents · ⇄ p...`),
    so NEITHER Quotidien's stop NOR Coach's stop sees (`pending.tasks == 0`) or stops Budget's task."""
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    linked(bridge, fakes, [{"from": "quotidien", "to": "coach"}, {"from": "coach", "to": "budget"}])
    for name in ("quotidien", "coach", "budget"):
        fakes.hermes.add_session(f"botchat-{name}", [], title="Bot Chat", agent=name, last_active=1.0)
    fakes.hermes.rounds = 1000
    pair_gate = threading.Event()
    fakes.hermes.runs["r1"] = [sse("run.started", run_id="r1"), pair_gate,
                               sse("run.completed", run_id="r1", output="J'ai lancé Budget.")]
    fakes.hermes.runs["r2"] = []
    pair_result = {}

    def run_pair_ask():
        pair_result["out"] = call_in_session(bridge, "quotidien", "botchat-quotidien",
                                             {"target": "bip/coach", "message": "Fais faire le budget à Budget."})

    t = threading.Thread(target=run_pair_ask, daemon=True)
    t.start()
    try:
        assert wait_until(lambda: "r1" in fakes.hermes.started, timeout=20)
        pair_session = fakes.hermes.started["r1"]["session_id"]
        assert wait_until(lambda: events_seen(fakes, "coach", "r1"), timeout=15)
        time.sleep(0.2)
        text, failed = call_in_session(bridge, "coach", pair_session,
                                       {"target": "bip/budget", "start": True, "message": PLAN})
        assert not failed, text
        [task] = tasks(bridge, "budget")
        assert task["state"] == "running"
    finally:
        pair_gate.set()
        fakes.hermes.started.get("r1", {})["status"] = "completed"
        fakes.hermes.started.get("r1", {})["output"] = "J'ai lancé Budget."
        t.join(timeout=20)
    main_q = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "quotidien"}).json()["id"]
    main_c = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "coach"}).json()["id"]
    pending_q = bridge.get(f"/v1/threads/{main_q}/timeline", headers=AUTH, params={"agent": "quotidien"}).json()["pending"]
    pending_c = bridge.get(f"/v1/threads/{main_c}/timeline", headers=AUTH, params={"agent": "coach"}).json()["pending"]
    assert pending_q.get("tasks", 0) > 0 or pending_c.get("tasks", 0) > 0, \
        f"neither Quotidien nor Coach reports pending.tasks for Budget's task: Q={pending_q}, C={pending_c}"
    stop_q = bridge.post(f"/v1/threads/{main_q}/stop", headers=AUTH, json={"agent": "quotidien"}).json()
    assert stop_q.get("tasks", 0) >= 1, f"Quotidien's stop missed Budget's task launched via pair turn: {stop_q}"


def test_red_notebook_fill_does_not_bypass_background_or_chain_guards(bridges, fakes):
    """Chain & money bypass: `notebook_fill` calls `jobs.create_from` (Launch::default -> `link_alone`,
    `by_agents: false`) and never checks `from_background` or `chain_left`. A running background task
    can launch `notebook_fill` outside its chain with a fresh full `limit_eur`."""
    bridge, thread = setup(bridges, fakes)
    fakes.hermes.rounds = 1000
    task_gate = threading.Event()
    fakes.hermes.runs["r2"] = [sse("run.started", run_id="r2"), task_gate]
    gate, task = start_from(bridge, fakes, thread, "r1")
    try:
        assert wait_until(lambda: events_seen(fakes, "wellness", task["run_id"]), timeout=15)
        time.sleep(0.2)
        body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "notebook_fill", "arguments": {},
                           "_meta": {"hermes-agent/session_id": task["session_id"]}}}
        res = bridge.post(MCP, json=body, headers={"Authorization": f"Bearer {TOKEN}"}).json()["result"]
        # Bridge policy refusals soften isError on the wire (`tool_answers.rs::settle` -> `not_done`) to avoid
        # tripping Hermes' MCP circuit breaker, matching `call_tool_in_session` above.
        assert (not_done(res) or res.get("isError") is True) and len(tasks(bridge)) == 1, \
            f"background task launched notebook_fill outside its chain: {text_of(res)} / {len(tasks(bridge))} tasks"
    finally:
        gate.set()
        task_gate.set()


def _side_report_back(bridges, fakes):
    """Sets up Quotidien with a side conversation `side-quotidien` and drives a `back=True` task to
    its `report_back` turn inside `side-quotidien` (held open by its gate)."""
    bridge = two_agents(bridges, fakes)
    fakes.hermes.add_session("side-quotidien", [{"role": "user", "content": "Sujet annexe"}],
                             title="Sujet annexe", agent="quotidien", last_active=2.0)
    fakes.hermes.rounds = 1
    fakes.hermes.run_output = "Plan prêt."
    gates = {}
    for n in range(1, 20):
        rid = f"r{n}"
        gates[rid] = threading.Event()
        fakes.hermes.runs[rid] = [sse("run.started", run_id=rid), gates[rid],
                                  sse("run.completed", run_id=rid, output="ok")]

    def is_report(rid):
        run = fakes.hermes.started.get(rid) or {}
        return run.get("agent") == "quotidien" and "The task you gave" in str(run.get("input"))

    def is_user_turn(rid):
        run = fakes.hermes.started.get(rid) or {}
        return run.get("agent") == "quotidien" and "Lance Coach" in str(run.get("input"))

    done = threading.Event()

    def open_others():
        while not done.is_set():
            for rid in list(fakes.hermes.started):
                if not is_report(rid) and not is_user_turn(rid):
                    gates[rid].set()
            done.wait(0.1)

    threading.Thread(target=open_others, daemon=True).start()
    side_thread = bridge.get("/v1/threads/resolve", headers=AUTH,
                             params={"agent": "quotidien", "session_id": "side-quotidien"}).json()["thread"]["id"]
    sent = bridge.post(f"/v1/threads/{side_thread}/messages", headers=AUTH,
                       json={"agent": "quotidien", "client_id": "C1D00000-0000-4000-8000-00000000B001", "text": "Lance Coach"})
    assert sent.status_code == 200, sent.text
    user_run = sent.json()["run_id"]
    assert wait_until(lambda: events_seen(fakes, "quotidien", user_run), timeout=15)
    time.sleep(0.2)
    text, failed = call_in_session(bridge, "quotidien", "side-quotidien",
                                   {"target": "bip/coach", "start": True, "back": True, "message": PLAN})
    assert not failed, text
    gates[user_run].set()
    assert wait_until(lambda: [r for r in fakes.hermes.started if is_report(r)], timeout=60), "no report_back turn"
    [rb_run] = [r for r in fakes.hermes.started if is_report(r)][:1]
    assert fakes.hermes.started[rb_run]["session_id"] == "side-quotidien"
    assert wait_until(lambda: events_seen(fakes, "quotidien", rb_run), timeout=15)
    time.sleep(0.2)
    return bridge, side_thread, gates, done


def test_red_start_task_from_report_back_in_side_thread_stays_in_that_thread(bridges, fakes):
    """Conversation & stop mismatch: `start_task` (`jobs.rs:1825`) ignores `CALL_SESSION` and reads
    `hub.asking_session`, which returns None during Kind::Handback. From a side thread's `report_back`,
    the new task gets `from_session: null` (invisible to the side thread's stop, stopped by `main`)."""
    bridge, side_thread, gates, done = _side_report_back(bridges, fakes)
    try:
        t_text, t_failed = call_tool_in_session(bridge, "quotidien", "side-quotidien", "start_task",
                                                {"title": "Suite annexe", "instructions": "Compare trois options pour le sujet annexe."})
        assert not t_failed, t_text
        [own_task] = tasks(bridge, "quotidien")
        assert own_task["from_session"] == "side-quotidien", \
            f"start_task from report_back in side-quotidien lost its session: from_session={own_task['from_session']!r}"
    finally:
        done.set()
        for g in gates.values():
            g.set()


def test_red_back_from_report_back_in_side_thread_reports_to_that_thread(bridges, fakes):
    """Conversation mismatch: `agent_messages.rs:274` sets `report_to` with `hub.asking_session`
    instead of `from` (`CALL_SESSION`), so a `back: True` launch from a side thread's `report_back`
    sends its next report to `main` instead of the side thread."""
    bridge, _, gates, done = _side_report_back(bridges, fakes)
    try:
        m_text, m_failed = call_in_session(bridge, "quotidien", "side-quotidien",
                                           {"target": "bip/coach", "start": True, "back": True,
                                            "message": PLAN + " (phase 2)"})
        assert not m_failed, m_text
        second_coach = tasks(bridge, "coach")[-1]
        assert second_coach["launched"]["session"] == "side-quotidien"
        assert second_coach["report_to"]["session"] == "side-quotidien", \
            f"message_agent(back=True) from report_back in side-quotidien lost report_to.session: {second_coach['report_to']}"
    finally:
        done.set()
        for g in gates.values():
            g.set()


def test_red_report_back_without_meta_does_not_escape_chain_when_another_run_exists(bridges, fakes):
    """Money & chain bypass without `_meta`: when Quotidien has another live run (a background task)
    while `report_back` runs, an MCP call without `_meta` gets `turn_of == None`: `step` escapes
    the tracked chain into `agent:quotidien` AND `link_for_task` sets `by_agents = False`."""
    bridge = two_agents(bridges, fakes)
    fakes.hermes.rounds = 1000
    fakes.hermes.run_output = "Plan prêt."
    gates = {}
    for n in range(1, 30):
        rid = f"r{n}"
        gates[rid] = threading.Event()
        fakes.hermes.runs[rid] = [sse("run.started", run_id=rid), gates[rid],
                                  sse("run.completed", run_id=rid, output="ok")]

    def is_report(rid):
        run = fakes.hermes.started.get(rid) or {}
        return run.get("agent") == "quotidien" and "The task you gave" in str(run.get("input"))

    def is_own_task(rid):
        run = fakes.hermes.started.get(rid) or {}
        return run.get("agent") == "quotidien" and "Travail annexe" in str(run.get("input"))

    def is_user_turn(rid):
        run = fakes.hermes.started.get(rid) or {}
        return run.get("agent") == "quotidien" and "Lance Coach maintenant" in str(run.get("input"))

    done = threading.Event()

    def finish_coach():
        while not done.is_set():
            for rid, run in list(fakes.hermes.started.items()):
                if run.get("agent") == "coach":
                    run["status"] = "completed"
                    run["output"] = "Plan prêt."
                    gates[rid].set()
            done.wait(0.1)

    threading.Thread(target=finish_coach, daemon=True).start()
    try:
        main = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "quotidien"}).json()["id"]
        # Real tracked user turn in main launches Coach with back=True (tracked chain C1)
        sent = bridge.post(f"/v1/threads/{main}/messages", headers=AUTH,
                           json={"agent": "quotidien", "client_id": "C1D00000-0000-4000-8000-00000000C001",
                                 "text": "Lance Coach maintenant"})
        assert sent.status_code == 200, sent.text
        user_run = sent.json()["run_id"]
        assert wait_until(lambda: events_seen(fakes, "quotidien", user_run), timeout=15)
        time.sleep(0.2)
        text, failed = call_in_session(bridge, "quotidien", "botchat-quotidien",
                                       {"target": "bip/coach", "start": True, "back": True, "message": PLAN + " (1)"})
        assert not failed, text
        [t1] = tasks(bridge, "coach")
        c1_uid = t1["chain"]["uid"]
        # Also start a background task on Quotidien that STAYS running when report_back arrives
        t_text, t_failed = call_tool_in_session(bridge, "quotidien", "botchat-quotidien", "start_task",
                                                {"title": "Travail annexe", "instructions": "Travail annexe long pour Quotidien."})
        assert not t_failed, t_text
        [own_task] = tasks(bridge, "quotidien")
        assert wait_until(lambda: events_seen(fakes, "quotidien", own_task["run_id"]), timeout=15)
        fakes.hermes.started[user_run]["status"] = "completed"
        gates[user_run].set()
        # Wait for report_back turn on Quotidien (Quotidien now has 2 live runs: own_task + report_back)
        assert wait_until(lambda: [r for r in fakes.hermes.started if is_report(r)], timeout=60), "no report_back turn"
        [rb_run] = [r for r in fakes.hermes.started if is_report(r)][:1]
        assert wait_until(lambda: events_seen(fakes, "quotidien", rb_run), timeout=15)
        time.sleep(0.2)
        assert tasks(bridge, "quotidien")[0]["state"] == "running"
        # Call message_agent WITHOUT `_meta` (unpatched/self-hosted Hermes)
        text2, failed2 = ask(bridge, "quotidien", target="bip/coach", start=True, back=True, message=PLAN + " (2)")
        assert not failed2, text2
        t2 = tasks(bridge, "coach")[-1]
        assert t2["chain"]["uid"] == c1_uid and t2["chain"]["by_agents"] is True, \
            f"report_back without _meta escaped chain {c1_uid} and got by_agents=False: {t2['chain']}"
    finally:
        done.set()
        for g in gates.values():
            g.set()
