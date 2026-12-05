"""05/12 (review of fix-hermes-nudge-shown): two sub-agents finishing together come back as ONE row, Hermes' batch header
« [IMPORTANT: 2 background subagent delegations completed for this session. … » then their reports
(gateway/run_notifications.py; in an API conversation its kind is `async_delegation_complete`, gateway/wake.py). The
bridge took it for the person's words (their bubble, search, the Carnet, Live, shares) and never handed it back
(`subtask_report` knew only a row opening on « [ASYNC DELEGATION »): with subtask-result-to-origin, the results of a
task's two sub-agents never reached the conversation the task was asked in. Now a report like one alone
(bridge-rs/src/hermes_rows.rs `report`): handed back, shown from its first report on, where the apps draw their card.
Review of 05/12: through the API Hermes writes one row per sub-agent (no header): every report at the end of a
conversation is read, a task's told once each; a message the person typed is never a report."""
import time

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_cronwatch import SUB_AGENT_NOTE, TOKEN, NOW, a_tasks_sub_agent_scene

HEADER = ("[IMPORTANT: 2 background subagent delegations completed for this session. Treat these results as one "
          "completion batch and send at most one consolidated user-facing response. If a result does not change the "
          "current conclusion, absorb it silently.]")
FIRST = ("[ASYNC DELEGATION COMPLETE — deleg_a1]\nA background subagent you dispatched earlier has finished.\n"
         "Original goal: Un prénom de lapin roux\nStatus: completed   API calls: 3   Duration: 12s\n--- RESULT ---\n"
         "Noisette")
SECOND = ("[ASYNC DELEGATION COMPLETE — deleg_b2]\nA background subagent you dispatched earlier has finished.\n"
          "Original goal: Un prénom de lapin blanc, et son portrait\nStatus: completed   API calls: 4   Duration: 15s\n"
          "--- RESULT ---\nCaramel, portrait : /home/hermes/.hermes/media/caramel.png")
REPORTS = f"{FIRST}\n\n{SECOND}"
BATCH = f"{HEADER}\n\n{REPORTS}"


def batch_comes(hermes, session, **kind):
    """Hermes records the two results as the conversation's last (user) row, which moves now."""
    hermes.messages[("", session)].append({"role": "user", "content": BATCH, "timestamp": time.time(), **kind})
    hermes.sessions[""][session]["message_count"] = len(hermes.messages[("", session)])
    hermes.sessions[""][session]["last_active"] = time.time()


def timeline_of(bridge, session):
    threads = bridge.get("/v1/threads", headers=AUTH, params={"agent": "wellness"}).json()["threads"]
    [thread] = [t for t in threads if t.get("tip") == session]
    resp = bridge.get(f"/v1/threads/{thread['id']}/timeline", headers=AUTH, params={"agent": "wellness"})
    assert resp.status_code == 200, resp.text
    return resp.json()["items"]


@pytest.mark.slow
@pytest.mark.parametrize("kind", [{"display_kind": "async_delegation_complete"}, {}])
def test_two_sub_agents_finishing_together_are_handed_back_and_shown_as_a_report(bridges, fakes, kind):
    """A conversation whose agent launched two sub-agents: their results come together. The agent tells them (its
    short turn there, the second one's picture linked), and the conversation shows the reports, never Hermes' header nor
    a bubble of the person's."""
    bridge = bridges.new(change=lambda c: c.update(cron={"watch": True, "interval_seconds": 0.3, "window_hours": 12}))
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", '["wellness"]', NOW, NOW))])
    hermes = fakes.hermes
    hermes.v0225 = True
    hermes.rounds = 1
    hermes.run_output = "Tes deux lapins : **Noisette** et **Caramel** (son portrait est prêt)."
    hermes.add_session("api_7", [{"role": "user", "content": "Trouve deux prénoms de lapin, en arrière-plan"},
                                 {"role": "assistant", "content": "J'ai lancé deux sous-agents."}],
                       title="Lapins", last_active=time.time() - 600, started_at=1)
    bridge.start()
    listed = lambda: len([r for r in hermes.seen("/api/sessions", "GET") if r.path == "/api/sessions"])   # noqa: E731
    base = listed()
    assert wait_until(lambda: listed() >= base + 2, timeout=40)   # the conversation seen before the results
    batch_comes(hermes, "api_7", **kind)
    assert wait_until(lambda: "r1" in hermes.started, timeout=20), "never handed back"
    turn = hermes.started["r1"]
    assert turn["session_id"] == "api_7" and turn["input"].startswith("<!--bip:subtask\n"), turn["input"][:200]
    # the second sub-agent's picture is linked: the whole batch was read, not its header
    assert turn["input"].endswith("MEDIA:/home/hermes/.hermes/media/caramel.png\n-->"), turn["input"][-200:]

    items = timeline_of(bridge, "api_7")
    texts = [(i.get("role"), i.get("text") or "") for i in items]
    assert ("person", REPORTS) in texts, texts            # the apps' card « Résultat d'une sous-tâche »
    assert not any("[IMPORTANT" in t for _, t in texts), texts
    persons = [t for r, t in texts if r == "person" and not t.startswith("[ASYNC DELEGATION")]
    assert persons == ["Trouve deux prénoms de lapin, en arrière-plan"], texts
    time.sleep(1.0)
    assert len(hermes.started) == 1   # once


# Through the API (every conversation of the bridge), pinned Hermes records each sub-agent's result as a row of its own
# (gateway/run_notifications.py l.1548-1557, « API delivery does not start a model turn, so there is nothing to
# coalesce »), its kind `async_delegation_complete`: review of 05/12, only the last one was handed back.
FIRST_OWN = FIRST + ", portrait : /home/hermes/.hermes/media/noisette.png"


def results_come(hermes, session, *texts):
    """Hermes records each sub-agent's result as its own row, one after the other; the conversation moves now."""
    for text in texts:
        hermes.messages[("", session)].append({"role": "user", "content": text, "timestamp": time.time(),
                                               "display_kind": "async_delegation_complete"})
    hermes.sessions[""][session]["message_count"] = len(hermes.messages[("", session)])
    hermes.sessions[""][session]["last_active"] = time.time()


@pytest.mark.slow
def test_two_sub_agents_finishing_together_through_the_api_are_both_handed_back(bridges, fakes):
    """Review of 05/12 (probe, red on 3ed0989c9: the first one's portrait was not linked): two rows, one per sub-agent,
    at the end of a conversation. One hand-back tells both, oldest first, each portrait linked; each shows as its card."""
    bridge = bridges.new(change=lambda c: c.update(cron={"watch": True, "interval_seconds": 0.3, "window_hours": 12}))
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", '["wellness"]', NOW, NOW))])
    hermes = fakes.hermes
    hermes.v0225 = True
    hermes.rounds = 1
    hermes.run_output = "Tes deux lapins : **Noisette** et **Caramel**, leurs portraits sont prêts."
    hermes.add_session("api_7", [{"role": "user", "content": "Trouve deux prénoms de lapin, en arrière-plan"},
                                 {"role": "assistant", "content": "J'ai lancé deux sous-agents."}],
                       title="Lapins", last_active=time.time() - 600, started_at=1)
    bridge.start()
    listed = lambda: len([r for r in hermes.seen("/api/sessions", "GET") if r.path == "/api/sessions"])   # noqa: E731
    base = listed()
    assert wait_until(lambda: listed() >= base + 2, timeout=40)   # the conversation seen before the results
    results_come(hermes, "api_7", FIRST_OWN, SECOND)
    assert wait_until(lambda: "r1" in hermes.started, timeout=20), "never handed back"
    turn = hermes.started["r1"]
    assert turn["session_id"] == "api_7", turn
    assert turn["input"].startswith("<!--bip:subtask\nThe 2 background sub-tasks you delegated are finished: their "
                                    "reports are the 2 messages just before this note"), turn["input"][:300]
    assert turn["input"].endswith("MEDIA:/home/hermes/.hermes/media/noisette.png\n"
                                  "MEDIA:/home/hermes/.hermes/media/caramel.png\n-->"), turn["input"][-300:]
    items = timeline_of(bridge, "api_7")
    texts = [(i.get("role"), i.get("text") or "") for i in items]
    assert ("person", FIRST_OWN) in texts and ("person", SECOND) in texts, texts
    time.sleep(1.0)
    assert len(hermes.started) == 1   # once, for both


@pytest.mark.slow
def test_a_tasks_two_sub_agents_through_the_api_are_both_told_once(bridges, fakes):
    """Review of 05/12 (probe, red on 3ed0989c9: « Caramel » told where the task was asked, « Noisette » never): two
    rows at once, both told there; then a third sub-agent's row after them: told alone, the first two never again."""
    bridge, hermes = a_tasks_sub_agent_scene(bridges, fakes)
    results_come(hermes, "api_task", FIRST, SECOND)
    assert wait_until(lambda: "r1" in hermes.started, timeout=20), "never handed back"
    turn = hermes.started["r1"]
    assert turn["session_id"] == "api_asked", f"told in {turn['session_id']}, not where the task was asked"
    assert turn["input"].startswith(SUB_AGENT_NOTE), turn["input"][:200]
    assert "Noisette" in turn["input"] and "Caramel" in turn["input"], turn["input"]
    third = "[ASYNC DELEGATION COMPLETE — deleg_c3]\n--- RESULT ---\nPompon"
    results_come(hermes, "api_task", third)
    assert wait_until(lambda: "r2" in hermes.started, timeout=20), "the third one never told"
    again = hermes.started["r2"]
    assert again["session_id"] == "api_asked" and "Pompon" in again["input"], again["input"]
    assert "Noisette" not in again["input"] and "Caramel" not in again["input"], again["input"]
    time.sleep(1.5)
    assert [t["session_id"] for t in hermes.started.values()] == ["api_asked", "api_asked"]


def test_a_message_the_person_typed_like_a_report_stays_theirs(bridges, fakes):
    """Review of 05/12 (probe): the person typed Hermes' header in the app (its time note first): their message,
    whole, in the conversation."""
    typed = ("[IMPORTANT: 2 background subagent delegations completed for this session.] Regarde :\n\n"
             "[ASYNC DELEGATION COMPLETE — x]\n--- RESULT ---\nNoisette")
    fakes.hermes.v0225 = True
    fakes.hermes.add_session("api_typed", [
        {"role": "user", "content": f"<!--bip:now jeudi 4 décembre 2026, 21:35-->\n{typed}"},
        {"role": "assistant", "content": "C'est un message de Hermes, pas le tien."},
    ], title="Bot Chat", last_active=time.time(), started_at=1)
    bridge = bridges.new().start()
    items = timeline_of(bridge, "api_typed")
    assert [(i.get("role"), i.get("text")) for i in items] == [
        ("person", typed), ("agent", "C'est un message de Hermes, pas le tien.")], items


@pytest.mark.slow
def test_a_tasks_two_sub_agents_are_told_where_the_task_was_asked(bridges, fakes):
    """The lab's scene of 04/12 (test_cronwatch.py), the task's two sub-agents finishing together: their results are
    told where the task was asked (subtask-result-to-origin), both in the hidden note; the task's conversation gets no
    turn."""
    bridge, hermes = a_tasks_sub_agent_scene(bridges, fakes)
    batch_comes(hermes, "api_task", display_kind="async_delegation_complete")
    assert wait_until(lambda: "r1" in hermes.started, timeout=20), "never handed back"
    turn = hermes.started["r1"]
    assert turn["session_id"] == "api_asked", f"told in {turn['session_id']}, not where the task was asked"
    assert turn["input"].startswith(SUB_AGENT_NOTE), turn["input"][:200]
    assert "Noisette" in turn["input"] and "Caramel" in turn["input"], turn["input"]
    assert "[IMPORTANT" not in turn["input"]
    time.sleep(1.5)
    assert [t["session_id"] for t in hermes.started.values()] == ["api_asked"], "a turn in the task's own conversation"
