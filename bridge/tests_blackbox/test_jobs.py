"""Background tasks (jobs.rs), invisible since 1.2 (Alex 28/11: « Plus rien à l'écran »): started by the agent
(`start_task`), a long task in its own conversation, followed every 10 s (POLL_SECONDS), over at its hidden money limit
(`[jobs] limit_eur`, never paused for a « Continuer »), followed again after a restart; no route shows them any more
(the apps 1.0 and 1.1 must update), the tests read their files (bbkit.common `tasks`). The app's names in a task's
instructions are in the agent's language (names.rs, 2026-11-01): English for an agent with none set, like Wellness
here; French on a French place (`french_place`)."""
import json
import os
import re
import time

import pytest

from bbkit.common import AUTH, tasks
from bbkit.fakes import split_now
from bbkit.mcp import call, give_token, not_done, text_of
from bbkit.servers import wait_until

TOKEN = "f" * 64
TASK = {"title": "Écoles du quartier", "instructions": "Compare les trois écoles près de chez nous."}
NOW = "2026-10-21T08:00:00.000Z"


def words(text):
    """A task run's words without its rules' note (every run of a task carries it in its message, not as run
    instructions: background_turn.rs)."""
    head, rules = text.split("\n\n<!--bip:task-rules\n", 1)
    assert rules.endswith("\n-->")
    return head


def with_device(bridges, jobs=None):
    bridge = bridges.new()
    if jobs is not None:
        bridge.config["jobs"] = jobs
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", "[]", NOW, NOW))])
    bridge.start()
    give_token(bridge)
    return bridge


def french_place(bridge):
    """The place's language French (its Carnet's): an agent with no language of its own writes in it."""
    assert bridge.patch("/v1/notebook/settings", json={"language": "fr"}, headers=AUTH).status_code == 200


def view(bridge, job_id):
    return next(t for t in tasks(bridge) if t["id"] == job_id)


def started(bridge, task=TASK):
    result = call(bridge, "start_task", task)
    assert not result["isError"], text_of(result)
    return tasks(bridge)[-1]


@pytest.mark.slow
def test_a_task_runs_in_its_own_conversation_and_ends_with_its_report(bridges, fakes):
    bridge = with_device(bridges)
    fakes.hermes.rounds = 1
    job = started(bridge)
    assert re.fullmatch(r"t[0-9a-f]{12}", job["id"]) and job["state"] == "running" and job["session_id"] == "api_s1"
    assert (job["kind"], job["proposed_by"], job["runs"]) == ("task", "asked", 1)
    assert fakes.hermes.created == [("", {"title": "🧩 Écoles du quartier"})]
    run = fakes.hermes.seen("/v1/runs", "POST")[0].json()
    now, said = split_now(run["input"])
    assert run["session_id"] == "api_s1" and now
    assert said.startswith("Écoles du quartier\n\nCompare les trois écoles près de chez nous.\n\n<!--bip:task-rules\n")
    assert run["model_options"] == {"bip_task": True}  # task guard only, keep the agent's own thinking level
    # the rules in the turn's message, never as run instructions: the system prompt (and its prompt cache) stays the
    # conversations' (background_turn.rs, cache audit #2)
    assert "instructions" not in run
    # its report comes back as the agent's own message: never « Tâches de fond » nor a budget in its rules (1.2)
    assert "This is a background task: your person is not following this conversation" in said
    assert "Tâches de fond" not in said and "Background tasks" not in said and "budget" not in said
    stored = bridge.state_dir / "jobs" / f"{job['id']}.json"
    assert oct(os.stat(stored).st_mode & 0o777) == "0o600" and json.loads(stored.read_text())["run_id"] == "r1"
    assert wait_until(lambda: view(bridge, job["id"])["state"] == "done", timeout=25)
    done = view(bridge, job["id"])
    assert done["report"].startswith("Rapport") and done["finished"]
    # The run's own usage at the end, not the counters' guess (the hand-back turn's added after, handback.rs).
    assert done["tokens"]["output"] >= 5_000
    # no push of a task's own, no silent hint for screens that are gone
    time.sleep(1.0)
    assert not [p for p in fakes.apns.payloads() if p.get("t") == "task"]
    assert not [h for h in fakes.apns.hints() if h.get("job") == job["id"]]
    assert "jobs" not in bridge.get("/v1/status", headers=AUTH).json()


@pytest.mark.slow
@pytest.mark.parametrize("engine", ["hermes", "rust"])
def test_repeated_refusals_report_the_first_unfinished_step_without_another_turn(bridges, fakes, engine, request):
    import base64

    from bbkit.common import sse
    from test_sealed_push import new_key, open_enc, register
    from test_threads_send import page

    todos = [{"id": "1", "content": "Ouvrir la recherche Airbnb Lille 22-23 déc, 2 adultes", "status": "in_progress"},
             {"id": "2", "content": "Collecter les liens", "status": "pending"}]
    if engine == "rust":
        import sqlite3
        from pathlib import Path
        from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge

        def answer(body):
            n = len(model.calls)
            if n > 4:
                return {"content": "Unexpected extra model call."}
            # The bridge answers this invalid request with a plain refusal (isError false).
            name, args = ("todo_list", {"todos": todos}) if n == 1 else (
                "mcp__bipagents__start_task", {"title": "x", "instructions": "No"})
            return {"tool_calls": [{"index": 0, "id": f"tc_{n}", "type": "function",
                                    "function": {"name": name, "arguments": json.dumps(args)}}]}

        model = MockOpenAI(answer).start()
        request.addfinalizer(model.stop)
        bridge = _setup_rust_bridge(bridges, model.url)
        assert bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).is_success
        db = Path(bridge.config["hermes"]["home"]) / "profiles" / "wellness" / "state.db"
        with sqlite3.connect(db) as conn:
            conn.execute("INSERT INTO sessions(id,title,profile_name,started_at,message_count) "
                         "VALUES('api_lille','Lille','wellness',1,1)")
            conn.execute("INSERT INTO messages(session_id,role,content,timestamp) VALUES('api_lille','user','Les liens ?',1)")
    else:
        bridge = bridges.new().start()
        give_token(bridge)
        hermes = fakes.hermes
        hermes.add_session("api_lille", [{"role": "user", "content": "Les liens ?"}], title="Lille")
        hermes.rounds = 1000  # keep the run open until the bridge has received its steps
        hermes.run_usage = {"input_tokens": 800, "output_tokens": 80, "bip_task_refusals": True}
        hermes.run_output = "Tell me how to proceed."
        hermes.runs["r1"] = [sse("run.started", run_id="r1"), sse("todo.updated", run_id="r1", todos=todos, revision=1)]
    private, public = new_key()
    assert register(bridge, TOKEN, base64.b64encode(public).decode()).json()["sealed"]
    french_place(bridge)
    fakes.pocket.delay = 0.5  # the message is visible even while its audio is still being prepared
    task = {"title": "Weekend Lille", "instructions": "Donne-moi cinq liens directs."}
    assert not call(bridge, "start_task", task, session="api_lille")["isError"]
    assert wait_until(lambda: tasks(bridge)[0].get("steps", {}).get("total") == 2, timeout=30)
    if engine == "hermes":
        hermes.rounds = 1
    assert wait_until(lambda: tasks(bridge)[0].get("handed_back"), timeout=45)
    done = tasks(bridge)[0]
    assert done["reason"] == "loop" and done["handed_back"]["by_agent"] is False
    if engine == "rust":
        assert len(model.calls) == 4  # plan, then three refusals, no report turn
        assert done["refusal_loop"] and done["tokens"]["output"] == 40
        replies = [m for m in model.calls[-1]["messages"] if m["role"] == "tool" and m["tool_call_id"] != "tc_1"]
        assert len(replies) == 2 and all("Not " in m["content"] for m in replies)
    else:
        assert len(hermes.seen("/v1/runs", "POST")) == 1
    # Read the conversation where the person asked. The push follows asynchronously, after audio preparation.
    thread = bridge.get("/v1/threads/resolve", headers=AUTH, params={"agent": "wellness", "session_id": "api_lille"})
    assert thread.status_code == 200, thread.text
    conversation = thread.json()["thread"]["id"]
    expected = ("Je n’avançais plus sur « Weekend Lille ». "
                "Bloqué à : Ouvrir la recherche Airbnb Lille 22-23 déc, 2 adultes. Indique-moi une autre piste.")
    items = page(bridge, conversation)["items"]
    matches = [item for item in items if item.get("text") == expected]
    assert len(matches) == 1, items

    def pushes():
        return [p for p in fakes.apns.payloads() if p.get("m") == matches[0]["id"]]

    assert wait_until(pushes)
    [push] = pushes()
    assert push["c"] == conversation
    assert open_enc(push["enc"], "wellness", private, public)["body"] == expected


@pytest.mark.slow
def test_a_task_asked_again_gets_a_numbered_conversation_when_its_title_is_taken(bridges, fakes):
    bridge = with_device(bridges)
    fakes.hermes.unique_titles = True
    fakes.hermes.add_session("api_old", [], title="🧩 Écoles du quartier")   # the same task, cancelled before
    started(bridge)
    assert fakes.hermes.created == [("", {"title": "🧩 Écoles du quartier (2)"})]


def test_a_task_stops_at_its_hidden_limit_and_is_over(bridges, fakes):
    """1.2: a hidden, hard limit (here 0.01 €, five times that at home); at it the run is stopped and the task is over
    (« limit »), never paused for a « Continuer (+0,20 €) »: nothing can resume it."""
    bridge = with_device(bridges, jobs={"limit_eur": 0.01})
    french_place(bridge)   # the instructions in French
    fakes.hermes.rounds, fakes.hermes.step = 50, 60_000
    job = started(bridge)
    assert "This is a background task: your person is not following this conversation" in \
        fakes.hermes.started["r1"]["input"]
    assert job["budget_eur"] == pytest.approx(0.05)
    assert wait_until(lambda: view(bridge, job["id"])["state"] == "done", timeout=45)
    over = view(bridge, job["id"])
    assert over["reason"] == "limit" and fakes.hermes.seen("/v1/runs/r1/stop", "POST")
    assert over["tokens"]["input"] >= 100_000 * 20 // 21   # counted from the conversation's counters
    assert bridge.post(f"/v1/jobs/{job['id']}/resume", headers=AUTH, json={"budget_eur": 3.0}).status_code == 404
    assert not [p for p in fakes.apns.payloads() if p.get("t") == "task"]


def test_start_task_with_no_task_in_it_names_the_right_tools(bridges, fakes):
    """5/11 (token lab, GLM-5.3 Flash): a call meant for ask_secret ended on the task tool's in-view name with
    {"prompt": "No", "title": "x"}. Nothing started (a task « x » would run), the right tools named. The tool takes
    no budget any more, and `propose_task` is gone (an idea of the agent's own is asked in words)."""
    bridge = with_device(bridges)
    junk = call(bridge, "start_task", {"title": "x", "instructions": "No"})
    assert not_done(junk) and "ask_secret" in text_of(junk) and "sandbox_sites_request" not in text_of(junk), junk
    assert tasks(bridge) == []
    gone = call(bridge, "propose_task", {"title": "Dossier location", "prompt": "Prépare le dossier."})
    assert gone["isError"] or not_done(gone), gone
    assert tasks(bridge) == []


def test_the_same_task_again_is_not_started_twice(bridges, fakes):
    """The cards lab of 14/11 (GLM-5.3 Flash, a watcher's turn): the same call again and again, each one a new task,
    until the brake stopped the turn; the next turn began with it again. The same task already under way: not started
    again, said plainly."""
    bridge = with_device(bridges)
    fakes.hermes.rounds = 1000
    args = {"title": "Supprimer la page", "instructions": "Delete the page with id paiement-de-la-place."}
    first = call(bridge, "start_task", args)
    assert not first["isError"] and text_of(first).startswith("Started in the background"), first
    for again in ({**args}, {**args, "title": "Supprimer la page en double"},
                  {**args, "instructions": "  delete the page with id  paiement-de-la-place. "}):
        said = call(bridge, "start_task", again)
        assert not said["isError"] and text_of(said).startswith("Already under way: « Supprimer la page »"), said
        assert "Don't start it again" in text_of(said)
    assert len(tasks(bridge)) == 1
    # another task: started
    other = call(bridge, "start_task", {**args, "instructions": "Prépare le dossier de location."})
    assert text_of(other).startswith("Started in the background"), other


@pytest.mark.slow
def test_after_a_restart_a_finished_run_is_read_from_its_conversation(bridges, fakes):
    bridge = with_device(bridges)
    fakes.hermes.rounds = 1000
    job = started(bridge, {"title": "Recherche", "instructions": "Cherche tout sur les mutuelles."})
    bridge.stop()
    fakes.hermes.forget_runs = True             # Hermes restarted meanwhile: the run is gone, its turns stay
    fakes.hermes.messages[("", job["session_id"])] = [{"role": "user", "content": "Recherche\n\nCherche."},
                                                      {"role": "assistant", "content": "Voici le rapport."}]
    bridge.start(write=False)
    assert wait_until(lambda: view(bridge, job["id"])["state"] == "done", timeout=25)
    assert view(bridge, job["id"])["report"] == "Voici le rapport."


def test_the_tasks_routes_are_gone(bridge, fakes):
    # `GET /v1/jobs` stays for the apps before 1.2, an empty list (test_the_old_apps_list_of_tasks_is_empty)
    for method, path in (("POST", "/v1/agents/wellness/jobs"),
                         ("POST", "/v1/jobs/t000000000000/pause"), ("POST", "/v1/jobs/nonsense/resume"),
                         ("DELETE", "/v1/jobs/t000000000000"), ("POST", "/v1/jobs/mail-scan:wellness/pause")):
        answer = bridge.request(method, path, headers=AUTH, json={} if method == "POST" else None)
        assert answer.status_code in (404, 405), (method, path, answer.status_code)


def test_a_task_counts_its_euros_as_the_month_s_credit_does(bridges, fakes):
    """Alex, 2026-11-04 (offer place): a task paused at « 5 % of the month », his credit still about 97 % left
    afterwards. Its budget counted every prompt token at the full input price; the router bills the cache reads (most
    of a task's prompt) at a fifth of it, and the month's credit is the router's count. Now: fresh input, cache reads
    and output at the model's prices (here `[jobs] price_*`, the guichet's list on an offer place, task_cost.rs), the
    hub stopping the run before a call past its hidden limit."""
    from bbkit.common import sse

    # GLM-5.3 Flash at EUrouter; the limit 0.003 €, five times that here (a home install): 0.015 €
    bridge = with_device(bridges, jobs={"price_in": 0.10, "price_cached": 0.02, "price_out": 0.35, "limit_eur": 0.003})
    fakes.hermes.rounds = 1000

    def usage(call, last, total_in, cached, out):
        return sse("model.usage", run_id="r1", call=call, input_tokens=last, output_tokens=300,
                   totals={"input_tokens": total_in, "output_tokens": out, "cache_read_tokens": cached})

    fakes.hermes.runs["r1"] = [usage(1, 95_000, 95_000, 90_000, 900),
                               sse("tool.started", run_id="r1", tool="read_file", preview="a.md"),
                               usage(2, 300_000, 400_000, 380_000, 3_000),
                               sse("tool.started", run_id="r1", tool="read_file", preview="b.md")]
    job = started(bridge, {"title": "Connecteur", "instructions": "Installe le connecteur Garmin."})
    assert wait_until(lambda: view(bridge, job["id"])["state"] == "done", timeout=45)
    over = view(bridge, job["id"])
    # counted in full, its first call alone (95.9k tokens) was 0.048 € at the old prices, three times this limit;
    # billed, it is 0.0026 €: it went on to its second call, whose next one would pass 0.015 €
    assert over["reason"] == "limit" and fakes.hermes.seen("/v1/runs/r1/stop", "POST")
    assert over["tokens"]["cached"] == 380_000 and over["tokens"]["output"] >= 3_000
    bill = (20_000 * 0.10 + 380_000 * 0.02 + 3_000 * 0.35) / 1e6
    assert over["eur"] >= bill - 1e-6 and over["budget_eur"] == pytest.approx(0.015)


def test_a_home_task_counts_its_cache_reads_lightly(bridges, fakes):
    """Alex, 2026-11-12, his home install (his own model): each step's conversation, read again from the cache,
    counted as fresh input. Now at home a cache read counts a tenth of a fresh input token (task_cost.rs
    HOME_CACHE_WEIGHT, no `[jobs] price_cached` here). Still a ceiling: the hub stops the run before a call past its
    hidden limit (here 0.01 €, five times that at home: 0.05 €)."""
    from bbkit.common import sse

    bridge = with_device(bridges, jobs={"limit_eur": 0.01})   # the `[notebook]` prices: 0.50 / 1.50 €, cache 0.05
    fakes.hermes.rounds = 1000

    def usage(call, last, total_in, cached, out):
        return sse("model.usage", run_id="r1", call=call, input_tokens=last, output_tokens=300,
                   totals={"input_tokens": total_in, "output_tokens": out, "cache_read_tokens": cached})

    fakes.hermes.runs["r1"] = [usage(1, 95_000, 95_000, 90_000, 900),
                               sse("tool.started", run_id="r1", tool="read_file", preview="a.md"),
                               usage(2, 300_000, 400_000, 380_000, 3_000),
                               sse("tool.started", run_id="r1", tool="read_file", preview="b.md")]
    job = started(bridge, {"title": "Connecteur", "instructions": "Installe le connecteur Garmin."})
    assert wait_until(lambda: view(bridge, job["id"])["state"] == "done", timeout=45)
    over = view(bridge, job["id"])
    # with the cache at the input price its first call (0.049 €) and the next one would have passed 0.05 €: stopped
    # after one call; now 0.0084 €, it went on to its second, whose next one would pass it
    assert over["reason"] == "limit" and fakes.hermes.seen("/v1/runs/r1/stop", "POST")
    assert over["tokens"]["cached"] == 380_000
    assert over["eur"] >= (20_000 * 0.50 + 380_000 * 0.05 + 3_000 * 1.50) / 1e6 - 1e-6


def test_the_old_apps_list_of_tasks_is_empty(bridge, fakes):
    """An app before 1.2 still reads `GET /v1/jobs` (its Boîte's tasks): an empty list, the tasks being invisible
    since 1.2, never a 404 it takes for an error (compat of the 1.1 apps, release battery 1/12)."""
    got = bridge.get("/v1/jobs", headers=AUTH)
    assert got.status_code == 200 and got.json() == {"jobs": []}, got.text
