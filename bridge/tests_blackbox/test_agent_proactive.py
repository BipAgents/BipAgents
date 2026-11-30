"""« Initiative », per agent (proactive agents, part 2: bridge-rs/src/agent_proactive.rs; passation-pro
briefs/design-agents-proactifs.md §2; contracts/proactive/cases.json): three levels, « off · basic · smart », basic for
every agent of the person until they change it (Alex 22/11, D1 A, D4 B), in the agent's settings and set with
`PUT /v1/agents/{id}/proactive`; none for an agent other people talk to (409); « arrête de me proposer des choses »
turns it off, only in a turn of the person's own conversation, never back on (D3 A). An app 1.0 sees its settings as
before, with one more key it ignores."""
import json
import re
import threading
import time
from pathlib import Path

from bbkit.common import AUTH, sse
from bbkit.mcp import call, give_token, not_done, rpc, text_of
from bbkit.servers import wait_until
from test_agents_admin import managed

CASES = json.loads((Path(__file__).resolve().parents[2] / "contracts" / "proactive" / "cases.json").read_text())
TOKEN = "proactive-token-0123456789abcdefghij"


def settings(bridge, agent):
    resp = bridge.get(f"/v1/agents/{agent}/settings", headers=AUTH)
    assert resp.status_code == 200, resp.text
    return resp.json()


def put(bridge, agent, body):
    return bridge.put(f"/v1/agents/{agent}/proactive", headers=AUTH, json=body)


def tool_names(bridge, token=TOKEN):
    tools = rpc(bridge, "tools/list", token=token).json()["result"]["tools"]
    return [t["name"] for t in tools]


def token_back(bridge, agent="budget"):
    """Its tools' list changed (off takes plan_propose out: plans.rs), so the bridge registered them again, in the
    background after « arrête de me proposer des choses », with a token of its own since this test's isn't its Hermes
    profile's (agent_tools.rs `register_at`): once it did, this test's back."""
    import hashlib
    path = bridge.state_dir / "agent-tools.json"
    ours = hashlib.sha256(TOKEN.encode()).hexdigest()

    def theirs():
        try:
            return json.loads(path.read_text())["tokens"].get(agent) != ours
        except (OSError, ValueError, KeyError):
            return False
    assert wait_until(theirs, timeout=20)
    give_token(bridge, agent, TOKEN)


def kept(bridge):
    path = bridge.state_dir / "agent_proactive.json"
    return json.loads(path.read_text()) if path.exists() else None


def own_and_project(bridges, fakes):
    """A managed place with Budget (the person's own) and a project agent (others talk to it)."""
    bridge, home = managed(bridges, fakes, isolated=True)
    assert bridge.post("/v1/agents", headers=AUTH, json={"name": "Budget", "kind": "finance"}).status_code == 201
    made = bridge.post("/v1/project-agents", headers=AUTH, json={"name": "Voyage à Lisbonne", "ends": time.time() + 86400 * 10,
                                                                   "lang": "fr", "category": "creative"})
    assert made.status_code == 201, made.text
    return bridge, made.json()["agent"]


def test_every_agent_of_the_person_is_smart_and_the_switch_is_gone(bridges, fakes):
    """1.2 (Alex 28/11): « Initiative » fixed at « Intelligente », no route, no « arrête de me proposer des choses »."""
    bridge, project = own_and_project(bridges, fakes)
    give_token(bridge, "budget", TOKEN)
    assert settings(bridge, "budget")["proactive"] == {"level": "smart", "smart_ok": False}
    assert put(bridge, "budget", {"level": "off"}).status_code in (404, 405)
    assert "proactive_off" not in tool_names(bridge)


def test_an_agent_others_talk_to_has_no_initiative(bridges, fakes):
    bridge, project = own_and_project(bridges, fakes)
    shown = settings(bridge, project)
    assert "proactive" not in shown
    assert kept(bridge) is None


def test_a_watchers_urgent_message_is_time_sensitive_and_the_same_words_are_pushed_once(bridges, fakes):
    """Review 1 (R3, R4): a watcher's URGENT message reaches the phone at the system's urgent level
    (`aps.interruption-level` time-sensitive, `urgent: 1`: watchers.rs → background_turn.rs `deliver_urgent`); its turn
    read the line rule in its hidden note; the same words again soon after are in the conversation again, not pushed
    again (`same_report`, a watcher's only)."""
    from test_watchers import boite, check, setup as watcher_setup, turns
    bridge, value, conn, _ = watcher_setup(bridges, fakes)
    assert check(bridge, conn)["step"] == "baseline"
    fakes.hermes.run_output = "URGENT\nUn créneau ce soir à 18 h : réserve vite."
    value.write_text("ce soir 18:00")
    assert check(bridge, conn)["urgent"] is True
    [turn] = turns(fakes)
    assert "a reminder or a single piece of news fits in one short line" in turn["input"], turn["input"]
    assert turn["input"].count("-->") == 1 and turn["input"].endswith("-->")
    words = "Un créneau ce soir à 18 h : réserve vite."
    assert wait_until(lambda: [i for i in boite(bridge) if i["text"] == words], timeout=20)
    first = next(i for i in boite(bridge) if i["text"] == words)
    assert wait_until(lambda: [p for p in fakes.apns.payloads() if p.get("m") == f"o_{first['id']}"], timeout=20)
    [push] = [p for p in fakes.apns.payloads() if p.get("m") == f"o_{first['id']}"]
    assert push["aps"]["interruption-level"] == "time-sensitive" and push["urgent"] == 1 and push["t"] == "boite", push
    # an ordinary message of a watcher is still not pushed at all; nothing else is urgent
    others = [p for p in fakes.apns.payloads() if p.get("m") != f"o_{first['id']}"]
    assert all("interruption-level" not in p.get("aps", {}) for p in others), others
    # the same words again, at once: in the conversation again, no second push
    value.write_text("ce soir 18:30")
    assert check(bridge, conn)["urgent"] is True
    assert wait_until(lambda: len([i for i in boite(bridge) if i["text"] == words]) == 2, timeout=20)
    time.sleep(1.5)
    assert len([p for p in fakes.apns.payloads() if p.get("aps", {}).get("interruption-level")]) == 1
