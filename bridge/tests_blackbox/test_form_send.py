"""The bridge's side of the first form sent to a site (security audit 1.2, 17/11; Alex « Oui, 1re fois par site »):
`ask_to_send` on the vault's entry, after the agent's browser refused a form (test_form_send_chrome.py). One card
« Envoyer sur ce site ? » listed with the approvals (`bip-ok-…`, « Oui » / « Non »; 1.2: no « Toujours autoriser »):

- « Oui »: one sending granted to the agent's browser (`send-sites.json` beside its `busy`), nothing kept for good;
- a site in « Sites autorisés » (the person's own choice there): sent without a card, in the browser's file;
- « Non »: nothing granted, the agent told to stop.

No Chromium needed: the call only needs the agent's browser set up (its ports)."""
import json
import types
from concurrent.futures import ThreadPoolExecutor

from bbkit.mcp import not_done
from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_card_payments import TOKEN, pay_bridge

VAULT = "/v1/agent-tools/vault"


def ask_to_send(bridge, site, what="un message au service client"):
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "ask_to_send", "arguments": {"site": site, "what": what}}}
    resp = bridge.post(VAULT, json=body, headers={"Authorization": f"Bearer {TOKEN}"}, timeout=120)
    return resp.json()["result"]


def cards(bridge):
    items = bridge.get("/v1/approvals", headers=AUTH, params={"agent": "vie"}).json()["items"]
    return [i for i in items if i["run_id"].startswith("bip-ok-")]


def answered(bridge, site, choice):
    with ThreadPoolExecutor(1) as pool:
        call = pool.submit(ask_to_send, bridge, site)
        assert wait_until(lambda: cards(bridge), timeout=30), "no card"
        [card] = cards(bridge)
        said = bridge.post("/v1/approve", headers=AUTH, json={"agent": "vie", "run_id": card["run_id"], "choice": choice})
        assert said.status_code == 200, said.text
        return call.result(timeout=120), card


def allowed(bridge):
    path = bridge.data / "browsers" / "vie" / "send-sites.json"
    return json.loads(path.read_text()) if path.exists() else {}


def test_oui_grants_one_sending_toujours_keeps_the_site_and_non_nothing(bridges, fakes):
    bridge = pay_bridge(bridges, fakes, types.SimpleNamespace(port=19400))
    # « Oui »: this once
    result, card = answered(bridge, "https://contact.example/nous-ecrire", "once")
    # in the agent's language (French, else English here)
    # what its « Oui » allows, for how long (review of 18/11, F2)
    assert card["description"] in (
        "Envoyer sur ce site ? Vie veut envoyer un formulaire à contact.example : si tu dis oui, ses envois vers "
        "contact.example passent sans te redemander pendant 10 minutes",
        "Send to this site? Vie wants to send a form to contact.example: if you say yes, its sendings to "
        "contact.example go through without asking you again for 10 minutes"), card
    assert card["choices"] == ["once", "deny"], card
    assert "bip_always" not in card, card   # 1.2: no « Toujours » on any card (Alex 29/11)
    assert card["bip_detail"].endswith("« un message au service client »"), card
    assert result["isError"] is False and "do the same step again" in result["content"][0]["text"], result
    file = allowed(bridge)
    assert [g["host"] for g in file["once"]] == ["contact.example"] and "contact.example" not in file["always"], file
    assert file["once"][0]["window"] is True, file   # the site's sendings for ten minutes, not one
    sites = bridge.get("/v1/agents/vie/sandbox/sites", headers=AUTH).json()
    assert "contact.example" not in json.dumps(sites["sites"]), sites
    # the person suspends the payments (the kill switch): the « Oui » for now ends at once (review of 18/11, F3)
    assert bridge.post("/v1/vault/payments", headers=AUTH, json={"enabled": False}).status_code == 200
    assert allowed(bridge)["once"] == [], allowed(bridge)
    # « Non »: nothing more
    result, _ = answered(bridge, "forum.example", "deny")
    assert not_done(result) and "said no" in result["content"][0]["text"], result
    assert "forum.example" not in json.dumps(allowed(bridge))
    # an older app's « Toujours autoriser » (1.2: no card offers it any more, Alex 29/11): a plain « Oui », for now
    result, _ = answered(bridge, "forum.example", "always")
    assert result["isError"] is False and "for now" in result["content"][0]["text"], result
    assert "forum.example" not in allowed(bridge).get("always", []), allowed(bridge)
    sites = bridge.get("/v1/agents/vie/sandbox/sites", headers=AUTH).json()
    assert "forum.example" not in json.dumps(sites["sites"]), sites
    # for good, it is the person's own choice in « Sites autorisés » (the one list of accords, accords.rs): in the
    # browser's file; asked again, no card
    added = bridge.post("/v1/agents/vie/sandbox/sites", headers=AUTH, json={"host": "forum.example"})
    assert added.status_code == 200, added.text
    assert "forum.example" in allowed(bridge)["always"]
    sites = bridge.get("/v1/agents/vie/sandbox/sites", headers=AUTH).json()
    assert "forum.example" in json.dumps(sites["sites"]), sites
    again = ask_to_send(bridge, "forum.example")
    assert again["isError"] is False and "allowed for sending already" in again["content"][0]["text"], again
    assert not cards(bridge)
    # removed by the person: out of the browser's file too
    gone = bridge.delete("/v1/agents/vie/sandbox/sites/forum.example", headers=AUTH)
    assert gone.status_code == 200, gone.text
    assert "forum.example" not in allowed(bridge)["always"]


def test_a_tasks_card_waiting_never_holds_up_the_persons_tools(bridges, fakes):
    """Hermes patch 0029 (Alex « vraiment en parallèle », 20/11): a task's « Envoyer sur ce site ? » waits for its
    person inside its call (minutes); Hermes now sends the other sessions' calls beside it, and the bridge answers
    them at once: the person's own conversation keeps its bipagents, pay and vault tools meanwhile."""
    import time
    from bbkit.mcp import call
    from test_card_payments import PAY

    bridge = pay_bridge(bridges, fakes, types.SimpleNamespace(port=19410))
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "ask_to_send", "arguments": {"site": "contact.example", "what": "une réclamation"},
                       "_meta": {"hermes-agent/session_id": "api_task"}}}
    with ThreadPoolExecutor(1) as pool:
        waiting = pool.submit(lambda: bridge.post(VAULT, json=body, headers={"Authorization": f"Bearer {TOKEN}"},
                                                  timeout=120).json()["result"])
        assert wait_until(lambda: cards(bridge), timeout=30), "no card"

        def person(path, name, arguments):
            started = time.monotonic()
            said = bridge.post(path, json={"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                                           "params": {"name": name, "arguments": arguments,
                                                      "_meta": {"hermes-agent/session_id": "api_person"}}},
                               headers={"Authorization": f"Bearer {TOKEN}"}, timeout=30)
            return said.json()["result"], time.monotonic() - started

        for path, name, arguments in ((VAULT, "ask_to_send", {"site": "not a site"}),   # answered at once
                                      (PAY, "list_cards", {}),
                                      ("/v1/agent-tools/mcp", "reminders_list", {})):
            result, took = person(path, name, arguments)
            assert took < 5 and result.get("content"), (name, took, result)
            assert not waiting.done(), "the task's card answered meanwhile"
        [card] = cards(bridge)
        bridge.post("/v1/approve", headers=AUTH, json={"agent": "vie", "run_id": card["run_id"], "choice": "deny"})
        assert not_done(waiting.result(timeout=60))
