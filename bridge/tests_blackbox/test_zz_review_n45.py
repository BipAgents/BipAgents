"""Review of creation-n4-n5 (72bab7557): a message answered `queued` to an agent still being made. Both apps take
`queued` as « it is in the bridge's queue »: they remove the bubble and show the queue (`GET /v1/agents/{id}/queue`,
iOS ConversationModel `sent.waits` → `refreshQueue`, Android ChatModel « it shows in « En attente » instead »). Copy
into bridge/tests_blackbox/ to run."""
import json
import time
import uuid

import httpx

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_creation_instant import made_after, runs_of


def ask(bridge, agent, text):
    body = {"agent": agent, "client_id": uuid.uuid4().hex, "text": text}
    sent = httpx.post(f"{bridge.url}/v1/threads/main/messages", headers=AUTH, timeout=10, json=body)
    assert sent.status_code == 200 and sent.json()["state"] == "queued", sent.text
    return body


def test_a_message_kept_while_its_agent_is_made_is_listed_where_the_apps_look(bridges, fakes):
    """Red on 72bab7557: the apps drop the bubble on `queued` and show the queue; the kept message is not in it, so the
    person's first message vanishes from the screen until the agent is made (tens of seconds after a burst)."""
    bridge, agent, hold = made_after(bridges, fakes)
    body = ask(bridge, agent, "Mon premier message")
    listed = bridge.get(f"/v1/agents/{agent}/queue", headers=AUTH)
    assert listed.status_code == 200, listed.text
    items = listed.json().get("items") or []
    assert any(i.get("client_id") == body["client_id"] or i.get("text") == body["text"] for i in items), \
        f"queued but not in the queue the apps show: {json.dumps(listed.json())[:500]}"
    hold.write_text("go")
    bridge.commands.clear_rules()


def test_a_message_kept_while_its_agent_is_made_survives_a_bridge_stop(bridges, fakes):
    """Red on 72bab7557: kept in memory only (send.rs DEFERRED + a task); the app was told `queued` and shows no
    « Pas envoyé »: a bridge stopped before the agent is made loses the message for good. (Before, the request was
    cut, and the app offered « Réessayer » with the same id.)"""
    bridge, agent, hold = made_after(bridges, fakes)
    ask(bridge, agent, "Message avant l'arrêt")
    bridge.stop()
    hold.write_text("go")
    bridge.commands.clear_rules()
    time.sleep(1)
    bridge.start(write=False)
    assert wait_until(lambda: runs_of(fakes, agent, "Message avant l'arrêt"), timeout=120), \
        "a message answered `queued` was lost by a bridge stop"
