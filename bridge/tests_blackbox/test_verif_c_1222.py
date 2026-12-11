"""verif-c (review Google 1.2.2 of 11/12, findings 9, 10, 11, 27, 28, 32, 33): each test states what Alex's rules want;
each failed before its fix."""
import asyncio
import json
import threading
import time

from bbkit.common import AUTH, tasks
from bbkit.fakes import sse
from bbkit.mcp import call, text_of
from bbkit.servers import wait_until

from test_tasks_one_conversation import (FOUND, NOW, OLD_TASK, SCHEMA, REPORT_DONE, agent_texts, get,
                                         handback_inputs, main_and_task_sessions, task_running, with_device)


def said_in_main(bridge, fakes, job):
    """Anything of the task's in the main conversation: a hand-back turn (its result, or the one line of a task over
    before its end: `bip:task-limit`), or a line with its title."""
    limits = [r["input"] for r in fakes.hermes.started.values()
              if r["session_id"] != job["session_id"] and "<!--bip:task-limit\n" in r["input"] and "Terra Moka" in r["input"]]
    return handback_inputs(fakes, job) or limits or [t for t in agent_texts(bridge) if t and "Terra Moka" in t]


def test_9_a_failed_task_is_said_in_the_main_conversation(bridges, fakes):
    bridge, job = task_running(bridges, fakes)
    fakes.hermes.run_info[job["run_id"]] = {"status": "failed", "error": "model 500"}
    assert wait_until(lambda: tasks(bridge)[0]["state"] == "failed", timeout=40), tasks(bridge)[0]
    assert wait_until(lambda: said_in_main(bridge, fakes, job), timeout=30), \
        ("a failed task: nothing in the main conversation", agent_texts(bridge))
    said = said_in_main(bridge, fakes, job)
    assert any("failed on an error" in t and "could not finish" in t for t in said), said


def test_10_a_result_not_handed_back_before_a_restart_is_handed_back_after_it(bridges, fakes):
    bridge, job = task_running(bridges, fakes, rounds=1)
    assert wait_until(lambda: tasks(bridge)[0].get("handed_back"), timeout=60)
    before = len(handback_inputs(fakes, job))
    bridge.stop()
    # the bridge stopped after `ended` saved « done » and before `hand_back` wrote `handed_back`
    path = bridge.data / "jobs" / f"{job['id']}.json"
    saved = json.loads(path.read_text())
    saved.pop("handed_back")
    saved["finished"] = time.time()
    path.write_text(json.dumps(saved))
    bridge.start()
    assert wait_until(lambda: len(handback_inputs(fakes, job)) > before, timeout=40), \
        "a result never handed back after a restart: only in the hidden conversation"


def test_11a_words_passed_on_while_a_watch_round_waits_on_hermes_are_kept(bridges, fakes):
    bridge, job = task_running(bridges, fakes)
    run = job["run_id"]
    waiting = threading.Event()
    handle = fakes.hermes.handle

    async def slow(seen):
        if seen.method == "GET" and seen.path.rstrip("/").endswith(f"/runs/{run}"):
            waiting.set()
            await asyncio.sleep(4)
        return await handle(seen)

    fakes.hermes.handle = slow
    assert waiting.wait(30), "no watch round"
    told = call(bridge, "tell_task", {"id": job["id"], "text": "Prends plutôt la carte à 130 €."}, session="api_main")
    assert "Sent to" in text_of(told), told
    assert tasks(bridge)[0].get("passed_on"), "noted"
    time.sleep(6)
    fakes.hermes.handle = handle
    assert tasks(bridge)[0].get("passed_on"), "the watch round's older copy written over the words passed on"


def test_11b_words_a_task_never_took_are_said_when_its_status_comes_first(bridges, fakes):
    words = "Ajoute un petit mot pour l'anniversaire."
    gate = threading.Event()
    fakes.hermes.runs["r1"] = [gate, sse("run.completed", run_id="r1", output=REPORT_DONE, pending_steer=words)]
    bridge, job = task_running(bridges, fakes, rounds=10_000)
    told = call(bridge, "tell_task", {"id": job["id"], "text": words}, session="api_main")
    assert "Sent to" in text_of(told), told
    # Hermes' status says « completed » before its event stream's end reaches the bridge
    fakes.hermes.run_info["r1"] = {"status": "completed", "output": REPORT_DONE, "usage": fakes.hermes.run_usage}
    assert wait_until(lambda: tasks(bridge)[0]["state"] == "done", timeout=40)
    gate.set()
    assert wait_until(lambda: handback_inputs(fakes, job), timeout=60)
    time.sleep(2)
    note = handback_inputs(fakes, job)[0]
    assert "NOT taken into account" in note and words in note, ("the words were lost silently", note)


def test_32_a_key_comment_held_when_the_bridge_restarts_is_told_after_it(bridges, fakes):
    bridge, job = task_running(bridges, fakes, hold=3)
    told = call(bridge, "tell_person", {"text": FOUND}, session=job["session_id"])
    assert not told["isError"], told
    bridge.stop()   # its hold only in memory
    bridge.start()
    assert wait_until(lambda: FOUND in agent_texts(bridge), timeout=20), ("a key comment lost in a restart", agent_texts(bridge))


def test_28_a_card_waiting_in_a_tasks_conversation_stays_unread_when_it_is_hidden(bridges, fakes):
    main_and_task_sessions(fakes)
    seed = SCHEMA + [
        ("INSERT INTO threads (id, agent, kind, title, hidden, version, created_at, updated_at) VALUES (?,?,?,?,?,?,?,?)",
         (OLD_TASK, "wellness", "side", "🧩 Veste en laine", 0, 3, NOW, NOW)),
        ("INSERT INTO thread_segments (agent, session_id, thread_id, position, linked, added_at) VALUES (?,?,?,?,?,?)",
         ("wellness", "api_task", OLD_TASK, 0, "root", NOW)),
        ("INSERT INTO notifications (id, agent, type, thread_id, session_id, title, state, created_at, dedupe_key) "
         "VALUES (?,?,?,?,?,?,?,?,?)", ("n_reply", "wellness", "reply", OLD_TASK, "api_task", "Wellness", "open", NOW,
                                        "reply:wellness:old")),
        ("INSERT INTO notifications (id, agent, type, thread_id, session_id, title, state, created_at, dedupe_key, ref_id) "
         "VALUES (?,?,?,?,?,?,?,?,?,?)", ("n_card", "wellness", "approval", OLD_TASK, "api_task", "Wellness", "open", NOW,
                                           "approval:wellness:old", "q_old")),
    ]
    bridge = with_device(bridges, seed).start()
    hidden = lambda: {t["id"]: t for t in get(bridge, "/v1/threads", agent="wellness", include_hidden=1)["threads"]}  # noqa: E731
    assert wait_until(lambda: hidden()[OLD_TASK]["kind"] == "task", timeout=10)
    rows = {r["id"]: r for r in get(bridge, "/v1/notifications")["notifications"]}
    assert rows["n_reply"].get("read_at"), rows["n_reply"]
    assert not rows["n_card"].get("read_at"), ("a card still waiting marked read by the migration", rows["n_card"])


def task_run_asks(bridges, fakes, first):
    main_and_task_sessions(fakes)
    bridge = with_device(bridges).start()
    gate = threading.Event()
    fakes.hermes.runs["run_t"] = [first, gate, sse("run.completed", run_id="run_t", output="Fait.")]
    assert bridge.post("/v1/watch", headers=AUTH,
                       json={"agent": "wellness", "run_id": "run_t", "session_id": "api_task"}).status_code == 200
    return bridge, gate


def test_27_a_decision_on_a_tasks_card_shows_in_the_main_conversation(bridges, fakes):
    bridge, gate = task_run_asks(bridges, fakes, sse(
        "approval.request", run_id="run_t", timestamp=time.time(), kind="approval", prompt_id="q_t",
        execution_generation=1, command="rm -rf build/", description="recursive delete", choices=["once", "deny"],
        timeout_s=300))
    try:
        waiting = lambda: [a for a in get(bridge, "/v1/threads/main/timeline", agent="wellness")["pending"]["approvals"]  # noqa: E731
                           if a.get("run_id") == "run_t"]
        assert wait_until(waiting, timeout=15)
        answered = bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": "run_t",
                                                                   "request_id": "q_t", "choice": "once"})
        assert answered.status_code == 200, answered.text
        lines = lambda: [i for i in get(bridge, "/v1/threads/main/timeline", agent="wellness")["items"]  # noqa: E731
                         if i.get("kind") == "approval" and (i.get("approval") or {}).get("run_id") == "run_t"]
        assert wait_until(lines, timeout=10), "no « Accordé » line in the main conversation"
    finally:
        gate.set()


def test_33_a_question_of_a_tasks_run_waits_in_the_main_conversation(bridges, fakes):
    bridge, gate = task_run_asks(bridges, fakes, sse(
        "clarify.request", run_id="run_t", kind="clarify", prompt_id="c_t", execution_generation=1,
        question="Laine ou coton ?", choices=["Laine", "Coton"], multi_select=False))
    try:
        asked = lambda: [q for q in get(bridge, "/v1/threads/main/timeline", agent="wellness")["pending"]["questions"]  # noqa: E731
                         if q.get("run_id") == "run_t"]
        assert wait_until(asked, timeout=15), "the task's question waits nowhere the person sees"
    finally:
        gate.set()
