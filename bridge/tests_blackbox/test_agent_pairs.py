"""Two agents' own conversation « A ⇄ B » (bridge-rs/src/agent_pairs.rs, 2026-10-29): a message between two linked
agents lands in the pair's conversation (a hidden one in the target's Hermes), not in the target's Bot Chat, the
person's main conversation with it; the asker gets the answer in the same call; the pair, its exchanges (the lines
the apps place in both agents' main conversations) and its thread are listed for both agents (their « Historique »);
a relative never sees them."""
import yaml

from bbkit.common import AUTH, set_links
from conftest import managed_install, profile, wait_registered
from test_agent_messages import TOKENS, ask, give_tokens
from test_shared_agents import link
from test_households_and_peers import household


def linked(bridge, fakes, links):
    hub = managed_install(bridge, fakes, agents=("quotidien", "coach", "budget"))
    for name in ("quotidien", "coach", "budget"):
        (profile(hub, name) / "config.yaml").write_text("model:\n  provider: custom\n  base_url: http://gpu:8888/v1\n")
    bridge.start()
    wait_registered(bridge, ["quotidien", "coach", "budget"])
    assert set_links(bridge, links).status_code == 200
    give_tokens(bridge, TOKENS)
    return hub


def test_a_message_between_two_agents_lands_in_their_own_conversation(bridges, fakes):
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    hub = linked(bridge, fakes, [{"from": "quotidien", "to": "coach"}, {"from": "coach", "to": "quotidien"}])
    assert yaml.safe_load((profile(hub, "quotidien") / "config.yaml").read_text())   # still readable
    # Coach's main conversation is there already: it is left alone
    fakes.hermes.add_session("botchat-coach", [], title="Bot Chat", agent="coach", last_active=1.0)
    fakes.hermes.run_output = "Tu as dormi 7 h 10 en moyenne cette semaine."
    text, failed = ask(bridge, "quotidien", target="bip/coach", message="Combien d'heures a-t-il dormi ?")
    assert not failed and "Coach (bip/coach) answered:\nTu as dormi 7 h 10" in text, text

    # the target answered in the pair's own conversation, hidden in its Hermes, never in its Bot Chat
    created = [(agent, body["title"]) for agent, body in fakes.hermes.created]
    assert len(created) == 1 and created[0][0] == "coach" and created[0][1].startswith("BipAgents · ⇄ p")
    pair_session = next(sid for sid, s in fakes.hermes.sessions["coach"].items() if s["title"] == created[0][1])
    assert {"id": pair_session, "title": created[0][1], "hidden": True} in fakes.hermes.patched
    run = [r for r in fakes.hermes.started.values() if r["agent"] == "coach"][-1]
    assert run["session_id"] == pair_session and run["session_id"] != "botchat-coach"
    assert run["input"].startswith("<!--bip:pair\nThis is your own conversation with Quotidien (@quotidien)")
    assert run["input"].endswith("\n-->\nMessage from Quotidien (@quotidien): Combien d'heures a-t-il dormi ?")
    assert not fakes.hermes.chats

    # both agents list the pair (their « Historique »), with its exchange: the line of their main conversations
    pairs = bridge.get("/v1/agent-pairs", params={"agent": "coach"}, headers=AUTH).json()["pairs"]
    assert len(pairs) == 1
    pair = pairs[0]
    assert [a["id"] for a in pair["agents"]] == ["coach", "quotidien"]
    assert [a["name"] for a in pair["agents"]] == ["Coach", "Quotidien"]
    assert pair["messages"] == 2 and pair["last"]["kind"] == "answer" and pair["last"]["from"] == "coach"
    assert [(e["from"], e["count"]) for e in pair["exchanges"]] == [("quotidien", 2)]
    assert bridge.get("/v1/agent-pairs", params={"agent": "quotidien"}, headers=AUTH).json()["pairs"][0]["id"] == pair["id"]
    assert bridge.get("/v1/agent-pairs", params={"agent": "budget"}, headers=AUTH).json() == {"pairs": []}
    thread = bridge.get(f"/v1/agent-pairs/{pair['id']}", headers=AUTH).json()["thread"]
    assert [(m["from"], m["to"], m["kind"], m["text"]) for m in thread] == [
        ("quotidien", "coach", "ask", "Combien d'heures a-t-il dormi ?"),
        ("coach", "quotidien", "answer", "Tu as dormi 7 h 10 en moyenne cette semaine.")]
    assert {m["exchange"] for m in thread} == {pair["exchanges"][0]["id"]}

    # the other way round: the same pair, Quotidien answering in a hidden conversation of its own
    fakes.hermes.run_output = "Le menu de la semaine est prêt."
    text, failed = ask(bridge, "coach", target="bip/quotidien", message="Tu as le menu ?")
    assert not failed and "Le menu de la semaine" in text
    assert [a for a, _ in fakes.hermes.created] == ["coach", "quotidien"]
    pair = bridge.get("/v1/agent-pairs", params={"agent": "quotidien"}, headers=AUTH).json()["pairs"][0]
    assert pair["messages"] == 4 and [(e["from"], e["count"]) for e in pair["exchanges"]] == [("quotidien", 4)]
    # and its conversation is used again
    text, failed = ask(bridge, "quotidien", target="Coach", message="Et hier ?")
    assert not failed and len(fakes.hermes.created) == 2
    runs = [r for r in fakes.hermes.started.values() if r["agent"] == "coach"]
    assert runs[-1]["session_id"] == runs[0]["session_id"] == pair_session

    # the person's app only
    assert bridge.get("/v1/agent-pairs", params={"agent": "coach"}).status_code == 401
    assert bridge.get(f"/v1/agent-pairs/{pair['id']}").status_code == 401
    assert bridge.get("/v1/agent-pairs", params={"agent": "ghost"}, headers=AUTH).status_code == 404
    assert bridge.get("/v1/agent-pairs/p000000000000", headers=AUTH).status_code == 404


def test_a_relative_never_sees_the_pair_conversation(bridges, fakes):
    a = household(bridges, fakes, "alex", ["quotidien", "coach"])
    b = household(bridges, fakes, "marie", ["vie"])
    link(a, b)
    # (1.2: Alex's own agents write to each other by default, « Isoler » aside; since Alex 05/12 an agent shared with a
    # relative too, unless the person answers « Oui » to « Isoler cet agent ? » at the share)
    give_tokens(a, TOKENS)
    fakes.hermes.run_output = "Sept heures."
    text, failed = ask(a, "quotidien", target="bip/coach", message="Combien d'heures ?")
    assert not failed and "Sept heures." in text
    assert len(a.get("/v1/agent-pairs", params={"agent": "coach"}, headers=AUTH).json()["pairs"]) == 1
    assert a.put("/v1/agents/coach/shares", headers=AUTH, json={"households": ["marie"], "confirmed": True}).status_code == 200
    assert b.post("/v1/shared-agents/coach__alex/add", headers=AUTH).status_code == 200
    give_tokens(a, TOKENS)
    text, failed = ask(a, "quotidien", target="bip/coach", message="Et hier ?")
    assert not failed, text   # shared with Marie: still one of Alex's agents
    # « Isoler cet agent ? » Oui: no more of Quotidien's messages, said as a setting
    assert a.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "coach", "on": True}).status_code == 200
    give_tokens(a, TOKENS)
    text, failed = ask(a, "quotidien", target="bip/coach", message="Et avant-hier ?")
    assert failed and "Coach is isolated: you can change that on its page." in text, text
    # Marie's view of Coach: Alex's own conversations with it (read-only, none since the share), never the pair's
    mine = b.get("/v1/threads", params={"agent": "coach__alex"}, headers=AUTH)
    assert mine.status_code == 200, mine.text
    assert mine.json()["threads"] == []
    # her bridge has no way to Alex's pairs
    assert b.get("/v1/agent-pairs", params={"agent": "coach__alex"}, headers=AUTH).status_code == 404


def test_an_agent_starts_another_on_a_task_in_its_own_conversation(bridges, fakes):
    """1.2 (Alex 28/11): « Un agent qui écrit à un autre peut le lancer sur une tâche ». With `start`, Coach starts a
    background task in ITS main conversation with the person (its result and its cards land there), under its own
    approvals; the ask is one message of the pair's exchange, nothing more shown; `back` brings its report to the
    asker too. A task never starts the agent that started it, and the hop cap counts the start."""
    import json
    from bbkit.common import tasks
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    linked(bridge, fakes, [{"from": "quotidien", "to": "coach"}, {"from": "coach", "to": "quotidien"}])
    fakes.hermes.add_session("botchat-coach", [], title="Bot Chat", agent="coach", last_active=1.0)
    fakes.hermes.rounds = 1000   # the task works on
    fakes.hermes.runs["r1"] = []   # its run's events: an open stream, as a real Hermes run's (the hub follows it)
    text, failed = ask(bridge, "quotidien", target="bip/coach", start=True, back=True,
                       message="Prépare un plan d'entraînement de 8 semaines pour le 10 km d'Alex.")
    assert not failed and text.startswith("Coach is on it as a task of its own, in its conversation with your person"), text
    assert "Its report comes back to you here when it ends." in text
    [task] = tasks(bridge, "coach")
    assert task["state"] == "running" and task["proposed_by"] == "agent:quotidien"
    assert task["from_session"] == "botchat-coach", "it works and tells in its own conversation with the person"
    assert task["report_to"]["agent"] == "quotidien"
    run = fakes.hermes.started[task["run_id"]]
    assert run["agent"] == "coach" and "Message from Quotidien (@quotidien): Prépare un plan" in run["input"]
    # never the pair's hidden conversation: no turn there, no wait for an answer
    assert not [a for a, body in fakes.hermes.created if body["title"].startswith("BipAgents · ⇄")]
    # the exchange's line counts the ask, nothing else
    pair = bridge.get("/v1/agent-pairs", params={"agent": "coach"}, headers=AUTH).json()["pairs"][0]
    assert pair["messages"] == 1 and pair["last"]["kind"] == "ask"
    # the same ask again: never a second task
    again, failed = ask(bridge, "quotidien", target="bip/coach", start=True, back=True,
                        message="Prépare un plan d'entraînement de 8 semaines pour le 10 km d'Alex.")
    assert not failed and "Coach is already on it" in again, again
    assert len(tasks(bridge, "coach")) == 1
    # the task Coach was started on (its only run going on) never starts Quotidien in turn (no ping-pong)
    back, refused = ask(bridge, "coach", target="bip/quotidien", start=True, message="Vérifie le menu de la semaine pour Alex.")
    assert refused and "Quotidien started you on this task" in back, back
    assert len(tasks(bridge, "quotidien")) == 0
    # a message with no task in it: never started
    short, refused = ask(bridge, "quotidien", target="bip/coach", start=True, message="Go")
    assert refused, short
    assert json.loads((bridge.state_dir / "jobs" / f"{task['id']}.json").read_text())["state"] == "running"



NO_REPLY_EN = ("⚠️ No reply: dgx-spark didn't produce a reply this time, even after retries. Send `continue` to try "
               "again, or switch models with /model.")
NO_REPLY_FR = ("⚠️ Pas de réponse : dgx-spark n'a pas produit de réponse cette fois, même après plusieurs essais. "
               "Envoie `continue` pour réessayer, ou change de modèle avec /model.")
LEAKS = ("dgx-spark", "/model", "No reply", "Pas de réponse", "`continue`")


def test_hermes_no_reply_is_never_the_other_agents_answer(bridges, fakes):
    """08/12, Alex's place: Vie asked Wellness for last night's sleep; Wellness' turn ended on Hermes' « ⚠️ No reply:
    dgx-spark… /model », which Vie got as Wellness' answer and the person read in their exchange. Now it is no answer:
    the target is asked once more (« continue », in the same conversation); still nothing, the asker is told plainly
    and the thread shows « answered nothing » (worded by the apps)."""
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    linked(bridge, fakes, [{"from": "quotidien", "to": "coach"}])

    # English, then an answer on « continue »: the answer
    first = len(fakes.hermes.started) + 1
    fakes.hermes.run_output = NO_REPLY_EN
    fakes.hermes.run_outputs[f"r{first + 1}"] = "Nuit du 7 au 8 : 7 h 12."
    text, failed = ask(bridge, "quotidien", target="bip/coach", message="Les chiffres de la nuit ?")
    assert not failed and "Coach (bip/coach) answered:\nNuit du 7 au 8 : 7 h 12." in text, text
    runs = [r for r in fakes.hermes.started.values() if r["agent"] == "coach"]
    assert len(runs) == 2 and runs[1]["input"] == "continue" and runs[1]["session_id"] == runs[0]["session_id"], runs

    # French every time: told plainly, asked once more only
    fakes.hermes.run_output = NO_REPLY_FR
    text, failed = ask(bridge, "quotidien", target="bip/coach", message="Et la nuit d'avant ?")
    assert not failed and "Coach got your message but couldn't answer this time" in text, text
    assert not any(leak in text for leak in LEAKS), text
    assert len([r for r in fakes.hermes.started.values() if r["agent"] == "coach"]) == 4

    pair = bridge.get("/v1/agent-pairs", params={"agent": "coach"}, headers=AUTH).json()["pairs"][0]
    thread = bridge.get(f"/v1/agent-pairs/{pair['id']}", headers=AUTH).json()["thread"]
    assert [(m["from"], m["kind"], m["text"]) for m in thread] == [
        ("quotidien", "ask", "Les chiffres de la nuit ?"), ("coach", "answer", "Nuit du 7 au 8 : 7 h 12."),
        ("quotidien", "ask", "Et la nuit d'avant ?"), ("coach", "notice", "answered nothing")], thread
    assert not any(leak in str(thread) for leak in LEAKS), thread
