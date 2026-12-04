"""The watcher of the turns no run of the bridge carries (cronwatch.rs) end to end: Bot Chat turns taken alone pushed as
« reply ready », never while that conversation is on screen, and sub-agents' reports. The watcher starts 10 s after
the bridge. Routines: test_routines.py (the bridge runs them)."""
import json
import time

import pytest

from bbkit.common import AUTH, in_session, on_screen, pushed_text, boite_items
from bbkit.servers import wait_until

TOKEN = "c" * 64
NOW = "2026-10-21T08:00:00.000Z"


def stamp(seconds_ago: float) -> str:
    return time.strftime("%Y%m%d_%H%M%S", time.gmtime(time.time() - seconds_ago))   # the bridge runs with TZ=UTC


def watching(bridges):
    bridge = bridges.new(change=lambda c: c.update(cron={"watch": True, "interval_seconds": 0.3, "window_hours": 12}))
    bridge.seed_db([
        ("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
         (TOKEN, "sandbox", '["wellness"]', NOW, NOW)),
        ("INSERT INTO cron_jobs (agent, job, name, notify, last_seen) VALUES (?,?,?,?,?)",
         ("wellness", "0681ac73805e", "Tri des e-mails", 0, NOW)),
    ])
    return bridge


@pytest.mark.slow
def test_a_bot_chat_turn_taken_alone_is_pushed_once_unless_on_screen(bridges, fakes):
    bridge = watching(bridges)
    hermes = fakes.hermes
    hermes.add_session("api_bot", [{"role": "user", "content": "Bonjour"}, {"role": "assistant", "content": "Ancienne réponse"}],
                       title="Bot Chat")
    bridge.start()
    fetched = lambda: len(hermes.seen("/api/sessions/api_bot/messages"))   # noqa: E731
    assert wait_until(lambda: fetched() >= 1, timeout=20)                  # baseline: nothing old is pushed
    hermes.messages[("", "api_bot")] += [{"role": "user", "content": "[Routine] Point de midi"},
                                         {"role": "assistant", "content": "Wellness dit que ta nuit était bonne."}]
    hermes.sessions[""]["api_bot"]["message_count"] = 4
    assert wait_until(lambda: len(fakes.apns.pushes()) >= 1, timeout=10)
    payload = fakes.apns.payloads()[0]
    assert payload["t"] == "reply" and in_session(bridge, payload, "api_bot") and payload["r"] == "session:api_bot"
    assert pushed_text(bridge, payload) == "Wellness dit que ta nuit était bonne."
    # The conversation open on the phone (its event stream): the next turn is not pushed.
    with on_screen(bridge):
        hermes.messages[("", "api_bot")] += [{"role": "user", "content": "Et demain ?"},
                                             {"role": "assistant", "content": "Grand soleil."}]
        hermes.sessions[""]["api_bot"]["message_count"] = 6
        seen = fetched()
        assert wait_until(lambda: fetched() >= seen + 2, timeout=10)
        time.sleep(0.5)
        assert len(fakes.apns.pushes()) == 1


@pytest.mark.slow
def test_a_subtask_report_left_without_a_reply_is_pushed_once(bridges, fakes):
    """A background delegate_task's report, stored by Hermes as the conversation's last (user) turn without waking the
    agent: pushed once it is still last a poll later, with the file it names as its line (`[push] previews`), when the
    agent does not write about it itself (`[cron] subtask_handback = false`)."""
    bridge = bridges.new(change=lambda c: c.update(cron={"watch": True, "interval_seconds": 0.3, "window_hours": 12,
                                                         "subtask_handback": False},
                                                   push={"previews": True}))
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", '["wellness"]', NOW, NOW))])
    hermes = fakes.hermes
    hermes.add_session("api_7", [{"role": "user", "content": "Fais le podcast"}, {"role": "assistant", "content": "Je lance."}],
                       title="Podcast")
    bridge.start()
    assert wait_until(lambda: hermes.seen("/api/sessions", "GET"), timeout=20)    # first sight: what is there is old
    time.sleep(0.5)
    hermes.messages[("", "api_7")].append({"role": "user", "content": "[ASYNC DELEGATION RESULT] Done: "
                                           "/home/hermes/.hermes/media/podcast_jeudi.mp3 is ready."})
    hermes.sessions[""]["api_7"]["message_count"] = 3
    assert wait_until(lambda: fakes.apns.pushes(), timeout=10)
    time.sleep(1.0)
    assert len(fakes.apns.pushes()) == 1
    payload = fakes.apns.payloads()[0]
    assert payload["aps"]["alert"] == {"loc-key": "notif.subtask", "body": "notif.subtask"}   # the words: journal / sealed
    assert payload["t"] == "subtask" and in_session(bridge, payload, "api_7")
    assert fakes.apns.pushes()[0].header("apns-collapse-id") is None   # a report never replaces another
    assert pushed_text(bridge, payload) == "🎧 Podcast jeudi"


@pytest.mark.slow
def test_a_report_already_there_at_first_sight_of_a_fresh_conversation_is_told(bridges, fakes):
    """04/12 (lab): a conversation made a moment ago whose sub-agent finished before the watcher first saw it (the
    report in 11 s, a poll every 30 s): its report was taken for old, never told. A conversation active within the last
    minutes has a report it ends on told once; an old one (and one the agent already answered) stays as it is."""
    bridge = bridges.new(change=lambda c: c.update(cron={"watch": True, "interval_seconds": 0.3, "window_hours": 12}))
    hermes = fakes.hermes
    hermes.rounds = 1
    hermes.run_output = "Voici trois prénoms : Rouky, Caramel, Paprika."
    report = {"role": "user", "content": "[ASYNC DELEGATION BATCH COMPLETE — deleg_1] Rouky, Caramel, Paprika."}
    asked = [{"role": "user", "content": "Lance un sous-agent"}, {"role": "assistant", "content": "C'est lancé."}]
    hermes.add_session("api_new", [*asked, report], title="Chat", last_active=time.time() - 20)
    hermes.add_session("api_old", [*asked, report], title="Old", last_active=time.time() - 3600)
    hermes.add_session("api_done", [*asked, report, {"role": "assistant", "content": "Voilà."}], title="Done",
                       last_active=time.time() - 20)
    bridge.start()
    assert wait_until(lambda: "r1" in hermes.started, timeout=20)
    turn = hermes.started["r1"]
    assert turn["session_id"] == "api_new" and turn["input"].startswith("<!--bip:subtask\n")
    hermes.messages[("", "api_new")].append({"role": "assistant", "content": hermes.run_output})
    hermes.sessions[""]["api_new"]["message_count"] = 4
    time.sleep(2.0)
    assert [t["session_id"] for t in hermes.started.values()] == ["api_new"]   # once, and only the fresh one


@pytest.mark.slow
def test_a_subtask_report_left_without_a_reply_is_told_by_the_agent(bridges, fakes):
    """2026-10-25: the same report (still last a poll later, nobody woke the agent): the agent takes one short turn in
    that conversation, the note hidden from the person, and writes the message itself (the file the sub-agent made
    linked); it is in the Boîte, tagged with the conversation, and pushed once."""
    bridge = bridges.new(change=lambda c: c.update(cron={"watch": True, "interval_seconds": 0.3, "window_hours": 12}))
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", '["wellness"]', NOW, NOW))])
    hermes = fakes.hermes
    hermes.rounds = 1
    hermes.run_output = "Ton podcast de jeudi est prêt :\n- 12 minutes\n- deux voix\nMEDIA:/home/hermes/.hermes/media/podcast_jeudi.mp3"
    hermes.add_session("api_7", [{"role": "user", "content": "Fais le podcast"}, {"role": "assistant", "content": "Je lance."}],
                       title="Podcast")
    bridge.start()
    assert wait_until(lambda: hermes.seen("/api/sessions", "GET"), timeout=20)
    time.sleep(0.5)
    hermes.messages[("", "api_7")].append({"role": "user", "content": "[ASYNC DELEGATION RESULT] Done: "
                                           "/home/hermes/.hermes/media/podcast_jeudi.mp3 is ready."})
    hermes.sessions[""]["api_7"]["message_count"] = 3
    assert wait_until(lambda: "r1" in hermes.started, timeout=10)
    turn = hermes.started["r1"]
    assert turn["session_id"] == "api_7" and turn["input"].startswith("<!--bip:subtask\n")
    assert turn["input"].endswith("MEDIA:/home/hermes/.hermes/media/podcast_jeudi.mp3\n-->")

    # the agent's message is the conversation's own item (background_turn.rs: no Boîte copy), the journal points at
    # it and pushes it once; the sub-agent's file is one of its attachments
    reply = hermes.run_output
    hermes.messages[("", "api_7")].append({"role": "assistant", "content": reply})   # what Hermes keeps of the turn

    def rows():
        found = bridge.get("/v1/notifications", headers=AUTH).json()["notifications"]
        return [r for r in found if r["type"] == "reply" and r["session_id"] == "api_7" and r["m"]]

    assert wait_until(rows, timeout=20)
    assert boite_items(bridge) == []
    row = rows()[0]
    page = bridge.get(f"/v1/threads/{row['c']}/timeline", headers=AUTH, params={"agent": "wellness"}).json()
    [said] = [i for i in page["items"] if i["id"] == row["m"]]
    assert said["text"] == "Ton podcast de jeudi est prêt :\n- 12 minutes\n- deux voix"
    assert [a["path"] for a in said["attachments"]] == ["/home/hermes/.hermes/media/podcast_jeudi.mp3"]
    assert wait_until(lambda: fakes.apns.pushes())
    time.sleep(1.5)
    payloads = fakes.apns.payloads()
    assert len(payloads) == 1 and payloads[0]["m"] == row["m"] and in_session(bridge, payloads[0], "api_7")
    assert len(hermes.started) == 1   # once


def a_done_task(bridge, job_id: str, from_session=None):
    """A background task of Wellness already over, its own conversation « 🧩 Prénoms de lapin » (`api_task`): the
    bridge keeps it as a file (no route since 1.2)."""
    folder = bridge.data / "jobs"
    folder.mkdir(parents=True, exist_ok=True)
    job = {"id": job_id, "kind": "task", "agent": "wellness", "title": "Prénoms de lapin",
           "prompt": "Fais trouver trois prénoms de lapin par un sous-agent.", "state": "done", "reason": "",
           "session_id": "api_task", "created": time.time() - 300, "updated": time.time() - 240,
           "tokens": {"input": 0, "output": 0, "cached": 0}}
    if from_session:
        job["from_session"] = from_session
    (folder / f"{job_id}.json").write_text(json.dumps(job, ensure_ascii=False))


@pytest.mark.slow
@pytest.mark.parametrize("asked_in", ["api_asked", None])
def test_a_tasks_sub_agent_is_told_where_the_task_was_asked(bridges, fakes, asked_in):
    """04/12 (lab, 1.2): a background task launched a sub-agent and ended before it; the sub-agent's report came back
    in the task's own conversation (« 🧩 … »), where the agent told it: nothing on the phone opens that conversation,
    the result was lost to the person. Now the agent tells it where the task was asked (its `from_session`, else its
    main conversation), the report in the hidden note; the task's conversation gets no turn."""
    bridge = bridges.new(change=lambda c: c.update(cron={"watch": True, "interval_seconds": 0.3, "window_hours": 12}))
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", '["wellness"]', NOW, NOW))])
    hermes = fakes.hermes
    hermes.v0225 = True
    hermes.rounds = 1
    told = "Le sous-agent a fini : **Noisette**, **Caramel** et **Pompon** pour ton lapin."
    hermes.run_output = told
    hermes.add_session("api_main", [{"role": "user", "content": "Bonjour"}, {"role": "assistant", "content": "Bonjour !"}],
                       title="Bot Chat", last_active=time.time() - 900, started_at=1)
    hermes.add_session("api_asked", [{"role": "user", "content": "Trouve trois prénoms de lapin en arrière-plan"},
                                     {"role": "assistant", "content": "C'est lancé."}],
                       title="Lapin", last_active=time.time() - 600, started_at=2)
    hermes.add_session("api_task", [{"role": "user", "content": "Fais trouver trois prénoms de lapin par un sous-agent."},
                                    {"role": "assistant", "content": "Le sous-agent cherche, je reviens vers toi."}],
                       title="🧩 Prénoms de lapin", last_active=time.time() - 300, started_at=3)
    a_done_task(bridge, "t0000000000aa", asked_in)
    bridge.start()
    listed = lambda: len([r for r in hermes.seen("/api/sessions", "GET") if r.path == "/api/sessions"])   # noqa: E731
    base = listed()
    assert wait_until(lambda: listed() >= base + 2, timeout=40)   # the task's conversation seen before its report
    report = "[ASYNC DELEGATION RESULT] Three rabbit names: Noisette, Caramel, Pompon."
    hermes.messages[("", "api_task")].append({"role": "user", "content": report})
    hermes.sessions[""]["api_task"]["message_count"] = 3
    assert wait_until(lambda: "r1" in hermes.started, timeout=20)
    turn = hermes.started["r1"]
    origin = asked_in or "api_main"
    assert turn["session_id"] == origin, f"told in {turn['session_id']}, not where the task was asked"
    assert turn["input"].startswith("<!--bip:subtask\nThe sub-agent your background work « Prénoms de lapin » launched")
    assert "Three rabbit names: Noisette, Caramel, Pompon." in turn["input"]   # the report in the note
    hermes.messages[("", origin)].append({"role": "assistant", "content": told})   # what Hermes keeps of the turn

    def rows():
        found = bridge.get("/v1/notifications", headers=AUTH).json()["notifications"]
        return [r for r in found if r["type"] == "reply" and r["m"]]

    assert wait_until(rows, timeout=20)
    row = rows()[0]
    assert in_session(bridge, {"c": row["c"]}, origin), row
    page = bridge.get(f"/v1/threads/{row['c']}/timeline", headers=AUTH, params={"agent": "wellness"}).json()
    assert [i["text"] for i in page["items"] if i["id"] == row["m"]] == [told]
    time.sleep(1.5)
    assert [t["session_id"] for t in hermes.started.values()] == [origin], "a turn in the task's own conversation"
    assert not [r for r in bridge.get("/v1/notifications", headers=AUTH).json()["notifications"]
                if r.get("session_id") == "api_task"]
