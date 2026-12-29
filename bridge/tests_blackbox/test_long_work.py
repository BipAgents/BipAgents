"""Long work handed to background tasks (decided 2026-10-22; invisible since 1.2, Alex 28/11): `start_task` under the
hidden money limit (`[jobs] limit_eur`, 1 € at the `[notebook]` prices, five times that at home), never a budget said
to the agent; `notebook_fill`; « Remplir mon Carnet » for every agent in turn (`/v1/notebook/fill`); and the bridge's
safety net, which steers a conversation turn once to hand the rest over after 90 s of work (`[jobs] handoff_seconds`,
Alex 08/12), at its next tool call: never a turn that browses (Alex 23/12), never while a sub-agent works (2026-10-24), never a turn writing its answer; a steered run that stops without handing over gets its
task from the bridge, said in the run (or why it couldn't) unless the agent's words already said it."""
import itertools
import json
import threading
import time

import httpx

import pytest

from bbkit.common import AUTH, read_sse, sse, in_session, boite_items, tasks
from bbkit.mcp import call, give_token, not_done, rpc, text_of
from bbkit.servers import wait_until

# the hidden limit: 1 € five times at home (jobs.rs HOME_LIMIT_SCALE)
LIMIT_EUR = 5.0


def jobs(bridge):
    """The tasks as the bridge keeps them (no route since 1.2)."""
    return tasks(bridge)


def offer_place(bridge):
    """A place of the all-included offer: its guichet token (test_card_payments.py's), before the start."""
    settings = bridge.home / ".config" / "bipagents" / "backup.json"
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text(json.dumps({"url": "https://guichet.test/v1/backup", "token": "t1"}))


def test_start_task_starts_a_task_under_the_hidden_limit(bridges, fakes):
    bridge = bridges.new().start()
    give_token(bridge)
    fakes.hermes.rounds = 1000
    names = [t["name"] for t in rpc(bridge, "tools/list").json()["result"]["tools"]]
    assert "start_task" in names and "notebook_fill" in names and "propose_task" not in names
    result = call(bridge, "start_task", {"title": "Tri des mails", "instructions": "Trie mes mails de la semaine."})
    assert not result["isError"], text_of(result)
    # never a budget said (1.2): the agent tells its person what it started, its report comes back here
    assert text_of(result).startswith("Started in the background: it works on its own while you go on with your person")
    assert "€" not in text_of(result) and "token" not in text_of(result) and "Background tasks" not in text_of(result)
    job = jobs(bridge)[0]
    assert (job["state"], job["proposed_by"], job["budget_eur"]) == ("running", "asked", LIMIT_EUR)
    assert job["title"] == "Tri des mails" and job["prompt"] == "Trie mes mails de la semaine."
    run = fakes.hermes.started["r1"]
    assert run["input"].startswith("Tri des mails\n\nTrie mes mails de la semaine.\n\n<!--bip:task-rules\nThis is a background task")
    assert not run.get("instructions")
    # five tasks of one agent at once (three 19/11, five 24/11): the sixth is refused, with what to do instead (asked
    # from the person's conversation, which says its session: patch 0028)
    more = [call(bridge, "start_task", {"title": f"Autre {n}", "instructions": f"Encore une, la n° {n}."},
                 session="api_person") for n in (2, 3, 4, 5, 6)]
    assert [not_done(m) for m in more] == [False, False, False, False, True]
    assert text_of(more[4]) == ("Not started: this agent already has five background tasks running. "
                                "Do what you can here, or tell your person it has to wait.")


def test_start_task_takes_no_budget(bridges, fakes):
    """1.2: the tool has no budget any more (Alex 28/11); one a model still names is ignored: every task stops at the
    same hidden limit."""
    bridge = bridges.new().start()
    give_token(bridge)
    fakes.hermes.rounds = 1000
    for named in (1.5, 0.01, 0):
        made = call(bridge, "start_task", {"title": f"Recherche {named}", "instructions": f"Cherche les mutuelles ({named}).",
                                           "budget_eur": named}, session="api_person")
        assert not made["isError"] and text_of(made).startswith("Started in the background"), text_of(made)
        task = next(j for j in jobs(bridge) if j["title"] == f"Recherche {named}")
        assert task["budget_eur"] == LIMIT_EUR


def test_on_a_place_of_the_offer_the_limit_is_the_offers(bridges, fakes):
    # (a task started there waits for the place's room, read from this machine's disk and memory, heavy_work.rs)
    bridge = bridges.new()
    offer_place(bridge)
    bridge.start()
    give_token(bridge)
    made = call(bridge, "start_task", {"title": "Grosse recherche", "instructions": "Cherche les mutuelles."})
    assert not made["isError"] and "€" not in text_of(made) and "token" not in text_of(made), text_of(made)
    assert jobs(bridge)[0]["budget_eur"] == 1.0


def test_the_limit_is_configured(bridges, fakes):
    bridge = bridges.new()
    bridge.config["jobs"] = {"limit_eur": 0.55}
    bridge.start()
    give_token(bridge)
    fakes.hermes.rounds = 1000
    result = call(bridge, "start_task", {"title": "Comparatif", "instructions": "Compare 10 appartements."})
    assert text_of(result).startswith("Started in the background")
    assert jobs(bridge)[0]["budget_eur"] == 2.75   # 0.55 €, five times at home


def test_notebook_fill_starts_the_carnets_task(bridges, fakes):
    bridge = bridges.new().start()
    give_token(bridge)
    fakes.hermes.rounds = 1000
    result = call(bridge, "notebook_fill", {})
    assert not result["isError"]
    assert text_of(result).startswith("Started in the background")
    job = jobs(bridge)[0]
    assert (job["title"], job["template"], job["proposed_by"]) == ("Fill the Notebook", "notebook_fill", "asked")
    # the Carnet by its English name, as the agent's person reads it (names.rs)
    assert job["prompt"].startswith("Fill your person's Notebook from what you already know about them")
    assert "session_search" in fakes.hermes.started["r1"]["input"]
    assert fakes.hermes.created == [("", {"title": "🧩 Fill the Notebook"})]


@pytest.mark.slow
def test_fill_my_carnet_goes_through_each_agent_in_turn(bridges, fakes):
    bridge = bridges.new()
    bridge.config["agents"]["Coach"] = {"display_name": "Coach", "hermes_url": f"{fakes.hermes.url}/p/coach",
                                        "hermes_key": "coach-key"}
    bridge.start()
    assert bridge.get("/v1/notebook/fill", headers=AUTH).json()["state"] == "idle"
    fakes.hermes.rounds = 1
    started = bridge.post("/v1/notebook/fill", headers=AUTH)
    assert started.status_code == 200, started.text
    view = started.json()
    assert (view["state"], view["total"], view["done"]) == ("running", 2, 0)
    assert [a["agent"] for a in view["agents"]] == ["wellness", "coach"]
    twice = bridge.post("/v1/notebook/fill", headers=AUTH)
    assert twice.status_code == 409 and twice.json() == {"detail": "the Carnet is being filled already"}

    def state():
        return bridge.get("/v1/notebook/fill", headers=AUTH).json()

    assert wait_until(lambda: state()["current"] == "wellness", timeout=10)
    assert wait_until(lambda: state()["state"] == "done", timeout=60)
    done = state()
    assert done["done"] == 2 and [a["state"] for a in done["agents"]] == ["done", "done"]
    # one after the other: the coach's task started once the first one ended
    assert [r["agent"] for r in fakes.hermes.started.values()] == ["", "coach"]
    assert {j["agent"]: j["template"] for j in jobs(bridge)} == {"wellness": "notebook_fill", "coach": "notebook_fill"}
    assert bridge.post("/v1/notebook/fill", headers=AUTH, json={"agents": ["ghost"]}).status_code == 404


def test_fill_my_carnet_stops(bridges, fakes):
    bridge = bridges.new().start()
    fakes.hermes.rounds = 1000
    assert bridge.post("/v1/notebook/fill", headers=AUTH, json={"agents": ["wellness"]}).json()["total"] == 1
    stopped = bridge.delete("/v1/notebook/fill", headers=AUTH).json()
    assert stopped["state"] == "stopped"


PREVIEWS = itertools.count()


def tools(run_id, count, tool="web_search"):
    # previews all different: the same call three times is a loop the brake stops (test_loop_brake.py)
    return [sse("tool.started", run_id=run_id, tool=tool, preview=f"x {next(PREVIEWS)}") for _ in range(count)]


def browsed(run_id, count, tool="mcp_stealth_click_element"):
    """Quick browser actions, each answered at once."""
    out = []
    for _ in range(count):
        out += [sse("tool.started", run_id=run_id, tool=tool, preview=f"x {next(PREVIEWS)}"),
                sse("tool.completed", run_id=run_id, tool=tool, error=False)]
    return out


# the tests' limit (`[jobs] handoff_seconds`, 90 by default: Alex 08/12 « OK après 90 s »), and a pause past it; 3 s,
# not 1: under the parallel suite's load a quick run's events reached the bridge more than 1 s after its watch (08/12)
SECONDS = 3
PAST = SECONDS + 0.5


def slow(run_id, before, after, tool="web_search"):
    """A turn that works past the limit: `before` calls, a pause past it, then `after` calls."""
    return tools(run_id, before, tool) + [PAST] + tools(run_id, after, tool)


def test_a_long_conversation_run_is_steered_once_to_hand_over(bridges, fakes):
    bridge = bridges.new()
    bridge.config["jobs"] = {"handoff_seconds": SECONDS}
    bridge.start()
    fakes.hermes.runs["run_l"] = slow("run_l", 2, 6) + [sse("run.completed", run_id="run_l", output="ok")]
    assert bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_l"}).status_code == 200
    assert wait_until(lambda: fakes.hermes.steers)
    time.sleep(0.5)
    assert len(fakes.hermes.steers) == 1
    steer = fakes.hermes.steers[0]
    assert steer["run_id"] == "run_l" and steer["body"]["input"].startswith("[bipagents:handoff] This is long:")
    assert "start_task" in steer["body"]["input"]
    logged = bridge.logged("long run: handing over to a background task (steer)")
    # at the first call started past the limit, once
    assert len(logged) == 1 and logged[0]["tool_calls"] == 3 and logged[0]["seconds"] >= SECONDS


def test_a_run_that_handed_over_or_a_short_one_is_left_alone(bridges, fakes):
    bridge = bridges.new()
    bridge.config["jobs"] = {"handoff_seconds": SECONDS}
    bridge.start()
    fakes.hermes.runs["run_h"] = (tools("run_h", 1) + tools("run_h", 1, "mcp_bipagents_start_task") + [PAST]
                                  + tools("run_h", 5) + [sse("run.completed", run_id="run_h", output="ok")])
    # many calls, quick: never a count of calls (08/12)
    fakes.hermes.runs["run_s"] = tools("run_s", 25) + [sse("run.completed", run_id="run_s", output="ok")]
    for run in ("run_h", "run_s"):
        bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": run})
    time.sleep(PAST + 1.0)
    # (25 searches in a row get the brake's own note: test_loop_brake.py)
    assert not [s for s in fakes.hermes.steers if s["body"]["input"].startswith("[bipagents:handoff]")]


def test_a_turn_writing_its_answer_past_the_limit_is_not_steered(bridges, fakes):
    """A turn about to end (the model writes its answer, no tool call after) is never steered, however long it took:
    the steer only comes when it starts another tool call past the limit."""
    bridge = bridges.new()
    bridge.config["jobs"] = {"handoff_seconds": SECONDS}
    bridge.start()
    fakes.hermes.runs["run_e"] = (tools("run_e", 3) + [sse("tool.completed", run_id="run_e", tool="web_search", error=False),
                                                       PAST, sse("message.delta", run_id="run_e", delta="Voilà."),
                                                       sse("run.completed", run_id="run_e", output="Voilà.")])
    events = follow(bridge, "run_e")
    time.sleep(0.5)
    assert fakes.hermes.steers == [] and "bridge.notice" not in [n for n, _ in events]
    assert jobs(bridge) == []


def test_a_browsing_turn_is_never_handed_over(bridges, fakes):
    """Alex 23/12: a train search cut in the middle by its hand-over, whose task had neither the open page nor what the
    turn had read. Browsing at any moment before the limit is enough, and so is the first browser call past it."""
    bridge = bridges.new()
    bridge.config["jobs"] = {"handoff_seconds": SECONDS}
    bridge.start()
    fakes.hermes.runs["run_b"] = (browsed("run_b", 3, "mcp_stealth_navigate") + [PAST] + tools("run_b", 2)
                                  + browsed("run_b", 4) + [sse("run.completed", run_id="run_b", output="ok")])
    fakes.hermes.runs["run_c"] = (tools("run_c", 2) + [PAST] + browsed("run_c", 4)
                                  + [sse("run.completed", run_id="run_c", output="ok")])
    # a browser tool called through the tool search
    wrapped = [sse("tool.started", run_id="run_w", tool="tool_call", preview=json.dumps(
        {"calls": [{"name": "mcp__stealth__press_key", "arguments": {"key": str(n)}}]})) for n in range(4)]
    fakes.hermes.runs["run_w"] = wrapped[:2] + [PAST] + wrapped[2:] + [sse("run.completed", run_id="run_w", output="ok")]
    for run in ("run_b", "run_c", "run_w"):
        assert follow(bridge, run)[-1][0] == "run.completed"
    time.sleep(0.5)
    assert fakes.hermes.steers == [] and jobs(bridge) == []


@pytest.mark.slow
def test_by_default_a_turn_is_handed_over_after_90_seconds(bridges, fakes):
    bridge = bridges.new().start()
    fakes.hermes.runs["run_t"] = tools("run_t", 2) + [60] + tools("run_t", 1) + [31] + tools("run_t", 3)
    bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_t"})
    handoffs = lambda: [s for s in fakes.hermes.steers if s["body"]["input"].startswith("[bipagents:handoff]")]
    time.sleep(75)
    assert handoffs() == [], "a call at 60 s: not yet"
    assert wait_until(handoffs, timeout=60)
    time.sleep(0.5)
    assert len(handoffs()) == 1
    assert bridge.logged("long run: handing over to a background task (steer)")[0]["seconds"] >= 90


def test_the_safety_net_can_be_turned_off(bridges, fakes):
    bridge = bridges.new()
    bridge.config["jobs"] = {"handoff": False, "handoff_seconds": SECONDS}
    bridge.start()
    fakes.hermes.runs["run_o"] = slow("run_o", 1, 6) + [sse("run.completed", run_id="run_o", output="ok")]
    bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_o"})
    time.sleep(PAST + 1.0)
    assert fakes.hermes.steers == []


def test_a_background_tasks_own_run_is_never_steered(bridges, fakes):
    bridge = bridges.new()
    bridge.config["jobs"] = {"handoff_seconds": SECONDS}
    bridge.start()
    fakes.hermes.rounds = 1000
    fakes.hermes.runs["r1"] = slow("r1", 1, 6)
    give_token(bridge)
    assert not call(bridge, "start_task", {"title": "Long", "instructions": "Fais-le en entier."})["isError"]
    assert wait_until(lambda: len(fakes.hermes.seen("/v1/runs/r1/events")) >= 1)
    time.sleep(PAST + 1.0)
    assert fakes.hermes.steers == []


# -- 2026-10-24: never during a sub-agent's work or browsing, and never ending silently ---------------------------------

TOKEN = "f" * 64
NOW = "2026-10-24T08:00:00.000Z"
ASKED = "Cherche-moi une veste en laine bleue, taille M, moins de 150 €"


def with_device(bridges, jobs_config):
    bridge = bridges.new()
    bridge.config["jobs"] = jobs_config
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", "[]", NOW, NOW))])
    return bridge.start()


def follow(bridge, run_id, session="api_c"):
    """The run as the app follows it (through the bridge), until it ends."""
    with bridge.stream("GET", f"/v1/runs/{run_id}/events?agent=wellness&session_id={session}", headers=AUTH) as resp:
        assert resp.status_code == 200
        return read_sse(resp)


@pytest.mark.slow
def test_no_steer_while_a_sub_agent_works_for_the_run(bridges, fakes):
    bridge = bridges.new()
    bridge.config["jobs"] = {"handoff_seconds": 5}
    bridge.start()
    gate = threading.Event()
    fakes.hermes.runs["run_d"] = (tools("run_d", 2) + tools("run_d", 1, "delegate_task")
                                  + [sse("subagent.start", run_id="run_d", goal="Chercher des vestes")]
                                  + tools("run_d", 3) + [gate, 6]
                                  + [sse("subagent.complete", run_id="run_d", status="completed"),
                                     sse("tool.completed", run_id="run_d", tool="delegate_task", error=False)]
                                  # the clock starts again once the sub-agent is done
                                  + tools("run_d", 1)
                                  + [sse("message.delta", run_id="run_d", delta="Voilà trois vestes."),
                                     sse("run.completed", run_id="run_d", output="Voilà trois vestes.")])
    bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_d"})
    time.sleep(1.0)
    assert fakes.hermes.steers == []
    gate.set()   # the sub-agent works on for 6 s (past handoff_seconds), then answers
    time.sleep(7.5)
    assert fakes.hermes.steers == []
    assert jobs(bridge) == []


# the agent stopped without a word: the bridge says it goes on, in a notice
SAID = ""


def test_a_steered_run_that_stops_without_handing_over_gets_its_task_started(bridges, fakes):
    bridge = with_device(bridges, {"handoff_seconds": SECONDS})
    fakes.hermes.rounds = 1000
    fakes.hermes.add_session("api_c", [{"role": "user", "content": ASKED}])
    fakes.hermes.runs["run_r"] = (slow("run_r", 1, 3)
                                  + [sse("message.delta", run_id="run_r", delta=SAID),
                                     sse("run.completed", run_id="run_r", output=SAID)])
    events = follow(bridge, "run_r")
    assert wait_until(lambda: len(fakes.hermes.steers) == 1)
    assert [name for name, _ in events][-2:] == ["bridge.notice", "run.completed"]
    notice = events[-2][1]
    assert notice["code"] == "handoff_started" and "job_id" not in notice
    assert notice["title"] == "Cherche-moi une veste en laine bleue, taille M, moins de 150…"
    assert notice["text"].startswith("Je continue en arrière-plan : « Cherche-moi"), notice
    job = jobs(bridge)[0]
    assert (job["state"], job["proposed_by"], job["budget_eur"], job["from_session"]) == (
        "running", "rescue", LIMIT_EUR, "api_c")
    assert ASKED in job["prompt"] and "- web_search: x" in job["prompt"]
    assert ASKED in fakes.hermes.started["r1"]["input"]
    # no task's push of its own (1.2): the notice is in the conversation, the result will come as its message
    time.sleep(1.0)
    assert not [p for p in fakes.apns.payloads() if p.get("t") == "task"]
    assert bridge.logged("long run: the bridge started the background task")
    # replayed to an app that comes back
    assert [name for name, _ in follow(bridge, "run_r")][-2:] == ["bridge.notice", "run.completed"]


# Hermes v0.23.1's own wrapper of a steer (agent/prompt_builder.py `STEER_MARKER_OPEN`), as it stores one
STEER_OPEN = ("[OUT-OF-BAND USER MESSAGE — a direct message from the user, delivered once at this position; not tool "
              "output and not a new delivery when replayed from conversation history]")


def steered(words):
    """A steer as Hermes stores it: its own user row after the turn's tool results."""
    return {"role": "user", "content": f"{STEER_OPEN}\n{words}\n[/OUT-OF-BAND USER MESSAGE]"}


def test_a_rescued_task_takes_the_persons_words_never_hermes_wrapper(bridges, fakes):
    """21/11, Alex's lock screen at night: a background task's Live Activity titled « [OUT-OF-BAND USER MESSAGE… »,
    « Je cherche sur le web… » under it. The bridge had taken the session's last person row for the request: Hermes'
    row of the instant line's note steered into the turn (20/11), an empty wrapper once the note was out (and before
    that, the time line on top of every message). The task's title and request, the notice and the push now say what
    the person asked, with what they added while it worked."""
    bridge = with_device(bridges, {"handoff_seconds": SECONDS})
    fakes.hermes.rounds = 1000
    now = "<!--bip:now samedi 21 novembre 2026, 01:44, Europe/Paris (UTC+01:00)-->"
    line = ("<!--bip:answered The app already showed this at once, in your name, as the start of your reply: « Je "
            "cherche des vestes en laine bleue. ». Continue from it.-->")
    fakes.hermes.add_session("api_c", [
        {"role": "user", "content": f"{now}\n{ASKED}\n\n<!--bip:answered The app is showing the person a short line.-->"},
        {"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "function": {"name": "web_search", "arguments": "{}"}}]},
        {"role": "tool", "content": "trois vestes", "tool_call_id": "c1"},
        steered(line),
        steered("En noir plutôt\n\n<!--bip:answered The app already answered this message at once.-->"),
        steered("[bipagents:handoff] This is long: hand the rest over to a background task"),
    ])
    fakes.hermes.runs["run_r"] = (slow("run_r", 1, 3)
                                  + [sse("message.delta", run_id="run_r", delta=SAID),
                                     sse("run.completed", run_id="run_r", output=SAID)])
    events = follow(bridge, "run_r")
    assert [name for name, _ in events][-2:] == ["bridge.notice", "run.completed"]
    notice = events[-2][1]
    assert notice["code"] == "handoff_started", notice
    assert notice["title"] == "Cherche-moi une veste en laine bleue, taille M, moins de 150…"
    job = jobs(bridge)[0]
    assert job["title"] == notice["title"]
    assert f"« {ASKED}\nEn noir plutôt »" in job["prompt"], job["prompt"]
    assert "<!--" not in job["title"] + job["prompt"], job
    assert ASKED in fakes.hermes.started["r1"]["input"]
    for said in (json.dumps(notice, ensure_ascii=False), json.dumps(job, ensure_ascii=False),
                 fakes.hermes.started["r1"]["input"]):
        assert "OUT-OF-BAND" not in said and "<!--bip:answered" not in said, said


def test_a_refused_start_task_is_said(bridges, fakes):
    """The agent's start_task refused (five tasks already): the bridge's own start refused too; said in the
    conversation, with a push, never a proposal (1.2: nobody could start it)."""
    bridge = with_device(bridges, {"handoff_seconds": SECONDS})
    give_token(bridge)
    fakes.hermes.rounds = 1000
    fakes.hermes.add_session("api_c", [{"role": "user", "content": ASKED}])
    for n in (1, 2, 3, 4, 5):   # (asked from the person's conversation, which says its session: patch 0028)
        made = call(bridge, "start_task", {"title": f"Tri des mails {n}", "instructions": f"Trie la boîte n° {n}."},
                    session="api_person")
        assert text_of(made).startswith("Started in the background"), made
    refused = "Not started: this agent already has five background tasks running. Do what you can here."
    fakes.hermes.runs["run_f"] = (slow("run_f", 1, 2)
                                  + [sse("tool.started", run_id="run_f", tool="mcp_bipagents_start_task", preview="x"),
                                     sse("tool.completed", run_id="run_f", tool="mcp_bipagents_start_task", error=True,
                                         preview=refused),
                                     sse("run.completed", run_id="run_f", output="")])
    events = follow(bridge, "run_f")
    notice = dict(events)["bridge.notice"]
    assert notice["code"] == "handoff_failed" and "already has five background tasks" in notice["reason"]
    assert "Reprends" in notice["text"] and "Démarrer" not in notice["text"]
    assert not [j for j in jobs(bridge) if j["state"] == "proposed"] and len(jobs(bridge)) == 5
    assert bridge.logged("long run: hand-over refused")


def test_a_steered_run_that_said_it_goes_on_is_told_once(bridges, fakes):
    """08/12: the agent's own last words say it goes on in the background (without start_task): the bridge starts the
    task, and adds no notice under those words (said once)."""
    bridge = with_device(bridges, {"handoff_seconds": SECONDS})
    fakes.hermes.rounds = 1000
    fakes.hermes.add_session("api_c", [{"role": "user", "content": ASKED}])
    said = "Je continue en arrière-plan, je te préviens quand c'est prêt."
    fakes.hermes.runs["run_g"] = (slow("run_g", 1, 3) + [sse("message.delta", run_id="run_g", delta=said),
                                                         sse("run.completed", run_id="run_g", output=said)])
    events = follow(bridge, "run_g")
    assert "bridge.notice" not in [name for name, _ in events]
    assert [j["proposed_by"] for j in jobs(bridge)] == ["rescue"]
    assert bridge.logged("long run: the bridge started the background task")[0]["told"] is True


def test_a_steered_run_that_answered_after_all_is_not_rescued(bridges, fakes):
    bridge = bridges.new()
    bridge.config["jobs"] = {"handoff_seconds": SECONDS}
    bridge.start()
    # short and complete: an answer all the same (review 08/12: not « under 600 characters, so unfinished »)
    answer = "C'est réservé pour jeudi ✅"
    fakes.hermes.runs["run_a"] = slow("run_a", 1, 3) + [sse("message.delta", run_id="run_a", delta=answer),
                                                      sse("run.completed", run_id="run_a", output=answer)]
    events = follow(bridge, "run_a")
    assert wait_until(lambda: len(fakes.hermes.steers) == 1) and "bridge.notice" not in [n for n, _ in events]
    assert jobs(bridge) == []


def test_a_steer_never_read_is_no_rescue(bridges, fakes):
    """Review 08/12: the last call ended before the steer came, the turn answered and ended; Hermes hands the unread
    steer back (`pending_steer`). The turn finished: no task, no notice."""
    bridge = with_device(bridges, {"handoff_seconds": SECONDS})
    fakes.hermes.rounds = 1000
    fakes.hermes.add_session("api_c", [{"role": "user", "content": ASKED}])
    unread = "[bipagents:handoff] This is long: hand the rest over to a background task now (start_task)"
    fakes.hermes.runs["run_u"] = slow("run_u", 1, 1) + [sse("run.completed", run_id="run_u", output="",
                                                            pending_steer=unread)]
    events = follow(bridge, "run_u")
    assert wait_until(lambda: len(fakes.hermes.steers) == 1)
    assert "bridge.notice" not in [name for name, _ in events] and jobs(bridge) == []


def test_a_refused_steer_is_tried_again_and_never_rescued(bridges, fakes):
    """Review 08/12: Hermes refused the steer (the run takes no more words): never read, so no rescue for it, and the
    next call past the limit asks again."""
    bridge = with_device(bridges, {"handoff_seconds": SECONDS})
    fakes.hermes.rounds = 1000
    fakes.hermes.steer_status = 409
    fakes.hermes.add_session("api_c", [{"role": "user", "content": ASKED}])
    fakes.hermes.runs["run_x"] = slow("run_x", 1, 1) + [0.5] + tools("run_x", 1) + [
        0.5, sse("run.completed", run_id="run_x", output="")]
    events = follow(bridge, "run_x")
    assert wait_until(lambda: len(fakes.hermes.steers) == 2), fakes.hermes.steers
    assert "bridge.notice" not in [name for name, _ in events] and jobs(bridge) == []


def test_the_persons_time_on_an_approval_does_not_count(bridges, fakes):
    """Review 08/12: a fast checkout, then the payment's approval; the person takes a while to type the code and say
    yes. Their time is not the turn's work: the next calls stay in the conversation."""
    bridge = bridges.new()
    bridge.config["jobs"] = {"handoff_seconds": SECONDS}
    bridge.start()
    fakes.hermes.runs["run_p"] = (tools("run_p", 3)
                                  + [sse("approval.request", run_id="run_p", kind="approval", prompt_id="p1",
                                         command="pay_with_card", choices=["once", "deny"]), PAST,
                                     sse("approval.settled", run_id="run_p", prompt_id="p1"),
                                     sse("clarify.request", run_id="run_p", kind="clarify", prompt_id="c1",
                                         question="Quelle taille ?", choices=["M", "L"]), PAST,
                                     sse("clarify.settled", run_id="run_p", prompt_id="c1")]
                                  + tools("run_p", 4) + [sse("run.completed", run_id="run_p", output="Payé.")])
    bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_p"})
    assert wait_until(lambda: fakes.hermes.seen("/v1/runs/run_p/events"))
    time.sleep(2 * PAST + 1.5)
    assert not [s for s in fakes.hermes.steers if s["body"]["input"].startswith("[bipagents:handoff]")]


# -- 2026-10-25: the task's result handed back to the conversation that asked ------------------------------------------

REPORT = "J'ai comparé 12 vestes.\n\n- **Uniqlo** : 79 €, laine mérinos\n- Arket : 129 €\n- COS : 145 €"
MESSAGE = "C'est fait ! Trois vestes retenues :\n- Uniqlo, 79 €\n- Arket, 129 €"


@pytest.mark.slow
def test_a_finished_task_is_handed_back_to_the_conversation_that_asked(bridges, fakes):
    """start_task called from a conversation (the run the app follows there): when the task ends, the agent takes one
    short turn in that conversation, fed with the report as a note the apps hide, and writes the message itself; the
    full report is kept as one of its pages, linked; the message is in the Boîte, tagged with the conversation, and
    pushed. No « Tâche de fond terminée » towards the task's own conversation."""
    bridge = with_device(bridges, {})
    give_token(bridge)
    hermes = fakes.hermes
    hermes.rounds = 1
    hermes.add_session("api_c", [{"role": "user", "content": ASKED}], title="Veste")
    gate = threading.Event()
    hermes.runs["run_c"] = [sse("tool.started", run_id="run_c", tool="mcp_bipagents_start_task", preview="x"), gate,
                            sse("run.completed", run_id="run_c", output="Je m'en occupe en arrière-plan.")]
    watched = bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_c", "session_id": "api_c"})
    assert watched.status_code == 200
    assert wait_until(lambda: hermes.seen("/v1/runs/run_c/events"))
    time.sleep(0.3)
    result = call(bridge, "start_task", {"title": "Veste en laine", "instructions": ASKED})
    assert not result["isError"], text_of(result)
    gate.set()
    job = jobs(bridge)[0]
    assert job["from_session"] == "api_c" and job["session_id"] == "api_s1"
    hermes.run_outputs = {"r1": REPORT, "r2": MESSAGE}
    hermes.add_session("api_c", [{"role": "user", "content": ASKED}, {"role": "assistant", "content": MESSAGE}],
                       title="Veste")   # what Hermes keeps of the agent's turn there
    # the task (r1, its own conversation), then the agent's turn where the person asked (r2)
    assert wait_until(lambda: "r2" in hermes.started, timeout=40)
    turn = hermes.started["r2"]
    page = f"/bipagents/pages/wellness/rapport-{job['id']}.html"
    # its rules in the note: the system prompt, and the conversation's prompt cache, untouched
    assert turn["session_id"] == "api_c" and not turn.get("instructions") and "Write ONE message" in turn["input"]
    assert turn["input"].startswith("<!--bip:task\nYour background work « Veste en laine » is finished.")
    assert "bip:newer" not in turn["input"], "nothing came since it started: the note as always"
    # the message is the result itself (04/12, Alex: « que ça ne se mette pas dans un truc à ouvrir »): no page in it
    assert "This message is the result" in turn["input"] and "MEDIA:" not in turn["input"]
    assert "- Arket : 129 €" in turn["input"] and turn["input"].endswith("the result is your message itself.\n-->")

    # the agent's message is the conversation's own item (background_turn.rs: no Boîte copy of it), its journal row
    # points at it and is pushed; the report's page is not one of its attachments
    def handed():
        rows = bridge.get("/v1/notifications", headers=AUTH).json()["notifications"]
        return [r for r in rows if r["type"] == "reply" and r["session_id"] == "api_c" and r["m"]]

    assert wait_until(handed, timeout=20)
    row = handed()[0]
    assert not [i for i in boite_items(bridge) if i["session_id"] == "api_c"]
    timeline = bridge.get(f"/v1/threads/{row['c']}/timeline", headers=AUTH, params={"agent": "wellness"}).json()
    [said] = [i for i in timeline["items"] if i["id"] == row["m"]]
    assert said["text"] == MESSAGE and not said.get("attachments")
    # the full report, still one of the agent's pages (served like any MEDIA file)
    shown = bridge.get("/v1/media", headers=AUTH, params={"path": page})
    assert shown.status_code == 200 and "<li><strong>Uniqlo</strong> : 79 €, laine mérinos</li>" in shown.text
    assert wait_until(lambda: [p for p in fakes.apns.payloads() if p.get("m") == row["m"]])
    told = [p for p in fakes.apns.payloads() if p.get("m") == row["m"]][0]
    assert in_session(bridge, told, "api_c") and told["t"] == "reply"
    assert not [p for p in fakes.apns.payloads() if p.get("t") == "task" and p.get("r") == job["id"]]
    done = jobs(bridge)[0]
    # the hand-back turn's usage (100,000 read, 5,000 written) counted each where it belongs (until 27/11 its 105,000
    # all went in as input)
    assert done["state"] == "done" and done["tokens"]["input"] == 100_000 + 100_000
    assert done["tokens"]["output"] == 5_000 + 5_000
    assert bridge.logged("handback delivered")[0]["by_agent"] is True


@pytest.mark.slow
def test_a_task_whose_conversation_is_gone_is_told_by_the_template(bridges, fakes):
    """The agent's turn refused (the conversation deleted meanwhile): the templated message goes to the agent's main
    conversation (09/12: never the task's own, hidden), with its key points."""
    bridge = with_device(bridges, {})
    give_token(bridge)
    hermes = fakes.hermes
    hermes.rounds = 1
    hermes.run_outputs = {"r1": REPORT}
    gate = threading.Event()
    hermes.runs["run_g"] = [sse("tool.started", run_id="run_g", tool="mcp_bipagents_start_task", preview="x"), gate,
                            sse("run.completed", run_id="run_g", output="ok")]
    bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_g", "session_id": "api_gone"})
    assert wait_until(lambda: hermes.seen("/v1/runs/run_g/events"))
    time.sleep(0.3)
    assert not call(bridge, "start_task", {"title": "Veste", "instructions": ASKED})["isError"]

    def refuse(seen):
        from starlette.responses import JSONResponse
        body = seen.json() if seen.method == "POST" and seen.path == "/v1/runs" else None
        if body and body.get("session_id") == "api_gone":
            return JSONResponse({"error": "Session not found"}, status_code=404)
        return None

    hermes.override = refuse
    gate.set()

    def told():
        return boite_items(bridge)

    assert wait_until(told, timeout=40)
    item = told()[0]
    # 09/12: in the agent's main conversation, never the task's own (hidden, « Plus de sous-conversations »)
    main = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()
    assert item["session_id"] != "api_s1" and item["session_id"] == main["segments"][-1]["session_id"], (item, main)
    # its words in the agent's language (English here), no title in quotes, then the report itself (04/12: no report
    # page to open)
    assert item["text"].startswith("Done: Veste.") or item["text"].startswith("C'est fait : Veste.")
    assert "Uniqlo" in item["text"]
    assert "MEDIA:" not in item["text"] and not item.get("attachments")
    assert bridge.logged("handback delivered")[0]["by_agent"] is False


@pytest.mark.slow
def test_a_hand_back_while_its_conversation_is_on_screen_is_not_pushed(bridges, fakes):
    """2026-10-26: Alex had the conversation open when a task's result came: it was pushed, and showed only once he
    tapped the notification. Now its thread's event stream is open (the app shows it): the reply is journaled, read,
    and not pushed (docs/conversations.md §6.5)."""
    bridge = with_device(bridges, {})
    give_token(bridge)
    hermes = fakes.hermes
    hermes.rounds = 1
    hermes.add_session("api_c", [{"role": "user", "content": ASKED}], title="Veste")
    gate = threading.Event()
    hermes.runs["run_c"] = [sse("tool.started", run_id="run_c", tool="mcp_bipagents_start_task", preview="x"), gate,
                            sse("run.completed", run_id="run_c", output="Je m'en occupe en arrière-plan.")]
    bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_c", "session_id": "api_c"})
    assert wait_until(lambda: hermes.seen("/v1/runs/run_c/events"))
    time.sleep(0.3)
    assert not call(bridge, "start_task", {"title": "Veste en laine", "instructions": ASKED})["isError"]
    hermes.run_outputs = {"r1": REPORT, "r2": MESSAGE}
    thread = bridge.get("/v1/threads/resolve", headers=AUTH, params={"agent": "wellness", "session_id": "api_c"}).json()
    opened, stop = threading.Event(), threading.Event()

    def watch():
        with httpx.Client(base_url=bridge.url, headers=AUTH, timeout=60) as client:
            with client.stream("GET", "/v1/threads/events",
                               params={"agent": "wellness", "thread": thread["thread"]["id"]}) as resp:
                for _ in resp.iter_lines():
                    opened.set()   # its first line: the bridge counted the conversation on screen before answering
                    if stop.is_set():
                        return

    viewer = threading.Thread(target=watch, daemon=True)
    viewer.start()
    assert opened.wait(30), "the conversation's event stream never opened"
    gate.set()

    def handed():
        rows = bridge.get("/v1/notifications", headers=AUTH).json()["notifications"]
        return [r for r in rows if r["type"] == "reply" and r["session_id"] == "api_c"]

    assert wait_until(handed, timeout=40)
    assert handed()[0]["push"] == "skipped:on_screen" and handed()[0]["read_at"]
    assert not [p for p in fakes.apns.payloads() if p.get("t") == "reply"]
    stop.set()
    viewer.join(timeout=15)


def started_task_then_photo(bridges, fakes, reply):
    """A task started from a conversation; while it works the person sends a photo there and the agent answers it
    (rows as Hermes keeps them, after the task's start); the agent's hand-back turn then replies `reply`."""
    bridge = with_device(bridges, {})
    give_token(bridge)
    hermes = fakes.hermes
    hermes.rounds = 1
    hermes.add_session("api_c", [{"role": "user", "content": ASKED, "timestamp": time.time() - 30}], title="Veste")
    gate = threading.Event()
    hermes.runs["run_c"] = [sse("tool.started", run_id="run_c", tool="mcp_bipagents_start_task", preview="x"), gate,
                            sse("run.completed", run_id="run_c", output="Je m'en occupe en arrière-plan.")]
    bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_c", "session_id": "api_c"})
    assert wait_until(lambda: hermes.seen("/v1/runs/run_c/events"))
    time.sleep(0.3)
    assert not call(bridge, "start_task", {"title": "Veste en laine", "instructions": ASKED})["isError"]
    after = time.time() + 1
    hermes.add_session("api_c", [
        {"role": "user", "content": ASKED, "timestamp": after - 31},
        {"role": "assistant", "content": "Je m'en occupe en arrière-plan.", "timestamp": after - 30},
        {"role": "user", "content": [{"type": "text", "text": "<!--bip:now x-->"}, {"type": "image_url"}],
         "timestamp": after},
        {"role": "assistant", "content": "Sur ta photo c'est une veste verte : la Arket verte, 129 €.",
         "timestamp": after + 1},
    ], title="Veste")
    hermes.run_outputs = {"r1": REPORT, "r2": reply}
    gate.set()
    assert wait_until(lambda: "r2" in hermes.started, timeout=40)
    return bridge, hermes.started["r2"]


@pytest.mark.slow
def test_a_task_that_started_before_the_persons_photo_is_reconciled_at_hand_back(bridges, fakes):
    """10/11 (Alex): a background task started on his voice note, before his photo; the agent answered rightly once
    the photo came, then the task's stale answer landed after it. Now the hand-back turn knows the person wrote since
    (a photo) and that it answered: it tells only what is still new, saying the work started before."""
    reply = "Ma recherche avait commencé avant ta photo : en vert, seule la Arket reste, 129 €."
    bridge, turn = started_task_then_photo(bridges, fakes, reply)
    assert turn["session_id"] == "api_c" and turn["input"].startswith("<!--bip:task\nYour background work « Veste en laine »")
    assert "<!--bip:newer\nCareful: this work started before your person's latest messages here." in turn["input"]
    assert "sent a message with a photo or a file it never saw and you have answered since" in turn["input"]
    assert "[SILENT]" in turn["input"]
    assert wait_until(lambda: bridge.logged("handback delivered"), timeout=20)
    assert bridge.logged("handback: the person wrote after the work started")[0]["files"] == 1


@pytest.mark.slow
def test_a_task_its_conversation_already_answered_lands_nothing(bridges, fakes):
    """The agent finds nothing still useful in the task's result (its answer with the photo covered it): it answers
    [SILENT]; a task's result never stays only hidden (review of 10/12): one short line with its subject lands, not
    pushed, and the task says it was superseded."""
    bridge, turn = started_task_then_photo(bridges, fakes, "[SILENT]")
    assert "<!--bip:newer" in turn["input"]
    assert wait_until(lambda: bridge.logged("handback delivered"), timeout=20)
    assert bridge.logged("handback: superseded, its one line sent")
    time.sleep(1.0)
    # only the first turn's reply (« Je m'en occupe… ») was ever pushed: nothing of the hand-back's turn (r2)
    assert not [p for p in fakes.apns.payloads() if p.get("r") == "r2"]
    assert not [p for p in fakes.apns.payloads() if p.get("r") != "run_c"]
    [line] = boite_items(bridge)
    assert line["text"].startswith(("Done: ", "C'est fait : ")), line
    assert not [e for e in bridge.logged("reply push") if e.get("run_id") == "r2"]
    assert jobs(bridge)[0]["state"] == "done", "its report stays with the task"


def test_review2_the_persons_start_task_beside_a_followed_task_is_never_refused(bridges, fakes):
    """Review 2 (subtasks-redesign, 20/11): the flaky `test_start_task_starts_a_task_under_the_hidden_limit`, made
    deterministic. The person's start_task says its session (patch 0028), but agent_tools.rs runs the tool in a spawned
    task (`let work = tokio::spawn(… call_tool …)`) where `runs::CALL_SESSION` is gone: `from_background` guesses, and
    while the first task's run is followed live by the hub (here its event stream stays open, as Hermes' does) the
    person's own start_task is refused « you are working in a background task ». In the old test the fake's events
    answer 404, so whether the run is still followed when the next call comes is a matter of timing (1 in 20 here)."""
    bridge = bridges.new().start()
    give_token(bridge)
    fakes.hermes.rounds = 1000
    fakes.hermes.runs["r1"] = []   # the first task's events: an open stream, as a real Hermes run's
    first = call(bridge, "start_task", {"title": "Tri des mails", "instructions": "Trie mes mails."}, session="api_person")
    assert not first["isError"], text_of(first)
    time.sleep(1.0)   # the hub follows its run
    second = call(bridge, "start_task", {"title": "Comparer", "instructions": "Compare les offres."}, session="api_person")
    assert not second["isError"], text_of(second)


def background_of(bridge, session):
    """The conversation's `pending.background` (bg_work.rs) and the agent's `background` in /v1/status; nothing while
    the bridge does not know the conversation yet (its list of Hermes' sessions is read again now and then)."""
    resolved = bridge.get("/v1/threads/resolve", headers=AUTH, params={"agent": "wellness", "session_id": session})
    if resolved.status_code != 200:
        return [], 0
    page = bridge.get(f"/v1/threads/{resolved.json()['thread']['id']}/timeline", headers=AUTH,
                      params={"agent": "wellness"}).json()
    status = bridge.get("/v1/status", headers=AUTH).json()["agents"]["wellness"]
    return page["pending"]["background"], status.get("background", 0)


@pytest.mark.slow
def test_a_task_at_work_shows_its_agent_working_until_its_message_lands(bridges, fakes):
    """04/12 (Alex on 1.2: « il faudrait au moins montrer qu'il travaille en arrière-plan », « pas différent d'une
    réflexion normale »): while a task launched from a conversation works, that conversation's page lists it in
    `pending.background` (the apps then show the agent working, as during a turn) and /v1/status counts it for the
    home; once the agent's message about it is written, neither does."""
    bridge = with_device(bridges, {})
    give_token(bridge)
    hermes = fakes.hermes
    hermes.rounds = 100_000   # the task works until told otherwise
    hermes.add_session("api_c", [{"role": "user", "content": ASKED}], title="Veste")
    gate = threading.Event()
    hermes.runs["run_c"] = [sse("tool.started", run_id="run_c", tool="mcp_bipagents_start_task", preview="x"), gate,
                            sse("run.completed", run_id="run_c", output="Je m'en occupe en arrière-plan.")]
    bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_c", "session_id": "api_c"})
    assert wait_until(lambda: hermes.seen("/v1/runs/run_c/events"))
    time.sleep(0.3)
    assert not call(bridge, "start_task", {"title": "Veste en laine", "instructions": ASKED})["isError"]
    gate.set()
    assert wait_until(lambda: jobs(bridge) and jobs(bridge)[0]["state"] == "running", timeout=20)
    assert wait_until(lambda: background_of(bridge, "api_c")[0], timeout=10)
    works, counted = background_of(bridge, "api_c")
    assert [(w["kind"], w["agent"]) for w in works] == [("task", "wellness")]
    assert "title" not in works[0]   # no raw title on the wire
    assert isinstance(works[0]["started"], (int, float)) and counted == 1
    assert works[0]["line"] is None   # 09/12: the agent's usual working words, never the task's title
    # its end, then the agent's message: no more
    hermes.add_session("api_c", [{"role": "user", "content": ASKED}, {"role": "assistant", "content": MESSAGE}], title="Veste")
    hermes.run_outputs = {"r1": REPORT, "r2": MESSAGE}
    hermes.rounds = 1
    assert wait_until(lambda: jobs(bridge)[0].get("handed_back"), timeout=60)
    assert background_of(bridge, "api_c") == ([], 0)


DISPATCHED = json.dumps({"status": "dispatched", "mode": "background", "count": 1, "delegation_id": "deleg_ab12",
                         "goals": ["Compare les trois devis de toiture"]})


@pytest.mark.slow
def test_a_sub_agent_at_work_shows_its_agent_working_until_its_report_comes(bridges, fakes):
    """The same for a sub-agent Hermes runs in the background (`delegate_task` answered « dispatched »): listed until
    the « [ASYNC DELEGATION … deleg_ab12] » report comes in the conversation's rows."""
    bridge = with_device(bridges, {})
    hermes = fakes.hermes
    now = time.time()
    rows = [{"role": "user", "content": "Compare les devis", "timestamp": now - 30},
            {"role": "assistant", "content": "", "timestamp": now - 29, "tool_calls": [
                {"id": "call_d", "type": "function", "function": {"name": "delegate_task", "arguments": "{}"}}]},
            {"role": "tool", "content": DISPATCHED, "tool_call_id": "call_d", "tool_name": "delegate_task",
             "timestamp": now - 28},
            {"role": "assistant", "content": "Je compare les devis.", "timestamp": now - 27}]
    hermes.add_session("api_d", rows, title="Devis")
    assert wait_until(lambda: background_of(bridge, "api_d")[0], timeout=45)
    works, counted = background_of(bridge, "api_d")
    assert [(w["kind"], w["id"]) for w in works] == [("subagent", "deleg_ab12")]
    assert works[0]["line"] is None   # 09/12: the agent's usual working words
    assert counted == 1
    hermes.add_session("api_d", rows + [{"role": "user", "content": "[ASYNC DELEGATION COMPLETE — deleg_ab12]\n\nTrois devis.",
                                         "timestamp": now}], title="Devis")
    # (the tip's rows are read again within 30 s when nothing touches the conversation: threads/source.rs TIP_TTL)
    assert wait_until(lambda: background_of(bridge, "api_d") == ([], 0), timeout=45)


def handed_back(bridges, fakes, files, report, told):
    """A task of Wellness's writes `files` ({name in /partage: text}) and ends with `report`; its agent's message is
    `told` (nothing or [SILENT]: the bridge writes it, in the Boîte). The note that turn got, the message as the apps
    show it, and the bridge."""
    bridge = bridges.new()
    bridge.config["jobs"] = {}
    bridge.config["agents"]["Wellness"]["shares"] = "external"
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", "[]", NOW, NOW))])
    bridge.start()
    give_token(bridge)
    shares = bridge.state_dir / "shares"
    (shares / "vie").mkdir(parents=True, exist_ok=True)
    (shares / "vie" / "notes.md").write_text("# Notes de Vie\n")
    (bridge.state_dir / "shares.json").write_text(json.dumps({"reads": [["wellness", "vie"]]}) + "\n")
    hermes = fakes.hermes
    hermes.rounds = 1
    ask = {"role": "user", "content": "Fais-moi un point sur mon sommeil"}
    hermes.add_session("api_c", [ask], title="Sommeil")
    gate = threading.Event()
    hermes.runs["run_c"] = [sse("tool.started", run_id="run_c", tool="mcp_bipagents_start_task", preview="x"), gate,
                            sse("run.completed", run_id="run_c", output="Je m'en occupe en arrière-plan.")]
    bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "run_c", "session_id": "api_c"})
    assert wait_until(lambda: hermes.seen("/v1/runs/run_c/events"))
    time.sleep(0.3)
    result = call(bridge, "start_task", {"title": "Rapport sommeil", "instructions": "Rapport sur mon sommeil"})
    assert not result["isError"], text_of(result)
    job = jobs(bridge)[0]
    # what the task did in its own conversation: it wrote its files in /partage, then its report
    time.sleep(1.1)
    (shares / "wellness").mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (shares / "wellness" / name).write_text(text)
    # as GLM did it at the lab (07/12): the bridge's shared_files_write, its path in the shared folder, inside Hermes'
    # batch of calls
    args = json.dumps({"calls": [{"name": "mcp__bipagents_files__shared_files_write",
                                  "arguments": {"path": name, "content": text}} for name, text in files.items()]})
    hermes.add_session(job["session_id"], [
        {"role": "user", "content": "Rapport sur mon sommeil"},
        {"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "function": {"name": "tool_call", "arguments": args}}]},
        {"role": "tool", "content": "ok", "tool_call_id": "c1"},
        {"role": "assistant", "content": report},
    ], title="🧩 Rapport sommeil")
    hermes.run_outputs = {"r1": report, "r2": told}
    hermes.add_session("api_c", [ask, {"role": "assistant", "content": told}], title="Sommeil")
    gate.set()
    assert wait_until(lambda: jobs(bridge)[0].get("handed_back"), timeout=60)
    if told in ("", "[SILENT]"):
        [said] = boite_items(bridge)
        return hermes.started["r2"]["input"], said, bridge

    def handed():
        rows = bridge.get("/v1/notifications", headers=AUTH).json()["notifications"]
        return [r for r in rows if r["type"] == "reply" and r["session_id"] == "api_c" and r["m"]]

    assert wait_until(handed, timeout=20)
    row = handed()[0]
    timeline = bridge.get(f"/v1/threads/{row['c']}/timeline", headers=AUTH, params={"agent": "wellness"}).json()
    [said] = [i for i in timeline["items"] if i["id"] == row["m"]]
    return hermes.started["r2"]["input"], said, bridge


@pytest.mark.slow
def test_a_report_the_task_wrote_in_a_file_comes_in_the_message(bridges, fakes):
    """Alex 07/12 (Wellness, 1.2): the task wrote its report in its shared folder and only said where (« le rapport est
    là »); nothing was in the conversation. Its text is in the note (the message gives the result itself), and a file of
    another agent's it only reads (/lecture) is never told as one to attach."""
    told = "C'est fait ! Tu dors **7 h 10** en moyenne."
    note, said, bridge = handed_back(
        bridges, fakes, {"rapport-sommeil.md": "# Sommeil\n\n- **7 h 10** en moyenne\n- Coucher 23 h 40\n"},
        "Le rapport est écrit dans le dossier partagé. Voir aussi /lecture/vie/notes.md.", told)
    # the report's own words for the agent's message; never « the result is in this conversation », never another
    # agent's file
    assert "- **7 h 10** en moyenne\n- Coucher 23 h 40" in note, note
    assert "MEDIA:/partage/rapport-sommeil.md" in note and "MEDIA:/lecture" not in note, note
    assert "the result is in this conversation" not in note
    assert said["text"] == told and not said.get("attachments")
    assert jobs(bridge)[0]["handed_back"]["links"] == []


@pytest.mark.slow
@pytest.mark.parametrize("files,chosen", [
    # Alex 29/12: five working files under a message of Wellness's (« pas intéressant pour les users »)
    (["calendrier_avant.txt", "bibliotheque.txt", "inspect_tempo.txt", "tempo.json", "validation_tempo.txt"], None),
    # a spreadsheet the task made without handing it over: attached by the line its agent writes
    (["budget.xlsx", "brut.json"], "budget.xlsx"),
])
def test_the_files_a_task_leaves_are_attached_only_when_its_agent_says_so(bridges, fakes, files, chosen):
    report = "Ta séance est prête.\n\n" + "- Échauffement de 15 minutes, puis 2 fois 12 minutes à allure tempo.\n" * 8
    told = "Ta séance est prête : 2 fois 12 minutes."
    note, said, bridge = handed_back(bridges, fakes, {name: f"relevé de {name}" for name in files}, report,
                                     told + (f"\nMEDIA:/partage/{chosen}" if chosen else ""))
    assert all(f"\nMEDIA:/partage/{name}\n" in note for name in files) and "End your message with these lines" not in note, note
    assert "relevé de" not in note, "a full report needs no file's text"
    assert said["text"] == told
    assert [a["path"] for a in said.get("attachments") or []] == ([f"/partage/{chosen}"] if chosen else [])
    assert jobs(bridge)[0]["handed_back"]["links"] == []
    if chosen:
        got = bridge.get("/v1/media", headers=AUTH, params={"agent": "wellness", "path": f"/partage/{chosen}"})
        assert got.status_code == 200 and got.text == f"relevé de {chosen}"


@pytest.mark.slow
@pytest.mark.parametrize("told", ["", "[SILENT]"], ids=["no-words", "silent"])
def test_the_file_a_report_cites_comes_with_the_message_the_bridge_writes(bridges, fakes, told):
    """Review of 29/12: the agent says nothing, so nobody reads which files the task left: the one its report cites
    comes with the bridge's message (« Le résultat est prêt » came without it), never the ones it only wrote."""
    _, said, _ = handed_back(bridges, fakes, {"budget.xlsx": "PK", "brut.json": "{}"},
                             "Le budget est prêt dans /partage/budget.xlsx.", told)
    files = [a["path"] for a in said.get("attachments") or [] if not a["path"].startswith("/bipagents/pages/")]
    assert files == ["/partage/budget.xlsx"], said
    assert "MEDIA:" not in said["text"]
