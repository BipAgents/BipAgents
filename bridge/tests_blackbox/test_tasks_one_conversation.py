"""Background tasks without a sub-conversation (design « Tâches sans sous-conversation », Alex 09/12: « Plus de
sous-conversations », « on déplie rien »): a task keeps its own Hermes session under the hood, but the person has one
conversation per agent. Its thread is a hidden `task` one from its start (never listed), a link to it opens the
conversation it shows in, every push and card of its session goes there, once; the tasks' conversations adopted
visible before are hidden when the bridge starts (no compatibility window), their notifications read."""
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
