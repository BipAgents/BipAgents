"""verif-c (review Google 1.2.2 of 11/12, findings 9, 10, 11, 27, 28, 32, 33): each test states what Alex's rules want;
each failed before its fix."""
import asyncio
import json
import threading
import time

from starlette.responses import JSONResponse

from bbkit.common import AUTH, tasks
from bbkit.fakes import sse
from bbkit.mcp import call, give_token, text_of
from bbkit.servers import wait_until

from test_tasks_one_conversation import (FOUND, NOW, OLD_TASK, SCHEMA, REPORT_DONE, agent, agent_texts, get,
                                         handback_inputs, main_and_task_sessions, task_running, user, with_device)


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
    assert any("Terra Moka" in t and "failed on an error" in t and "one short sentence" in t
               and "never guess or claim success" in t for t in said), said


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


# --- Branch C2 red tests (retours-google-correctifs.md: A12, A15, A16, A17) -----------------------------------------

def test_c2_a12_failed_task_brief_on_silent_never_says_cest_fait(bridges, fakes):
    """A12 (#9): after [SILENT] the main thread gets one failure line, never a claim of success."""
    bridge, job = task_running(bridges, fakes)
    before = agent_texts(bridge)
    # person spoke in main after the task started -> newer_rule lets the hand-back turn answer [SILENT]
    fakes.hermes.messages[("", "api_main")].append(
        {"role": "user", "content": "Au fait j'ai changé d'avis", "timestamp": time.time() + 5})
    fakes.hermes.rounds = 1
    fakes.hermes.run_output = "[SILENT]"
    fakes.hermes.run_info[job["run_id"]] = {"status": "failed", "error": "model 500"}
    assert wait_until(lambda: tasks(bridge)[0].get("handed_back"), timeout=40), tasks(bridge)[0]
    # The brief no longer echoes the title. Check the task identity on the hand-back and the visible delta.
    assert any("Terra Moka" in t and "failed on an error" in t for t in said_in_main(bridge, fakes, job))
    texts = agent_texts(bridge)
    assert texts[:len(before)] == before
    assert texts[len(before):] in (["Work stopped before I could check the result."],
                                   ["Le travail s’est interrompu avant que je puisse vérifier le résultat."]), texts


def test_c2_a15_clarify_approve_touches_main_and_approvals_hides_task_session(bridges, fakes):
    """A15 (#33/#28.2): GET /v1/approvals must not expose hidden task/routine sessions on Hermes approvals/questions,
    and POST /v1/approve on a task's clarify question must bump main's timeline version."""
    bridge, gate = task_run_asks(bridges, fakes, sse(
        "clarify.request", run_id="run_t", kind="clarify", prompt_id="c_t", execution_generation=1,
        question="Laine ou coton ?", choices=["Laine", "Coton"], multi_select=False))
    try:
        asked = lambda: [q for q in get(bridge, "/v1/threads/main/timeline", agent="wellness")["pending"]["questions"]  # noqa: E731
                         if q.get("run_id") == "run_t"]
        assert wait_until(asked, timeout=15)
        approvals = get(bridge, "/v1/approvals", agent="wellness")
        q_row = next(q for q in approvals["questions"] if q.get("run_id") == "run_t")
        assert q_row.get("session_id") != "api_task", ("GET /v1/approvals leaked hidden session", q_row)
        assert q_row.get("session_id") == "api_main", q_row
        v_before = get(bridge, "/v1/threads/main/timeline", agent="wellness")["version"]
        ans = bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": "run_t",
                                                             "request_id": "c_t", "answer": "Laine"})
        assert ans.status_code == 200, ans.text
        v_after = get(bridge, "/v1/threads/main/timeline", agent="wellness")["version"]
        assert v_after > v_before, f"main timeline version did not bump on clarify approve ({v_before} -> {v_after})"
    finally:
        gate.set()

    # also check Hermes approval.request from a hidden task session in GET /v1/approvals
    gate2 = threading.Event()
    fakes.hermes.runs["run_t2"] = [
        sse("approval.request", run_id="run_t2", timestamp=time.time(), kind="approval", prompt_id="q_t2",
            execution_generation=1, command="rm -rf build/", description="recursive delete",
            choices=["once", "deny"], timeout_s=300),
        gate2, sse("run.completed", run_id="run_t2", output="Fait."),
    ]
    try:
        assert bridge.post("/v1/watch", headers=AUTH,
                           json={"agent": "wellness", "run_id": "run_t2", "session_id": "api_task"}).status_code == 200
        assert wait_until(lambda: any(i.get("run_id") == "run_t2"
                                      for i in get(bridge, "/v1/approvals", agent="wellness")["items"]), timeout=15)
        a_row = next(i for i in get(bridge, "/v1/approvals", agent="wellness")["items"] if i.get("run_id") == "run_t2")
        assert a_row.get("session_id") != "api_task", ("GET /v1/approvals leaked hidden session on approval", a_row)
        assert a_row.get("session_id") == "api_main", a_row
    finally:
        gate2.set()


def test_c2_a16_routine_reply_on_empty_main_is_kept_in_posted_for_main(bridges, fakes):
    """A16 (#27.1): a routine's reply shown in an empty main conversation must be kept in posted.rs under main's
    thread so the agent sees it when the person sends their first message in main."""
    from test_triggers import make as make_trigger, setup as setup_trigger, turns as trigger_turns
    bridge = setup_trigger(bridges, fakes)
    bridge.config["agents"]["vie"] = {"display_name": "Vie", "hermes_url": f"{fakes.hermes.url}/p/vie",
                                      "hermes_key": "k" * 32}
    bridge.start()
    made = make_trigger(bridge, agent="vie", name="Courses", prompt="Ajoute à la liste.", kind="link")
    fakes.hermes.run_output = "C'est noté : lait et pain."
    assert bridge.post(made["link"]["path"], json={"texte": "lait, pain"}).status_code == 202
    assert wait_until(lambda: trigger_turns(fakes), timeout=20)
    assert wait_until(
        lambda: any("C'est noté : lait et pain." in (i.get("text") or "")
                    for i in get(bridge, "/v1/threads/main/timeline", agent="vie").get("items", [])),
        timeout=20,
    )
    before_runs = set(fakes.hermes.started.keys())
    sent = bridge.post("/v1/threads/main/messages", headers=AUTH,
                       json={"agent": "vie", "client_id": "c_empty_main_1", "text": "Tu as noté quoi ?"})
    assert sent.status_code in (200, 201, 202), sent.text
    assert wait_until(lambda: set(fakes.hermes.started.keys()) - before_runs, timeout=20)
    new_run_id = next(iter(set(fakes.hermes.started.keys()) - before_runs))
    main_input = fakes.hermes.started[new_run_id]["input"]
    assert "C'est noté : lait et pain." in main_input, (
        "routine reply on empty main was not kept in posted for main's next message", main_input)


def test_c2_a16_task_end_on_empty_main_is_delivered(bridges, fakes):
    """A16 (#27.1): a task with from_session=None finishing when main has no Hermes session yet must still deliver
    its result to main instead of returning silently."""
    fakes.hermes.v0225 = True
    bridge = with_device(bridges)
    jobs_dir = bridge.data / "jobs"
    jobs_dir.mkdir(parents=True, exist_ok=True)
    job = {
        "id": "t00000000a161", "agent": "wellness", "title": "Mutuelles famille",
        "state": "done", "session_id": "api_task_empty", "from_session": None,
        "report": "Trois mutuelles comparées : Alan 142 €, Harmonie 128 €.",
        "created": time.time() - 60, "started": time.time() - 50, "finished": time.time() - 5,
        "hand_back_due": True, "runs": 1,
    }
    (jobs_dir / "t00000000a161.json").write_text(json.dumps(job))
    bridge.start()
    assert wait_until(lambda: tasks(bridge)[0].get("handed_back"), timeout=25), tasks(bridge)[0]
    texts = agent_texts(bridge)
    assert any("Mutuelles famille" in (t or "") or "142" in (t or "") for t in texts), (
        "task result on empty main never delivered", texts)


def test_c2_a16_routine_trigger_card_is_placed_and_taken(bridges, fakes):
    """A16 (#27.4): a routine_trigger card created outside the person's own chat turn must be placed in
    card-places.json (place_new) and marked taken so it shows in the conversation and does not spuriously resume."""
    bridge, job = task_running(bridges, fakes)
    res = call(bridge, "routine_trigger",
               {"action": "create", "name": "Alerte colis", "kind": "link", "prompt": "Préviens-moi."},
               session=job["session_id"])
    assert not res["isError"] and "waits for your person" in text_of(res).lower(), text_of(res)
    places_file = bridge.data / "card-places.json"
    assert places_file.exists(), "card-places.json not written for routine_trigger card"
    places = json.loads(places_file.read_text())
    trig_keys = [k for k in places if k.startswith("bip-trig-")]
    assert trig_keys, f"no bip-trig- entry in card-places.json: {places}"
    assert places[trig_keys[0]].get("taken") is True, places[trig_keys[0]]


def test_c2_a17_tell_task_restarts_immediately_when_run_just_finished_before_poll(bridges, fakes):
    """A17 (#26): if Hermes already finished the task run and steer fails while watch() hasn't polled yet
    (10s poll window), tell_task must detect the ended run immediately and restart the task."""
    fakes.hermes.v0225 = True
    fakes.hermes.rounds = 10_000
    fakes.hermes.add_session("api_main", [user("Achète la carte cadeau Terra Moka"), agent("Je m'en occupe.")],
                             title="Bot Chat", last_active=time.time() - 30, started_at=1)
    bridge = with_device(bridges)
    bridge.config["jobs"] = {"poll_seconds": 30}
    bridge.start()
    give_token(bridge)
    made = call(bridge, "start_task", {"title": "Carte cadeau Terra Moka", "instructions": "Acheter."},
                session="api_main")
    assert not made["isError"], text_of(made)
    [job] = tasks(bridge)
    run_id = job["run_id"]
    # Hermes already finished this run, while disk still says "running" (poll is 30s!).
    # D2 (c4): a transient 500 on /steer must NOT trigger immediate restart; only a real 409 (run already finished)
    # must detect the ended run immediately and restart the task.
    fakes.hermes.run_info[run_id] = {"status": "completed", "output": REPORT_DONE, "usage": fakes.hermes.run_usage}
    orig_handle = fakes.hermes.handle
    steer_status = {"code": 500}

    async def fail_steer_on_finished(seen):
        if seen.method == "POST" and seen.path.rstrip("/").endswith(f"/runs/{run_id}/steer"):
            return JSONResponse({"detail": "steer failed"}, status_code=steer_status["code"])
        return await orig_handle(seen)

    fakes.hermes.handle = fail_steer_on_finished
    try:
        # 1. Transient 500 must NOT be treated as a finished-run 409.
        told_500 = call(bridge, "tell_task", {"id": job["id"], "text": "Ajoute un mot."}, session="api_main")
        assert "Not passed on" in text_of(told_500), text_of(told_500)
        assert "started again" not in text_of(told_500), text_of(told_500)
        assert tasks(bridge)[0]["run_id"] == run_id, "500 on /steer must not settle or restart the running task"

        # 2. Real 409 (run already completed) detects the ended run immediately and restarts.
        steer_status["code"] = 409
        t0 = time.monotonic()
        told = call(bridge, "tell_task", {"id": job["id"], "text": "Ajoute aussi un message d'anniversaire."},
                    session="api_main")
        elapsed = time.monotonic() - t0
    finally:
        fakes.hermes.handle = orig_handle
    assert not told["isError"], text_of(told)
    assert "started again" in text_of(told), text_of(told)
    assert tasks(bridge)[0]["run_id"] != run_id, "409 on /steer must restart on a new run"
    assert elapsed < 10.0, f"tell_task waited too long ({elapsed:.1f}s)"


def test_c2_a17_second_run_fallback_is_not_dropped_by_outbox_dedupe(bridges, fakes):
    """A17 (#26): when run 1 and run 2 both deliver fallback Boîte messages, run 2's message must use a distinct
    Outbox key so it is not deduplicated/dropped against run 1's `handback:{job_id}`."""
    fakes.hermes.v0225 = True
    fakes.hermes.rounds = 1
    fakes.hermes.run_output = "Résultat premier passage unique."
    fakes.hermes.add_session("api_main", [user("Compare les offres"), agent("Je m'en occupe.")],
                             title="Bot Chat", last_active=time.time() - 30, started_at=1)
    bridge = with_device(bridges)
    bridge.config["jobs"] = {"poll_seconds": 1}
    bridge.start()
    give_token(bridge)

    # Make hand-back runs in api_main fail so both run 1 and run 2 fall back to Boîte template delivery
    orig_handle = fakes.hermes.handle

    async def fail_main_handback(seen):
        if seen.method == "POST" and seen.path.rstrip("/").endswith("/runs"):
            body = json.loads(seen.body or b"{}")
            if body.get("session_id") == "api_main" and "<!--bip:task" in body.get("input", ""):
                return JSONResponse({"detail": "main busy"}, status_code=500)
        return await orig_handle(seen)

    fakes.hermes.handle = fail_main_handback
    try:
        made = call(bridge, "start_task", {"title": "Comparaison offres", "instructions": "Comparer."},
                    session="api_main")
        assert not made["isError"], text_of(made)
        [job] = tasks(bridge)
        assert wait_until(lambda: tasks(bridge)[0].get("handed_back"), timeout=40), tasks(bridge)[0]
        assert wait_until(lambda: any("premier passage unique" in (t or "") for t in agent_texts(bridge)),
                          timeout=15), agent_texts(bridge)

        # Restart via tell_task -> run 2 with distinct report
        fakes.hermes.run_output = "Résultat second passage exclusif."
        told = call(bridge, "tell_task", {"id": job["id"], "text": "Ajoute la deuxième boutique."}, session="api_main")
        assert not told["isError"] and "started again" in text_of(told), text_of(told)
        assert wait_until(lambda: tasks(bridge)[0].get("runs", 0) >= 2 and tasks(bridge)[0].get("handed_back"),
                          timeout=40), tasks(bridge)[0]
        assert wait_until(lambda: any("second passage exclusif" in (t or "") for t in agent_texts(bridge)),
                          timeout=15), ("run 2 fallback dropped by outbox key collision!", agent_texts(bridge))
    finally:
        fakes.hermes.handle = orig_handle
