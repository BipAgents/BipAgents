"""Review of fix-restock-pay-loop (b975de3e7): its tests, kept (the « finding » ones failed on b975de3e7).

R*: pay_with_card / confirm_payment / cancel_payment in view (tool_diet.rs PAY_DIRECT).
D*: start_task never starts the same task twice (jobs.rs same_task).
Tests named *_finding_* failed on b975de3e7 (each one a finding, fixed since); the others were evidence."""
import json
import time

import pytest
import yaml

from bbkit.common import AUTH, tasks
from bbkit.mcp import call, text_of
from bbkit.servers import wait_until
from test_card_payments import CARD
from test_jobs import TASK, with_device
from test_vault_contacts import VIE, contacts_bridge
from conftest import wait_registered

PAY_TOOLS = ("pay_with_card", "confirm_payment", "cancel_payment")


def profile(space):
    return space / "profiles" / "vie"


def config_of(space):
    return yaml.safe_load((profile(space) / "config.yaml").read_text()) or {}


def defer(space):
    return ((config_of(space).get("tools") or {}).get("tool_search") or {}).get("defer") or []


def pay_entries(space):
    return [d for d in defer(space) if "bipagents_pay__" in d]


def pay_server(space):
    return (config_of(space).get("mcp_servers") or {}).get("bipagents_pay")


def pay_tools_list(bridge):
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}
    resp = bridge.post("/v1/agent-tools/pay", json=body, headers={"Authorization": f"Bearer {VIE}"})
    assert resp.status_code == 200, resp.text
    return resp.json()["result"]["tools"]


def visible_pay_tools(bridge, space):
    """What Hermes shows the model directly from the pay server (patch 0009: an MCP tool is deferred unless
    `!<name>` is in tools.tool_search.defer; a server the profile lacks shows nothing)."""
    if not isinstance(pay_server(space), dict):
        return []
    entries = set(defer(space))
    return [t["name"] for t in pay_tools_list(bridge) if f"!mcp__bipagents_pay__{t['name']}" in entries]


# --- R: visibility ----------------------------------------------------------------------------------------------------

def test_R2_the_lab_case_pay_with_card_is_in_the_restock_turns_visible_tools(bridges, fakes, tmp_path):
    """Evidence: an agent its person lets pay (card for it, payments on) sees pay_with_card directly: its profile has
    the bipagents_pay server AND the `!` entries, and the server lists the tool. Also: the schemas' size."""
    space = tmp_path / "spaces" / "vie"
    bridge = contacts_bridge(bridges, fakes, vie_space=space)
    wait_registered(bridge, ["vie"])
    assert wait_until(lambda: "!mcp__bipagents_vault__vault_create_login" in defer(space), timeout=15), defer(space)
    assert bridge.post("/v1/vault/payments", headers=AUTH, json={"enabled": True}).status_code == 200
    assert bridge.post("/v1/vault", headers=AUTH, json={**CARD, "agents": ["vie"]}).status_code == 201
    assert wait_until(lambda: sorted(visible_pay_tools(bridge, space)) == sorted(PAY_TOOLS), timeout=15), \
        (pay_server(space), pay_entries(space))
    tools = {t["name"]: t for t in pay_tools_list(bridge)}
    sizes = {n: len(json.dumps(tools[n], ensure_ascii=False)) for n in PAY_TOOLS}
    print(f"\n[review] pay tools in view, schema chars: {sizes}, total {sum(sizes.values())} "
          f"(~{sum(sizes.values()) // 4} tokens per model call)")
    # the defer list is stable while nothing changes (no toggle per turn: the prompt cache holds)
    before = defer(space)
    time.sleep(2)
    assert defer(space) == before


def test_R3_visibility_follows_the_card_and_the_switch(bridges, fakes, tmp_path):
    """Evidence: the card deleted, the card given to another agent only, payments resumed, another agent."""
    space = tmp_path / "spaces" / "vie"
    bridge = contacts_bridge(bridges, fakes, vie_space=space)
    wait_registered(bridge, ["vie"])
    assert wait_until(lambda: "!mcp__bipagents_vault__vault_create_login" in defer(space), timeout=15), defer(space)
    assert bridge.post("/v1/vault/payments", headers=AUTH, json={"enabled": True}).status_code == 200
    made = bridge.post("/v1/vault", headers=AUTH, json={**CARD, "agents": ["vie"]})
    assert made.status_code == 201, made.text
    assert wait_until(lambda: len(pay_entries(space)) == 3, timeout=15), defer(space)
    # suspended, then resumed: back in view
    assert bridge.post("/v1/vault/payments", headers=AUTH, json={"enabled": False}).status_code == 200
    assert wait_until(lambda: pay_entries(space) == [], timeout=15), defer(space)
    assert bridge.post("/v1/vault/payments", headers=AUTH, json={"enabled": True}).status_code == 200
    assert wait_until(lambda: len(pay_entries(space)) == 3, timeout=15), defer(space)
    # the card taken from Vie (given to Coach only): behind the search
    moved = bridge.patch(f"/v1/vault/{made.json()['id']}", headers=AUTH, json={"agents": ["coach"]})
    assert moved.status_code == 200, moved.text
    assert wait_until(lambda: pay_entries(space) == [], timeout=15), defer(space)
    # given back, then deleted: behind the search
    back = bridge.patch(f"/v1/vault/{made.json()['id']}", headers=AUTH, json={"agents": ["vie"]})
    assert back.status_code == 200, back.text
    assert wait_until(lambda: len(pay_entries(space)) == 3, timeout=15), defer(space)
    assert bridge.delete(f"/v1/vault/{made.json()['id']}", headers=AUTH).status_code in (200, 204)
    assert wait_until(lambda: pay_entries(space) == [], timeout=15), defer(space)


@pytest.mark.parametrize("closed", ["family", "project"])
def test_R1_finding_a_closed_agent_never_has_the_payment_tools_in_view(bridges, fakes, tmp_path, closed):
    """The family's agent (its members write in its one conversation) and a project agent (friends read it) are
    « closed » (agents_admin::soul_text `open`): their SOUL.md has no payments block. Once in a space of their own
    (own_space::apart_when_idle) they may hold a card (vault.rs `holder`; `confirmed` skips cards), and payments on,
    card_pay::shopping says Card: PAY_DIRECT then puts pay_with_card in view for them, though their rules never speak
    of paying (tool_diet.rs says « the payments block of its SOUL.md says so »)."""
    space = tmp_path / "spaces" / "vie"
    bridge = bridges.new()
    bridge.state_dir.mkdir(parents=True, exist_ok=True)
    if closed == "family":
        (bridge.state_dir / "family-agent.json").write_text(json.dumps({"agent": "vie", "agents": ["vie"]}))
    else:
        (bridge.state_dir / "project-agents.json").write_text(json.dumps(
            {"projects": {"vie": {"created": time.time(), "ends": "2099-12-31", "archived": False, "lang": "fr"}}}))
    bridges_new = bridges.new
    bridges.new = lambda: bridge   # contacts_bridge builds on this very bridge (its state seeded above)
    try:
        bridge = contacts_bridge(bridges, fakes, vie_space=space)
    finally:
        bridges.new = bridges_new
    wait_registered(bridge, ["vie"])
    assert bridge.post("/v1/vault/payments", headers=AUTH, json={"enabled": True}).status_code == 200
    made = bridge.post("/v1/vault", headers=AUTH, json={**CARD, "agents": ["vie"]})
    assert made.status_code == 201, made.text   # a closed agent in its own space may be given a card
    time.sleep(3)
    print(f"\n[review] {closed}: pay server registered: {isinstance(pay_server(space), dict)}, "
          f"entries: {pay_entries(space)}")
    assert visible_pay_tools(bridge, space) == [], \
        f"the {closed} agent (SOUL without payments) has the payment tools in view: {visible_pay_tools(bridge, space)}"


# --- D: the same task never started twice (proposed twice until 1.2: `propose_task` is gone, Alex 28/11) -------------

def under_way(bridge):
    return [j for j in tasks(bridge) if j["state"] in ("new", "running", "paused")]


def test_D1_finding_a_long_task_started_again_is_started_twice(bridges, fakes):
    """start_tool stores tk::head(prompt, 8000) but same_task compares the whole prompt: a task over 8000 characters
    would never match the one already under way."""
    bridge = with_device(bridges)
    fakes.hermes.rounds = 1000
    long = "Prépare le dossier de location complet. " + "Détaille chaque pièce justificative. " * 260
    assert len(long) > 8000
    args = {"title": "Dossier location", "instructions": long}
    first = call(bridge, "start_task", args)
    assert text_of(first).startswith("Started in the background"), first
    again = call(bridge, "start_task", args)
    assert text_of(again).startswith("Already under way"), f"started twice: {text_of(again)[:80]}"
    assert len(under_way(bridge)) == 1


def test_D2_evidence_the_lab_loop_is_cut(bridges, fakes):
    """Evidence: the lab's exact call five times: one task, never isError."""
    bridge = with_device(bridges)
    fakes.hermes.rounds = 1000
    args = {"title": "Supprimer la page", "instructions": "Delete the page with id paiement-de-la-place-stromae."}
    answers = [call(bridge, "start_task", args) for _ in range(5)]
    assert text_of(answers[0]).startswith("Started in the background")
    assert all(not a["isError"] and text_of(a).startswith("Already under way") for a in answers[1:]), answers
    assert len(under_way(bridge)) == 1


@pytest.mark.slow
def test_D3_a_task_under_way_is_never_started_again(bridges, fakes):
    """The very same words while the task still runs: no second task next to it."""
    bridge = with_device(bridges)
    fakes.hermes.rounds, fakes.hermes.step = 1000, 10
    assert not call(bridge, "start_task", {"title": "Long", "instructions": TASK["instructions"]})["isError"]
    again = call(bridge, "start_task", {"title": "Écoles", "instructions": TASK["instructions"]})
    assert text_of(again).startswith("Already under way"), f"a second task next to the first: {text_of(again)[:90]}"


def test_D4_note_a_trailing_full_stop_makes_another_task(bridges, fakes):
    """Not counted as a finding: « slightly reworded » (here only a final full stop) is a new task."""
    bridge = with_device(bridges)
    fakes.hermes.rounds = 1000
    args = {"title": "Supprimer la page", "instructions": "Delete the page with id paiement-de-la-place"}
    assert text_of(call(bridge, "start_task", args)).startswith("Started in the background")
    second = call(bridge, "start_task", {**args, "instructions": args["instructions"] + "."})
    print(f"\n[review] with a final full stop: {text_of(second)[:60]}")
