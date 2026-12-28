"""Background tasks without a sub-conversation (design « Tâches sans sous-conversation », Alex 09/12: « Plus de
sous-conversations », « on déplie rien »): a task keeps its own Hermes session under the hood, but the person has one
conversation per agent. Its thread is a hidden `task` one from its start (never listed), a link to it opens the
conversation it shows in, every push and card of its session goes there, once; the tasks' conversations adopted
visible before are hidden when the bridge starts (no compatibility window), their notifications read."""
import json
import threading
import time

from bbkit.common import AUTH, tasks
from bbkit.fakes import sse
from bbkit.mcp import call, give_token, text_of
from bbkit.servers import wait_until

TOKEN = "e" * 64
NOW = "2026-12-09T20:00:00.000Z"
SCHEMA = [
    ("CREATE TABLE IF NOT EXISTS threads (id TEXT PRIMARY KEY, agent TEXT NOT NULL, kind TEXT NOT NULL, title TEXT, "
     "origin TEXT, hidden INTEGER NOT NULL DEFAULT 0, version INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, "
     "updated_at TEXT NOT NULL)", ()),
    ("CREATE TABLE IF NOT EXISTS thread_segments (agent TEXT NOT NULL, session_id TEXT NOT NULL, thread_id TEXT NOT "
     "NULL, position INTEGER NOT NULL, linked TEXT NOT NULL, added_at TEXT NOT NULL, PRIMARY KEY (agent, session_id))", ()),
    ("CREATE TABLE IF NOT EXISTS notifications (id TEXT PRIMARY KEY, agent TEXT NOT NULL, type TEXT NOT NULL, thread_id "
     "TEXT, message_id TEXT, ref_id TEXT, session_id TEXT, title TEXT, body_key TEXT, preview TEXT, args TEXT, state TEXT "
     "NOT NULL, created_at TEXT NOT NULL, read_at TEXT, hidden INTEGER NOT NULL DEFAULT 0, push TEXT, dedupe_key TEXT "
     "UNIQUE)", ()),
]
OLD_TASK = "t_oldtask000000000000000000"


def user(text):
    return {"role": "user", "content": text}


def agent(text):
    return {"role": "assistant", "content": text}


def get(bridge, path, **params):
    resp = bridge.get(path, params=params, headers=AUTH)
    assert resp.status_code == 200, resp.text
    return resp.json()


def with_device(bridges, seed=()):
    bridge = bridges.new()
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", "[]", NOW, NOW)), *seed])
    return bridge


def main_and_task_sessions(fakes):
    fakes.hermes.v0225 = True
    fakes.hermes.add_session("api_main", [user("Trouve-moi une veste"), agent("Je m'en occupe.")], title="Bot Chat",
                             last_active=time.time() - 120, started_at=1)
    # a task's own conversation as Hermes keeps it: titled with the tasks' mark, NOT hidden in Hermes
    fakes.hermes.add_session("api_task", [user("Compare des vestes en laine."), agent("Trois vestes comparées.")],
                             title="🧩 Veste en laine", last_active=time.time() - 60, started_at=2)


def test_a_tasks_conversation_is_never_listed_and_its_link_opens_the_main_one(bridges, fakes):
    """No 🧩 thread visible: a task's conversation seen for the first time is a hidden `task` thread; its id, an old
    notification's session or a message sent to it all land in the main conversation."""
    main_and_task_sessions(fakes)
    bridge = with_device(bridges).start()
    main = get(bridge, "/v1/threads/main", agent="wellness")
    listed = get(bridge, "/v1/threads", agent="wellness")["threads"]
    assert [t["id"] for t in listed] == [main["id"]], listed
    hidden = get(bridge, "/v1/threads", agent="wellness", include_hidden=1)["threads"]
    task = next(t for t in hidden if t["tip"] == "api_task")
    assert task["kind"] == "task" and task["hidden"] is True, task
    # its link (a kept id, an old notification) opens the main conversation, whatever page is asked
    assert get(bridge, f"/v1/threads/{task['id']}", agent="wellness")["id"] == main["id"]
    page = get(bridge, f"/v1/threads/{task['id']}/timeline", agent="wellness")
    assert page["thread"]["id"] == main["id"]
    assert [i.get("text") for i in page["items"]][-2:] == ["Trouve-moi une veste", "Je m'en occupe."], page["items"]
    resolved = get(bridge, "/v1/threads/resolve", agent="wellness", session_id="api_task")
    assert resolved["thread"]["id"] == main["id"] and resolved["tip"] == "api_main", resolved


def test_the_tasks_conversations_shown_before_are_hidden_at_start_their_notifications_read(bridges, fakes):
    """Migration (the version that ships it): a task's conversation adopted as a visible `side` thread before 09/12
    becomes a hidden `task` thread, its unread notification read; a person's own side conversation stays."""
    main_and_task_sessions(fakes)
    fakes.hermes.add_session("api_side", [user("Une idée pour samedi ?")], title="Samedi",
                             last_active=time.time() - 30, started_at=3)
    seed = SCHEMA + [
        ("INSERT INTO threads (id, agent, kind, title, hidden, version, created_at, updated_at) VALUES (?,?,?,?,?,?,?,?)",
         (OLD_TASK, "wellness", "side", "🧩 Veste en laine", 0, 3, NOW, NOW)),
        ("INSERT INTO thread_segments (agent, session_id, thread_id, position, linked, added_at) VALUES (?,?,?,?,?,?)",
         ("wellness", "api_task", OLD_TASK, 0, "root", NOW)),
        ("INSERT INTO notifications (id, agent, type, thread_id, session_id, title, state, created_at, dedupe_key) "
         "VALUES (?,?,?,?,?,?,?,?,?)", ("n_old", "wellness", "reply", OLD_TASK, "api_task", "Wellness", "open", NOW,
                                        "reply:wellness:old")),
    ]
    bridge = with_device(bridges, seed).start()
    assert wait_until(lambda: get(bridge, "/v1/notifications/unread")["total"] == 0, timeout=10)
    hidden = {t["id"]: t for t in get(bridge, "/v1/threads", agent="wellness", include_hidden=1)["threads"]}
    assert (hidden[OLD_TASK]["kind"], hidden[OLD_TASK]["hidden"]) == ("task", True), hidden[OLD_TASK]
    listed = get(bridge, "/v1/threads", agent="wellness")["threads"]
    assert OLD_TASK not in [t["id"] for t in listed]
    assert any(t["tip"] == "api_side" and t["kind"] == "side" for t in listed), listed


def test_a_push_from_a_tasks_run_opens_the_main_conversation_and_its_card_shows_once(bridges, fakes):
    """Hermes asks an approval in a task's run: the push points at the main conversation (never the task's), and the
    card waits there exactly once; the task's link shows the same main page, not a second copy of it."""
    main_and_task_sessions(fakes)
    bridge = with_device(bridges).start()
    give_token(bridge)
    main = get(bridge, "/v1/threads/main", agent="wellness")
    hidden = get(bridge, "/v1/threads", agent="wellness", include_hidden=1)["threads"]
    task = next(t for t in hidden if t["tip"] == "api_task")
    gate = threading.Event()
    fakes.hermes.runs["run_t"] = [sse("approval.request", run_id="run_t", timestamp=time.time(), kind="approval",
                                      prompt_id="q_t", execution_generation=1, command="rm -rf build/",
                                      description="recursive delete", choices=["once", "deny"], timeout_s=300),
                                  gate, sse("run.completed", run_id="run_t", output="Fait.")]
    try:
        assert bridge.post("/v1/watch", headers=AUTH,
                           json={"agent": "wellness", "run_id": "run_t", "session_id": "api_task"}).status_code == 200
        approvals = lambda: [p for p in fakes.apns.payloads() if p.get("t") == "approval"]  # noqa: E731
        assert wait_until(approvals, timeout=15)
        assert approvals()[0]["c"] == main["id"], approvals()
        page = get(bridge, "/v1/threads/main/timeline", agent="wellness")
        waiting = [a for a in page["pending"]["approvals"] if a.get("run_id") == "run_t"]
        assert len(waiting) == 1, page["pending"]["approvals"]
        aliased = get(bridge, f"/v1/threads/{task['id']}/timeline", agent="wellness")
        assert aliased["thread"]["id"] == main["id"]
        assert len([a for a in aliased["pending"]["approvals"] if a.get("run_id") == "run_t"]) == 1
        rows = [r for r in get(bridge, "/v1/notifications")["notifications"] if r["type"] == "approval"]
        assert rows and all(r["c"] == main["id"] for r in rows), rows
    finally:
        gate.set()


def test_a_started_task_is_a_hidden_thread_from_its_start_and_the_line_says_no_title(bridges, fakes):
    """`start_task`: its conversation adopted hidden before its first run (never listed, even while it runs), and the
    working line of the conversation it came from carries no title (the agent's usual words: `line` null)."""
    fakes.hermes.v0225 = True
    fakes.hermes.rounds = 50
    fakes.hermes.add_session("api_main", [user("Compare les écoles")], title="Bot Chat", last_active=10, started_at=1)
    bridge = with_device(bridges).start()
    give_token(bridge)
    made = call(bridge, "start_task", {"title": "Écoles du quartier",
                                       "instructions": "Compare les trois écoles près de chez nous."})
    assert not made["isError"], text_of(made)
    [job] = tasks(bridge)
    listed = get(bridge, "/v1/threads", agent="wellness")["threads"]
    assert [t["kind"] for t in listed] == ["main"], listed
    hidden = get(bridge, "/v1/threads", agent="wellness", include_hidden=1)["threads"]
    task = next(t for t in hidden if t["tip"] == job["session_id"])
    assert task["kind"] == "task" and task["origin"] == {"kind": "task", "job": job["id"]}, task
    page = get(bridge, "/v1/threads/main/timeline", agent="wellness")
    background = page["pending"]["background"]
    assert background and all(b["line"] is None for b in background), background


# -- key comments (step 3: key_comments.rs) and the task's context (step 4) ------------------------------------------

FOUND = "La carte à 130 € n'existe plus chez Terra Moka, il y a 2 × 65 €."


def task_running(bridges, fakes, hold=0.3, rounds=10_000):
    fakes.hermes.v0225 = True
    fakes.hermes.rounds = rounds
    fakes.hermes.add_session("api_main", [user("Achète la carte cadeau Terra Moka à 130 €"), agent("Je m'en occupe.")],
                             title="Bot Chat", last_active=time.time() - 30, started_at=1)
    bridge = with_device(bridges)
    bridge.config["jobs"] = {"key_comment_hold_seconds": hold}
    bridge.start()
    give_token(bridge)
    made = call(bridge, "start_task", {"title": "Carte cadeau Terra Moka", "instructions":
                                       "Acheter la carte cadeau Terra Moka de 130 € sur leur site."}, session="api_main")
    assert not made["isError"], text_of(made)
    [job] = tasks(bridge)
    return bridge, job


def agent_texts(bridge):
    page = get(bridge, "/v1/threads/main/timeline", agent="wellness")
    # the agent's turns, and its messages the bridge writes in its name (`boite` items, drawn as its own)
    return [i.get("text") for i in page["items"] if i.get("role") == "agent" or i.get("kind") == "boite"]


def test_a_tasks_key_comment_shows_as_the_agents_own_message_in_the_main_conversation(bridges, fakes):
    """`tell_person` from the task's run: after its hold, an ordinary message of the agent where the task was asked
    (no task title, no label), pushed like its messages."""
    bridge, job = task_running(bridges, fakes)
    told = call(bridge, "tell_person", {"text": FOUND}, session=job["session_id"])
    assert not told["isError"] and text_of(told).startswith("Told to your person"), told
    assert wait_until(lambda: FOUND in agent_texts(bridge), timeout=10), agent_texts(bridge)
    assert not any("Carte cadeau Terra Moka" in (t or "") for t in agent_texts(bridge))
    rows = [r for r in get(bridge, "/v1/notifications")["notifications"] if r.get("preview") == FOUND or r.get("text") == FOUND]
    main = get(bridge, "/v1/threads/main", agent="wellness")
    assert all(r["c"] == main["id"] for r in rows), rows


def test_the_bridge_caps_the_key_comments(bridges, fakes):
    """Hard limits whatever the model does: only from a task's run, 200 characters, plain words, one per ten minutes
    in a conversation (two per task), never twice the same thing; a refusal is a plain answer, not an error."""
    bridge, job = task_running(bridges, fakes)
    session = job["session_id"]
    # (a refusal goes out as a plain answer, never `isError`: tool_answers.rs)
    outside = call(bridge, "tell_person", {"text": FOUND}, session="api_main")
    assert "background task's run only" in text_of(outside), outside
    long = call(bridge, "tell_person", {"text": "Je compare encore les offres " * 12}, session=session)
    assert text_of(long).startswith("Not sent: too long"), long
    technical = call(bridge, "tell_person", {"text": "/home/build/run_8a7f.json HTTP 500"}, session=session)
    assert text_of(technical).startswith("Not sent"), technical
    assert text_of(call(bridge, "tell_person", {"text": FOUND}, session=session)).startswith("Told")
    again = call(bridge, "tell_person", {"text": "Le site demande un compte, j'en crée un pour toi."}, session=session)
    assert text_of(again) == "Not now: keep it for your report.", again
    assert wait_until(lambda: FOUND in agent_texts(bridge), timeout=10)
    time.sleep(1.0)
    assert agent_texts(bridge).count(FOUND) == 1 and not any("compte" in (t or "") for t in agent_texts(bridge))


def test_a_key_comment_held_while_the_task_ends_is_left_to_its_result(bridges, fakes):
    """Nothing just before the result: a key comment still held when its task ends is dropped (the result says it)."""
    bridge, job = task_running(bridges, fakes, hold=25, rounds=1)
    assert text_of(call(bridge, "tell_person", {"text": FOUND}, session=job["session_id"])).startswith("Told")
    assert wait_until(lambda: tasks(bridge)[0]["state"] == "done", timeout=30)
    # never lost (review of 09/12): it goes with the result, in the hand-back turn's note
    assert wait_until(lambda: any(FOUND in r["input"] for r in fakes.hermes.started.values()
                                  if r["session_id"] == "api_main"), timeout=20), fakes.hermes.started
    time.sleep(27)
    assert FOUND not in agent_texts(bridge)


def test_a_task_starts_with_the_last_messages_of_its_conversation(bridges, fakes):
    """Step 4: the task's first message carries the last exchanges of the conversation it was asked from (the person's
    « 130 € » there, whatever the agent wrote in its instructions), as a note, never the hidden notes."""
    fakes.hermes.v0225 = True
    fakes.hermes.rounds = 10_000
    fakes.hermes.add_session("api_main", [
        user("Trouve-moi une carte cadeau Terra Moka"), agent("Il y a 65 € et 130 €, laquelle ?"),
        user("La 130 € s'il te plaît\n\n<!--bip:now jeudi 9 décembre -->"), agent("Je m'en occupe.")],
        title="Bot Chat", last_active=time.time() - 30, started_at=1)
    bridge = with_device(bridges).start()
    give_token(bridge)
    made = call(bridge, "start_task", {"title": "Carte Terra Moka", "instructions": "Acheter la carte cadeau Terra Moka."},
                session="api_main")
    assert not made["isError"], text_of(made)
    assert wait_until(lambda: fakes.hermes.started, timeout=10)
    said = next(iter(fakes.hermes.started.values()))["input"]
    head, note = said.split("\n\n<!--bip:task-context\n", 1)
    assert head.startswith("Carte Terra Moka\n\nAcheter la carte cadeau Terra Moka."), said
    assert "- The person: La 130 € s'il te plaît" in note and "- You: Il y a 65 € et 130 €, laquelle ?" in note, note
    assert "bip:now" not in note


# -- the person's words to the right task (step 5: tell_task, stop_task, the « Under way » note) ----------------------

def two_tasks(bridges, fakes, rounds=10_000):
    fakes.hermes.v0225 = True
    fakes.hermes.rounds = rounds
    fakes.hermes.add_session("api_main", [user("Achète la carte cadeau et réserve le restaurant"), agent("C'est parti.")],
                             title="Bot Chat", last_active=time.time() - 30, started_at=1)
    bridge = with_device(bridges).start()
    give_token(bridge)
    for title, words in [("Carte cadeau Terra Moka", "Acheter la carte cadeau Terra Moka de 65 €."),
                         ("Restaurant samedi", "Réserver une table pour quatre samedi soir près de la maison.")]:
        made = call(bridge, "start_task", {"title": title, "instructions": words}, session="api_main")
        assert not made["isError"], text_of(made)
    card, restaurant = tasks(bridge)
    return bridge, card, restaurant


def test_tell_task_reaches_the_right_task_and_stop_task_stops_only_it(bridges, fakes):
    bridge, card, restaurant = two_tasks(bridges, fakes)
    told = call(bridge, "tell_task", {"id": card["id"], "text": "Prends plutôt la carte à 130 €."}, session="api_main")
    assert not told["isError"] and "Sent to" in text_of(told), told
    [steer] = fakes.hermes.steers
    assert steer["run_id"] == card["run_id"] and steer["run_id"] != restaurant["run_id"], steer
    assert "Prends plutôt la carte à 130 €." in steer["body"]["input"]
    stopped = call(bridge, "stop_task", {"id": restaurant["id"]}, session="api_main")
    assert not stopped["isError"] and "stopped" in text_of(stopped), stopped
    assert wait_until(lambda: {t["id"]: t["state"] for t in tasks(bridge)}[restaurant["id"]] in ("stopping", "done"))
    assert {t["id"]: t["state"] for t in tasks(bridge)}[card["id"]] == "running"
    # a task's own run passes nothing on, an id of nobody's task is refused
    inside = call(bridge, "tell_task", {"id": restaurant["id"], "text": "x"}, session=card["session_id"])
    assert "background task" in text_of(inside), inside
    assert "No such task" in text_of(call(bridge, "tell_task", {"id": "t000000000000", "text": "x"}, session="api_main"))
    assert len(fakes.hermes.steers) == 1


def test_a_finished_task_told_more_is_started_again_with_the_words(bridges, fakes):
    bridge, card, _ = two_tasks(bridges, fakes, rounds=1)
    assert wait_until(lambda: all(t["state"] == "done" for t in tasks(bridge)), timeout=40)
    runs = len(fakes.hermes.started)
    told = call(bridge, "tell_task", {"id": card["id"], "text": "Ajoute un petit mot pour l'anniversaire."},
                session="api_main")
    assert not told["isError"] and "started again" in text_of(told), told
    again = [r for r in list(fakes.hermes.started.values())[runs:] if r["session_id"] == card["session_id"]]
    assert again and "Ajoute un petit mot pour l'anniversaire." in again[0]["input"], fakes.hermes.started


def test_a_task_of_two_days_ago_told_more_works_since_now(bridges, fakes):
    """28/12, Alex: « Je réfléchis… · 2 160 min » a moment after his words: they had started again a task first started
    36 hours before, and the working line counted from that first start."""
    bridge, card, _ = two_tasks(bridges, fakes, rounds=1)
    assert wait_until(lambda: all(t.get("handed_back") for t in tasks(bridge)), timeout=40), tasks(bridge)
    path = bridge.data / "jobs" / f"{card['id']}.json"
    old = json.loads(path.read_text())
    path.write_text(json.dumps(old | {k: old[k] - 36 * 3600 for k in ("created", "started", "finished")}))
    fakes.hermes.rounds = 10_000
    asked = time.time()
    told = call(bridge, "tell_task", {"id": card["id"], "text": "À Noisy-le-Roi, pour aujourd'hui."}, session="api_main")
    assert "started again" in text_of(told), told
    since = lambda: [b["started"] for b in get(bridge, "/v1/threads/main/timeline", agent="wellness")["pending"]["background"]]
    first = since()
    assert len(first) == 1 and first[0] >= asked - 1, f"{(asked - first[0]) / 60:.0f} min"
    # words added while it works: the same work, its clock goes on
    assert "Sent to" in text_of(call(bridge, "tell_task", {"id": card["id"], "text": "Plutôt dehors."}, session="api_main"))
    assert since() == first


def test_the_persons_message_carries_the_tasks_under_way_for_the_agent_to_route(bridges, fakes):
    """The hidden « Under way » note on each message of the conversation the tasks were started from: their ids and
    titles, and the routing rule; none once they are over."""
    bridge, card, restaurant = two_tasks(bridges, fakes)
    sent = bridge.post("/v1/threads/main/messages", headers=AUTH,
                       json={"agent": "wellness", "client_id": "c" * 32, "text": "En fait prends la carte à 130 €"})
    assert sent.status_code == 200 and sent.json()["state"] == "started", sent.text
    said = fakes.hermes.started[sent.json()["run_id"]]["input"]
    assert "<!--bip:tasks\nUnder way in the background, started from here:" in said, said
    assert f"- {card['id']} « Carte cadeau Terra Moka »" in said and f"- {restaurant['id']} « Restaurant samedi »" in said
    assert "tell_task(id, text)" in said and said.rstrip().endswith("En fait prends la carte à 130 €"), said


# -- review of 09/12 ---------------------------------------------------------------------------------------------------

def test_a_task_the_person_stopped_is_never_said_started_again(bridges, fakes):
    """HIGH: tell_task on a task the person stopped said « started again » while its start found it stopped."""
    bridge, card, _ = two_tasks(bridges, fakes)
    assert "stopped" in text_of(call(bridge, "stop_task", {"id": card["id"]}, session="api_main"))
    assert wait_until(lambda: {t["id"]: t for t in tasks(bridge)}[card["id"]]["state"] == "done", timeout=30)
    runs = len(fakes.hermes.started)
    told = text_of(call(bridge, "tell_task", {"id": card["id"], "text": "Finalement fais-le."}, session="api_main"))
    assert "Not started again: your person stopped this task" in told, told
    time.sleep(1.0)
    assert len(fakes.hermes.started) == runs


def test_a_conversation_never_steers_or_stops_the_tasks_of_another(bridges, fakes):
    """MED: tell_task / stop_task reach only the tasks started from the calling conversation."""
    fakes.hermes.add_session("api_side", [user("Une autre question")], title="Samedi", last_active=time.time() - 5,
                             started_at=3)
    bridge, card, _ = two_tasks(bridges, fakes)
    other = text_of(call(bridge, "tell_task", {"id": card["id"], "text": "Prends la 130 €."}, session="api_side"))
    assert "No such task of yours here" in other, other
    assert "No such task" in text_of(call(bridge, "stop_task", {"id": card["id"]}, session="api_side"))
    assert not fakes.hermes.steers
    assert {t["id"]: t["state"] for t in tasks(bridge)}[card["id"]] == "running"


def test_two_words_to_a_finished_task_at_once_start_it_once(bridges, fakes):
    """MED: two tell_task at once on a task over: one run, the other told it is starting; its key comments stay
    counted."""
    import concurrent.futures
    bridge, card, _ = two_tasks(bridges, fakes, rounds=1)
    assert wait_until(lambda: all(t["state"] == "done" for t in tasks(bridge)), timeout=40)
    assert wait_until(lambda: all(t.get("handed_back") for t in tasks(bridge)), timeout=40)
    runs = len(fakes.hermes.started)
    fakes.hermes.rounds = 10_000
    ask = lambda words: text_of(call(bridge, "tell_task", {"id": card["id"], "text": words}, session="api_main"))  # noqa: E731
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        said = list(pool.map(ask, ["Ajoute un mot.", "Et un ruban."]))
    assert sum("started again" in t for t in said) == 1, said
    again = [r for r in list(fakes.hermes.started.values())[runs:] if r["session_id"] == card["session_id"]]
    assert len(again) == 1, again


def test_triggers_and_watchers_conversations_are_hidden_work(bridges, fakes):
    """Alex 09/12, no sub-conversation at all: a trigger's (« ⚡ … ») and a watcher's (« Veilleur : … ») conversations
    are hidden `routine` threads at first sight, and those shown before are hidden at start."""
    main_and_task_sessions(fakes)
    fakes.hermes.add_session("api_trig", [agent("Nouvelle facture EDF.")], title="⚡ Factures · 9/12",
                             last_active=time.time() - 20, started_at=4)
    fakes.hermes.add_session("api_watch", [agent("Le vélo est à 899 €.")], title="Veilleur : Prix vélo",
                             last_active=time.time() - 10, started_at=5)
    seed = SCHEMA + [
        ("INSERT INTO threads (id, agent, kind, title, hidden, version, created_at, updated_at) VALUES (?,?,?,?,?,?,?,?)",
         ("t_oldwatch00000000000000000", "wellness", "side", "Veilleur : Prix vélo", 0, 1, NOW, NOW)),
        ("INSERT INTO thread_segments (agent, session_id, thread_id, position, linked, added_at) VALUES (?,?,?,?,?,?)",
         ("wellness", "api_watch", "t_oldwatch00000000000000000", 0, "root", NOW)),
    ]
    bridge = with_device(bridges, seed).start()
    main = get(bridge, "/v1/threads/main", agent="wellness")
    assert wait_until(lambda: [t["id"] for t in get(bridge, "/v1/threads", agent="wellness")["threads"]] == [main["id"]],
                      timeout=10), get(bridge, "/v1/threads", agent="wellness")
    hidden = {t["tip"]: t for t in get(bridge, "/v1/threads", agent="wellness", include_hidden=1)["threads"]}
    assert (hidden["api_trig"]["kind"], hidden["api_trig"]["origin"]) == ("routine", {"kind": "trigger"}), hidden
    assert (hidden["api_watch"]["kind"], hidden["api_watch"]["origin"]) == ("routine", {"kind": "watcher"}), hidden


def test_a_task_proposes_nothing_on_its_own(bridges, fakes):
    """Lab journey 10/12: during a purchase the payment is the person's one card; a task's own offer (« Te mettre un
    rappel pour le concert ? ») is refused in its run, plainly."""
    bridge, job = task_running(bridges, fakes)
    said = call(bridge, "offer_act", {"kind": "reminder", "label": "Te mettre un rappel ?", "about": "Concert",
                                      "params": {"at": "2027-03-11T09:00", "say": "Concert demain"}}, session=job["session_id"])
    assert "a background task proposes nothing" in text_of(said), said
    assert not [c for c in get(bridge, "/v1/approvals", agent="wellness")["items"] if c["run_id"].startswith("bip-offer-")]


# -- final review of 10/12 --------------------------------------------------------------------------------------------

REPORT_DONE = "Rapport : la carte Terra Moka de 65 € est commandée, référence TM-2210."


def person_turn(fakes, run="r2"):
    """The person's next turn in the main conversation answers at once (its stream and its status)."""
    fakes.hermes.runs[run] = [sse("run.completed", run_id=run, output="D'accord.")]
    fakes.hermes.run_info[run] = {"status": "completed", "output": "D'accord.", "usage": fakes.hermes.run_usage}


def handback_inputs(fakes, job):
    return [r["input"] for r in fakes.hermes.started.values()
            if r["session_id"] != job["session_id"] and "<!--bip:task\n" in r["input"]]


def test_words_passed_on_to_a_task_are_never_unseen_by_its_result(bridges, fakes):
    """Review 10/12 (2): what the person said while the task worked and the agent passed on to it (tell_task) is no
    message the task « never saw »: its hand-back carries no « newer » rule for it."""
    bridge, job = task_running(bridges, fakes, rounds=10_000)
    person_turn(fakes)
    sent = bridge.post("/v1/threads/main/messages", headers=AUTH,
                       json={"agent": "wellness", "client_id": "d" * 32, "text": "Prends plutôt deux cartes de 65 €."})
    assert sent.status_code == 200, sent.text
    time.sleep(3)
    told = call(bridge, "tell_task", {"id": job["id"], "text": "Prends plutôt deux cartes de 65 €."}, session="api_main")
    assert "Sent to" in text_of(told), told
    fakes.hermes.run_info[job["run_id"]] = {"status": "completed", "output": REPORT_DONE, "usage": fakes.hermes.run_usage}
    fakes.hermes.rounds = 1
    assert wait_until(lambda: handback_inputs(fakes, job), timeout=60), fakes.hermes.started
    assert "bip:newer" not in handback_inputs(fakes, job)[0]


def test_a_tasks_result_is_never_fully_silent(bridges, fakes):
    """Review 10/12 (2): the person wrote after the task started (never passed on) and the hand-back turn answers
    [SILENT]: one short line with its subject still lands in the main conversation — the result never stays only in
    the task's hidden conversation."""
    bridge, job = task_running(bridges, fakes, rounds=10_000)
    person_turn(fakes)
    sent = bridge.post("/v1/threads/main/messages", headers=AUTH,
                       json={"agent": "wellness", "client_id": "e" * 32, "text": "Au fait, il fait beau aujourd'hui."})
    assert sent.status_code == 200, sent.text
    time.sleep(3)
    fakes.hermes.run_output = "[SILENT]"
    fakes.hermes.rounds = 1
    fakes.hermes.run_info[job["run_id"]] = {"status": "completed", "output": REPORT_DONE, "usage": fakes.hermes.run_usage}
    assert wait_until(lambda: tasks(bridge)[0].get("handed_back"), timeout=60)
    lines = agent_texts(bridge)
    assert any(t and t.startswith(("Done: Carte cadeau Terra Moka", "C'est fait : Carte cadeau Terra Moka")) for t in lines), lines


def test_words_a_task_never_took_are_said_never_claimed(bridges, fakes):
    """Review 10/12 (3): words steered into a task that was already writing its answer come back unread (Hermes'
    `pending_steer`): its result says they came too late, never as if they were in it."""
    words = "Ajoute un petit mot pour l'anniversaire."
    gate = threading.Event()
    fakes.hermes.runs["r1"] = [gate, sse("run.completed", run_id="r1", output=REPORT_DONE, pending_steer=words)]
    bridge, job = task_running(bridges, fakes, rounds=10_000)
    told = call(bridge, "tell_task", {"id": job["id"], "text": words}, session="api_main")
    assert "Sent to" in text_of(told) and "goes on with it" not in text_of(told), told
    gate.set()
    assert wait_until(lambda: tasks(bridge)[0].get("untaken"), timeout=20), tasks(bridge)[0]
    fakes.hermes.run_info["r1"] = {"status": "completed", "output": REPORT_DONE, "usage": fakes.hermes.run_usage}
    fakes.hermes.rounds = 1
    assert wait_until(lambda: handback_inputs(fakes, job), timeout=60)
    note = handback_inputs(fakes, job)[0]
    assert "NOT taken into account" in note and words in note, note


def test_repeated_browser_reads_with_planning_stop_without_a_model_handback(bridges, fakes):
    events = []
    for i in range(3):
        for tool in ["mcp__stealth__get_page_content", "todo_list"]:
            events.append(sse("tool.started", run_id="r1", tool=tool, preview="{}"))
            events.append(sse("tool.completed", run_id="r1", tool=tool, preview="page",
                              unchanged_page=i > 0 and tool != "todo_list"))
    fakes.hermes.runs["r1"] = events
    bridge, _ = task_running(bridges, fakes)
    assert wait_until(lambda: tasks(bridge)[0].get("handed_back"), timeout=45), tasks(bridge)
    job = tasks(bridge)[0]
    assert job["reason"] == "loop" and not job["handed_back"]["by_agent"]
    assert fakes.hermes.seen("/v1/runs/r1/stop", "POST")
    assert len([r for r in fakes.hermes.seen("/v1/runs", "POST") if r.path == "/v1/runs"]) == 1
    assert any("Carte cadeau Terra Moka" in (line or "") and
               ("another way" in line or "autre piste" in line) for line in agent_texts(bridge)), agent_texts(bridge)
