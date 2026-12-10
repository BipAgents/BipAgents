"""Every card that waits for the person shows in the conversation where the agent asked, not only in the Boîte
(bridge-rs/src/card_place.rs `watch`, `cards_in`). Bug of 2026-11-04/05 (Alex, iPhone and Android): an agent asked for
sites (a card no longer made since 09/12) and then for an access in a secret card; neither showed in the conversation (« Je te demande un accès… » for
minutes), and an old card dated 28/10 was drawn at the end of the Discussion.

- A card made while the tool call still runs (`ask_secret` waits for the answer) is in the turn's conversation's `pending.approvals` within a second, with the Boîte's row pointing there.
- Answered through its own route (the secure field): gone from the conversation (its version moves)
  and from the Boîte, its notification read.
- A card made before placements existed (never placed) or waiting for days shows in the main conversation (1.2: the
  Boîte is gone)."""
import json
import threading
import time
from concurrent.futures import ThreadPoolExecutor

from bbkit.common import AUTH, sse
from bbkit.mcp import call as mcp_call
from bbkit.servers import wait_until
from test_connectors import setup as connectors_setup, tool as connectors_tool, cards as connectors_cards
from test_mail_cards import mail_cards, pending as mail_pending, thread_of
from test_mailbox import TOKEN as MAIL_TOKEN, add_mailbox, mail_bridge
from test_sandbox import give_tokens
from conftest import wait_registered


def watched(bridge, fakes, run_id, session, agent, tool="mcp_bipagents_connectors_ask_secret"):
    """A run of `agent` in `session` the bridge follows, in a tool call until the gate opens."""
    gate = threading.Event()
    fakes.hermes.runs[run_id] = [sse("tool.started", run_id=run_id, tool=tool, preview="x"), gate,
                                 sse("run.completed", run_id=run_id, output="C'est fait.")]
    assert bridge.post("/v1/watch", headers=AUTH,
                       json={"agent": agent, "run_id": run_id, "session_id": session}).status_code == 200
    assert wait_until(lambda: fakes.hermes.seen(f"/p/{agent}/v1/runs/{run_id}/events"))
    time.sleep(0.3)
    return gate


def page(bridge, thread, agent):
    return bridge.get(f"/v1/threads/{thread}/timeline", headers=AUTH, params={"agent": agent}).json()


def waiting_in(bridge, thread, agent, prefix):
    return [a for a in page(bridge, thread, agent)["pending"]["approvals"] or [] if a["run_id"].startswith(prefix)]


def journal(bridge):
    listed = bridge.get("/v1/notifications", headers=AUTH, params={"limit": 100})
    assert listed.status_code == 200, listed.text   # the Boîte reads it first: never an error (Android hid every card)
    return listed.json()["notifications"]


def test_a_secret_card_shows_in_the_conversation_while_the_agent_waits_and_goes_once_typed(bridges, fakes):
    bridge, _, _ = connectors_setup(bridges, fakes)
    fakes.hermes.add_session("api_s", [{"role": "user", "content": "Envoie-moi une carte pour mon identifiant"}],
                             title="Accès")
    gate = watched(bridge, fakes, "run_s", "api_s", "vie")
    thread = thread_of(bridge, "api_s", agent="vie")
    with ThreadPoolExecutor(1) as pool:
        asked = pool.submit(connectors_tool, bridge, "ask_secret",
                            {"name": "exemple", "site": "exemple.com", "kind": "password", "reason": "Pour ton compte"})
        assert wait_until(lambda: connectors_cards(bridge, "bip-secret-"), timeout=20)
        [card] = connectors_cards(bridge, "bip-secret-")
        # while the tool call still waits: in the conversation that asked, the Boîte's row opening it
        assert wait_until(lambda: waiting_in(bridge, thread, "vie", "bip-secret-"), timeout=10), page(bridge, thread, "vie")
        [inline] = waiting_in(bridge, thread, "vie", "bip-secret-")
        assert inline["request_id"] == card["request_id"] and inline["id"].startswith("a_")
        assert isinstance(inline["created_at"], (int, float))   # drawn at its own time
        assert connectors_cards(bridge, "bip-secret-")[0]["session_id"] == "api_s"
        main = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "vie"}).json()["id"]
        assert main == thread or waiting_in(bridge, main, "vie", "bip-secret-") == []
        assert [r for r in journal(bridge) if r["type"] == "secret"], journal(bridge)
        before = page(bridge, thread, "vie")["version"]
        # typed in the card (its own route, not /v1/approve): gone from the conversation and the Boîte
        sent = bridge.post(f"/v1/vault/secrets/requests/{card['request_id']}", headers=AUTH,
                           json={"allow": True, "value": "Fake-Pa55word", "identifier": "alex@example.org"})
        assert sent.status_code == 200, sent.text
        assert not asked.result(timeout=60).get("isError")
    assert connectors_cards(bridge, "bip-secret-") == []
    assert wait_until(lambda: page(bridge, thread, "vie")["version"] > before, timeout=10)
    assert waiting_in(bridge, thread, "vie", "bip-secret-") == []
    row = [r for r in journal(bridge) if r["type"] == "secret"][0]
    assert wait_until(lambda: [r for r in journal(bridge) if r["type"] == "secret"][0]["read_at"], timeout=10), row
    gate.set()


def test_a_card_made_before_placements_or_waiting_for_days_shows_in_the_main_conversation(bridges, fakes):
    """1.2 (the Boîte is gone, Alex 29/11): a card never placed, or one waiting for days, shows in the agent's main
    conversation, at its time (was: the Boîte only, since a card dated 28/10 was drawn at the end of the Discussion on
    Alex's iPhone, 5/11: the apps draw a card at its `created_at` now); a fresh one with no turn (a routine run by
    Hermes' cron) is in the main one too. An old card is still never placed late in a turn."""
    bridge, _ = mail_bridge(bridges, fakes)
    fakes.imap.folders.setdefault("Trash", [])
    fakes.imap.created.append("Trash")
    assert add_mailbox(bridge, fakes).status_code == 201
    # (a trash: what still asks since 10/12)
    made = mcp_call(bridge, "mail_bulk", {"action": "trash", "domain": "banque.example"}, token=MAIL_TOKEN)
    assert not made.get("isError"), made
    main = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "coach"}).json()["id"]
    assert len(mail_pending(bridge, main)[1]) == 1   # no turn: the main conversation
    bridge.stop()
    store = bridge.state_dir / "mail" / "tidy.json"
    kept = json.loads(store.read_text())
    [old] = kept["cards"]
    # a second card of before, its own decision (as the bridge made them before one decision was one card)
    stale = {**old, "id": "0123456789ab", "uids": [103], "message_ids": ["<p1@shop.example>"],
             "groups": [["shop.example", 1]], "sample": ["shop"], "folder": "Archive"}   # another folder: not folded
    kept["cards"].append(stale)
    old["at"] = time.time() - 8 * 86400            # 28/10: before placements
    stale["at"] = time.time() - 5 * 86400          # placed, then left waiting
    store.write_text(json.dumps(kept))
    places = bridge.state_dir / "card-places.json"
    placed = json.loads(places.read_text())
    placed.pop(f"bip-mail-{old['id']}")
    places.write_text(json.dumps(placed))
    bridge.start(write=False)
    time.sleep(2.5)                                 # the placing watch ran: an old card is not placed late
    assert sorted(c["run_id"] for c in mail_cards(bridge)) == sorted(f"bip-mail-{c['id']}" for c in (old, stale))
    shown = sorted(a["run_id"] for a in mail_pending(bridge, main)[1])
    assert shown == sorted(f"bip-mail-{c['id']}" for c in (old, stale)), shown
    assert f"bip-mail-{old['id']}" not in json.loads(places.read_text())


def test_a_renamed_agents_secret_card_shows_live_in_its_conversation(bridges, fakes):
    """Alex 5/11: Ghibli is the agent `test-agent` (made as « Test », renamed in the app: only its shown name changed).
    Its secret card, asked by its own turn, is placed and listed by its id, in the conversation the app follows."""
    bridge, _, _ = connectors_setup(bridges, fakes)
    bridge.stop()
    bridge.config["agents"]["vie"]["display_name"] = "Ghibli"
    bridge.start()
    wait_registered(bridge, ["vie"])
    give_tokens(bridge, ["vie"])   # the tools' token, as the app's install gave it
    listed = {a["id"]: a for a in bridge.get("/v1/agents", headers=AUTH).json()["agents"]}
    assert "vie" in listed and "Ghibli" in json.dumps(listed["vie"], ensure_ascii=False)
    fakes.hermes.add_session("api_r", [{"role": "user", "content": "Installe Garmin"}], title="Garmin")
    gate = watched(bridge, fakes, "run_r", "api_r", "vie")
    thread = thread_of(bridge, "api_r", agent="vie")
    with ThreadPoolExecutor(1) as pool:
        asked = pool.submit(connectors_tool, bridge, "ask_secret",
                            {"name": "garmin", "site": "connect.garmin.com", "kind": "password", "reason": "Garmin"})
        assert wait_until(lambda: waiting_in(bridge, thread, "vie", "bip-secret-"), timeout=15), page(bridge, thread, "vie")
        [card] = connectors_cards(bridge, "bip-secret-")
        assert card["agent"] == "vie" and card["session_id"] == "api_r"
        assert "Ghibli" in card["description"]   # its words say its shown name
        sent = bridge.post(f"/v1/vault/secrets/requests/{card['request_id']}", headers=AUTH,
                           json={"allow": True, "value": "Fake-Pa55word", "identifier": "alex@example.org"})
        assert sent.status_code == 200, sent.text
        assert not asked.result(timeout=60).get("isError")
    gate.set()
