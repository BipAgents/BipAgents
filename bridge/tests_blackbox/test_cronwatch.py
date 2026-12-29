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


def a_done_task(bridge, job_id: str, from_session=None, **extra):
    """A background task of Wellness already over (else as `extra` says), its own conversation « 🧩 Prénoms de lapin »
    (`api_task`): the bridge keeps it as a file (no route since 1.2)."""
    folder = bridge.data / "jobs"
    folder.mkdir(parents=True, exist_ok=True)
    job = {"id": job_id, "kind": "task", "agent": "wellness", "title": "Prénoms de lapin",
           "prompt": "Fais trouver trois prénoms de lapin par un sous-agent.", "state": "done", "reason": "",
           "session_id": "api_task", "created": time.time() - 300, "updated": time.time() - 240,
           "tokens": {"input": 0, "output": 0, "cached": 0}, **extra}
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


TOLD = "Le sous-agent a fini : **Noisette**, **Caramel** et **Pompon** pour ton lapin."
SUB_AGENT_NOTE = "<!--bip:subtask\nThe sub-agent your background work « Prénoms de lapin » launched"


def a_tasks_sub_agent_scene(bridges, fakes, **task):
    """The lab's scene of 04/12 (`test_a_tasks_sub_agent_is_told_where_the_task_was_asked`), the task asked in
    `api_asked`, its file as `task` says: the bridge started, the task's conversation seen before its sub-agent's
    report. A task said running runs on Hermes (`task-run`) until the test ends it."""
    bridge = bridges.new(change=lambda c: (c["agents"]["Wellness"].update(shares="external"), c.update(
        cron={"watch": True, "interval_seconds": 0.3, "window_hours": 12})))
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", '["wellness"]', NOW, NOW))])
    hermes = fakes.hermes
    hermes.v0225 = True
    hermes.rounds = 1
    hermes.run_output = TOLD
    hermes.run_info["task-run"] = {"status": "running"}
    hermes.add_session("api_main", [{"role": "user", "content": "Bonjour"}, {"role": "assistant", "content": "Bonjour !"}],
                       title="Bot Chat", last_active=time.time() - 900, started_at=1)
    hermes.add_session("api_asked", [{"role": "user", "content": "Trouve trois prénoms de lapin en arrière-plan"},
                                     {"role": "assistant", "content": "C'est lancé."}],
                       title="Lapin", last_active=time.time() - 600, started_at=2)
    hermes.add_session("api_task", [{"role": "user", "content": "Fais trouver trois prénoms de lapin par un sous-agent."},
                                    {"role": "assistant", "content": "Le sous-agent cherche, je reviens vers toi."}],
                       title="🧩 Prénoms de lapin", last_active=time.time() - 300, started_at=3)
    a_done_task(bridge, "t0000000000ab", "api_asked", **task)
    bridge.start()
    listed = lambda: len([r for r in hermes.seen("/api/sessions", "GET") if r.path == "/api/sessions"])   # noqa: E731
    base = listed()
    assert wait_until(lambda: listed() >= base + 2, timeout=40)   # the task's conversation seen before its report
    return bridge, hermes


def the_report_comes(hermes, said="Three rabbit names: Noisette, Caramel, Pompon.", session="api_task"):
    """The sub-agent's report, stored by Hermes as the last (user) turn of the task's conversation, which moves now."""
    hermes.messages[("", session)].append({"role": "user", "content": f"[ASYNC DELEGATION RESULT] {said}"})
    hermes.sessions[""][session]["message_count"] = 3
    hermes.sessions[""][session]["last_active"] = time.time()


@pytest.mark.slow
@pytest.mark.parametrize("session", ["api_task", "api_asked"])
def test_a_sub_agent_that_only_says_where_its_report_is(bridges, fakes, session):
    """Review of 29/12: a sub-agent (a task's, or the conversation's own) wrote its report in a file and only said
    where: the file goes with the message, as the one its `MEDIA:` line hands over, never another agent's it reads.
    Its words come in Hermes' own block (goal, context), longer than a short report."""
    bridge, hermes = a_tasks_sub_agent_scene(bridges, fakes)
    folder = bridge.state_dir / "shares" / "wellness"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "lapins.md").write_text("# Lapins\n- Noisette\n- Caramel\n")
    others = "".join(f"MEDIA:/lecture/vie/bilan{n}.pdf\n" for n in range(6))
    the_report_comes(hermes, f"Goal: {'three rabbit names. ' * 40}\n--- RESULT ---\nC'est écrit dans /partage/lapins.md.\n"
                             f"{others}MEDIA:/partage/portrait.png", session)
    assert wait_until(lambda: "r1" in hermes.started, timeout=20)
    turn = hermes.started["r1"]
    assert turn["session_id"] == "api_asked"
    lines = "End your message with these lines:\nMEDIA:/partage/portrait.png\nMEDIA:/partage/lapins.md\n"
    assert lines in turn["input"], turn["input"]


@pytest.mark.slow
def test_a_stopped_tasks_sub_agent_is_told_nowhere(bridges, fakes):
    """Review of 04/12 (point 1): the person stopped the task; its sub-agent's report, back later in the task's
    conversation, is told nowhere, neither a turn where the task was asked nor a notification (jobs.rs `ended`: nothing
    goes on behind the person's stop; Alex 28/11). Before, it was told in the conversation the person had stopped."""
    bridge, hermes = a_tasks_sub_agent_scene(bridges, fakes, reason="stopped")
    the_report_comes(hermes)
    assert wait_until(lambda: hermes.started or bridge.logged("a task's sub-agent: its task was stopped, nothing told"),
                      timeout=20)
    time.sleep(1.0)
    assert not hermes.started, f"told in {[t['session_id'] for t in hermes.started.values()]} behind the stop"
    assert not fakes.apns.pushes()


@pytest.mark.slow
def test_a_running_tasks_sub_agent_waits_for_the_task_to_end(bridges, fakes):
    """Review of 04/12 (point 2): the task still runs (a long tool) while its sub-agent's report is last in its
    conversation: nothing is told « after that work ended » yet; the report waits, read again at each poll, and is told
    where the task was asked once the task ended (its own result told there too), once, never in the task's own."""
    bridge, hermes = a_tasks_sub_agent_scene(bridges, fakes, state="running", run_id="task-run", reason=None,
                                             budget_eur=1.0, started=time.time() - 60, step_started=time.time() - 60)
    fetched = lambda: len(hermes.seen("/api/sessions/api_task/messages"))   # noqa: E731
    the_report_comes(hermes)
    seen = fetched()
    assert wait_until(lambda: hermes.started or fetched() >= seen + 6, timeout=20)
    time.sleep(1.0)
    assert not hermes.started, "told « after that work ended » while the task still runs"
    # the task ends: its own result where it was asked, then its sub-agent's
    hermes.run_info["task-run"] = {"status": "completed", "output": "C'est fait, le sous-agent cherche encore.",
                                   "usage": {"input_tokens": 1_000, "output_tokens": 100}}
    told = lambda: [t for t in hermes.started.values() if t["input"].startswith(SUB_AGENT_NOTE)]   # noqa: E731
    assert wait_until(told, timeout=40)
    assert told()[0]["session_id"] == "api_asked"
    assert "Three rabbit names: Noisette, Caramel, Pompon." in told()[0]["input"]
    assert wait_until(lambda: len(bridge.logged("handback delivered")) >= 2, timeout=30)
    time.sleep(1.0)
    assert len(told()) == 1
    assert [t["session_id"] for t in hermes.started.values()] == ["api_asked", "api_asked"], hermes.started


@pytest.mark.slow
def test_a_tasks_sub_agent_is_told_once_across_a_restart(bridges, fakes):
    """Review of 04/12 (point 3): the agent tells the report where the task was asked, so it stays last in the task's
    conversation; a restart of the bridge within `FRESH` of that conversation's last move read it as new again and told
    it a second time. Its print on the task's file: told once."""
    bridge, hermes = a_tasks_sub_agent_scene(bridges, fakes)
    the_report_comes(hermes)
    assert wait_until(lambda: "r1" in hermes.started, timeout=20)
    assert hermes.started["r1"]["session_id"] == "api_asked"
    hermes.messages[("", "api_asked")].append({"role": "assistant", "content": TOLD})   # what Hermes keeps of the turn
    assert wait_until(lambda: bridge.logged("handback delivered"), timeout=20)
    bridge.restart()
    assert wait_until(lambda: len(hermes.started) > 1
                      or bridge.logged("a task's sub-agent: its report was already told"), timeout=40)
    time.sleep(1.0)
    assert list(hermes.started) == ["r1"], f"told again after the restart: {hermes.started}"


@pytest.mark.slow
def test_a_tasks_sub_agent_the_agent_could_not_tell_keeps_its_recap(bridges, fakes):
    """Review of 04/12 (point 4): the agent could not write (Hermes refuses its turn): the task's template goes where
    the task was asked, and the report's recap waits for the next message there (live_brief.rs), the report being in
    no conversation the agent reads. Before, the watcher's turns had no briefs: no recap was kept."""
    bridge, hermes = a_tasks_sub_agent_scene(bridges, fakes)
    hermes.start_failures = 10**6
    the_report_comes(hermes)
    assert wait_until(lambda: bridge.logged("handback: the agent did not write, template sent"), timeout=90)
    assert bridge.logged("handback: the agent did not write, template sent")[0]["session"] == "api_asked"
    recap = bridge.state_dir / "call-recaps" / "wellness" / "api_asked.txt"
    assert recap.exists(), "no recap kept: at « je prends Caramel », the agent would not know what it is about"
    assert "Noisette, Caramel, Pompon" in recap.read_text()
