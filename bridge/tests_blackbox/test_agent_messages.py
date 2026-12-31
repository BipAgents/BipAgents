"""Asking another agent from any conversation (`message_agent` of the bridge's MCP, bridge-rs/src/agent_messages.rs).

Real-day bench 2026-10-28: Quotidien, linked to Coach, never had `message_agent`: Hermes injects its own only in an
agent's « Bot Chat ». The bridge's tool is offered while the agent may write to another one (1.2: the person's own
agents by default, « Isoler » aside), kept out of Hermes' tool search, checks the link, asks the target in the two agents' own conversation
(not its Bot Chat any more, 2026-10-29) signed like a peer's message and brings its answer back in the same call."""
import hashlib
import json

import yaml

from bbkit.common import AUTH
from bbkit.mcp import not_done
from bbkit.servers import wait_until
from conftest import managed_install, profile, servers, wait_registered

MCP = "/v1/agent-tools/mcp"
TOKENS = {"quotidien": "quotidien-token-0123456789abcdefghij", "coach": "coach-token-0123456789abcdefghijklmn",
          "budget": "budget-token-0123456789abcdefghijklm"}


def give_tokens(bridge, names):
    path = bridge.state_dir / "agent-tools.json"
    tokens = json.loads(path.read_text())["tokens"] if path.exists() else {}
    for name in names:
        tokens[name] = hashlib.sha256(TOKENS[name].encode()).hexdigest()
    path.write_text(json.dumps({"tokens": tokens}, indent=1) + "\n")


def rpc(bridge, who, method, params=None):
    body = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}
    return bridge.post(MCP, json=body, headers={"Authorization": f"Bearer {TOKENS[who]}"}).json()


def names(bridge, who):
    return [t["name"] for t in rpc(bridge, who, "tools/list")["result"]["tools"]]


def ask(bridge, who, **arguments):
    result = rpc(bridge, who, "tools/call", {"name": "message_agent", "arguments": arguments})["result"]
    return result["content"][0]["text"], not_done(result)


FRENCH = ("<!-- bipagents:language -->\nLanguage: answer in the language your person writes in. When you write first "
          "(a routine, a report, a reminder), write in French.\n<!-- /bipagents:language -->\n")


def test_the_health_agent_is_asked_like_any_other_unless_the_person_isolates_it(bridges, fakes):
    """Alex 05/12 (Vie's morning podcast: « Wellness n'est pas joignable »): the agent the person gave their health to
    has no rule of its own. Not isolated, Quotidien asks it and gets its answer; isolated by the person (« Isoler cet
    agent ? » Oui), the refusal gives the sentence to relay in the person's language, never « pas joignable »; taken
    out, asked again. Red before (53e919aee): refused, isolated or not, with « kept apart (… its health …) »."""
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    hub = managed_install(bridge, fakes, agents=("quotidien", "coach", "budget"))
    for name in ("quotidien", "coach", "budget"):
        (profile(hub, name) / "config.yaml").write_text("model:\n  provider: custom\n  base_url: http://gpu:8888/v1\n")
    (profile(hub, "quotidien") / "SOUL.md").write_text(f"Tu es Quotidien.\n\n{FRENCH}")
    health = bridge.state_dir / "health"
    health.mkdir(parents=True, exist_ok=True)
    (health / "agents.json").write_text(json.dumps({"agents": ["coach"], "categories": {"coach": ["sleep"]}}))
    bridge.start()
    wait_registered(bridge, ["quotidien", "coach", "budget"])
    give_tokens(bridge, TOKENS)
    fakes.hermes.run_output = "Tu as dormi 6 h 46 en moyenne cette semaine."
    text, failed = ask(bridge, "quotidien", target="bip/coach", message="Combien d'heures a-t-il dormi cette semaine ?")
    assert not failed and "6 h 46" in text, text
    isolate = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "coach", "on": True})
    assert isolate.status_code == 200, isolate.text
    give_tokens(bridge, TOKENS)
    text, failed = ask(bridge, "quotidien", target="bip/coach", message="Et hier ?")
    assert failed and "« Coach est isolé : tu peux changer ça sur sa page. »" in text, text
    assert "joignable" not in text and "kept apart" not in text, text
    # its « Santé » stays with it while isolated (the person isolates it so that it stays there)
    assert bridge.get("/v1/agents/coach/settings", headers=AUTH).json()["health"]["on"] is True
    assert bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "coach", "on": False}).status_code == 200
    give_tokens(bridge, TOKENS)
    text, failed = ask(bridge, "quotidien", target="bip/coach", message="Et hier ?")
    assert not failed, text


def test_the_persons_agents_get_message_agent_and_its_call_brings_the_answer(bridges, fakes):
    """1.2 (« Isoler », rules.rs; before: a link ticked in « Qui peut écrire à qui »): the person's own agents write to
    each other by default, so each has `message_agent` at once; an isolated agent writes to none and none to it."""
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    hub = managed_install(bridge, fakes, agents=("quotidien", "coach", "budget"))
    for name in ("quotidien", "coach", "budget"):
        (profile(hub, name) / "config.yaml").write_text("model:\n  provider: custom\n  base_url: http://gpu:8888/v1\n")
    bridge.start()
    wait_registered(bridge, ["quotidien", "coach", "budget"])
    give_tokens(bridge, TOKENS)
    for name in ("quotidien", "coach", "budget"):
        assert "message_agent" in names(bridge, name), name   # 1.2: no link to tick
    # its Hermes was given the new list (a new tools URL) and keeps the tool out of the tool search
    config = yaml.safe_load((profile(hub, "quotidien") / "config.yaml").read_text())
    assert "!mcp__bipagents__message_agent" in config["tools"]["tool_search"]["defer"]
    # and giving it files, offered along (token lab of 2026-11-07: behind the search, the file never left)
    assert "!mcp__bipagents__send_files_to_agent" in config["tools"]["tool_search"]["defer"]
    assert "?v=" in servers(profile(hub, "quotidien"))["bipagents"]["url"]
    # the call: in Quotidien and Coach's own conversation (agent_pairs.rs, test_agent_pairs.py), signed as a peer's
    # message, its answer brought back
    fakes.hermes.run_output = "Tu as dormi 7 h 10 en moyenne cette semaine."
    text, failed = ask(bridge, "quotidien", target="bip/coach", message="Combien d'heures a-t-il dormi cette semaine ?")
    assert not failed, text
    assert "Coach (bip/coach) answered:" in text and "7 h 10" in text
    created = [body for agent, body in fakes.hermes.created if agent == "coach"]
    assert len(created) == 1 and created[0]["title"].startswith("BipAgents · ⇄ p")
    runs = [r for r in fakes.hermes.started.values() if r["agent"] == "coach"]
    assert runs[-1]["input"].endswith(
        "Message from Quotidien (@quotidien): Combien d'heures a-t-il dormi cette semaine ?")
    assert not [c for c in fakes.hermes.chats if c["agent"] == "coach"]      # nothing in its Bot Chat
    # A path of Quotidien's own folders: Coach sees none of them, so nothing is sent (no hop counted) and Quotidien is
    # told to give the file first (token lab of 2026-11-07: « dans /envoi/analyses.pdf », four times).
    runs = len(fakes.hermes.started)
    text, failed = ask(bridge, "quotidien", target="bip/coach", message="Lis /envoi/analyses.pdf, la ferritine ?")
    assert failed and text.startswith("Not done: Nothing was sent: Coach sees none of your folders") and "send_files_to_agent" in text
    assert len(fakes.hermes.started) == runs
    # the same conversation again, by name too
    text, failed = ask(bridge, "quotidien", target="Coach", message="Et la semaine d'avant ?")
    assert not failed and len([b for a, b in fakes.hermes.created if a == "coach"]) == 1
    runs = [r for r in fakes.hermes.started.values() if r["agent"] == "coach"]
    assert runs[-1]["session_id"] == runs[-2]["session_id"]
    # Coach isolated (« Isoler »): nobody writes to it any more, it writes to nobody
    assert bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "coach", "on": True}).status_code == 200
    give_tokens(bridge, TOKENS)                                     # registered again (its list changed)
    refused, failed = ask(bridge, "quotidien", target="bip/coach", message="Salut")
    assert failed, refused
    refused, failed = ask(bridge, "coach", target="bip/quotidien", message="Salut")
    assert failed, refused
    assert wait_until(lambda: "message_agent" not in names(bridge, "coach"), timeout=10)
    # another household's agent: only where both people's rules allow it (here no household is linked)
    text, failed = ask(bridge, "quotidien", target="bip/coach__lea", message="Salut")
    assert failed and "hasn't let you write to Coach (lea)" in text, text
    text, failed = ask(bridge, "quotidien", target="bip/coach", message="  ")
    assert failed
