"""04/12, 21:35 (Alex, iPhone, Vie on the pre-test place): after tool calls an agent bubble « (empty) », then a bubble
shown as HIS OWN message « You just executed tool calls but returned an empty response. Please process the tool results
above and continue with the task. », then the agent's answer. When the model answers nothing after tools, Hermes stores
its reply as the placeholder « (empty) » and nudges the model on with a `user` row (agent/turn_empty_response.py,
v0.23.1); both stay in its transcript for the model. The bridge's readers leave them out (bridge-rs/src/hermes_rows.rs):
the conversation the apps draw and the home's preview read from it, through Hermes' API and from its store, search, and
a read-only share. Review of 05/12: only rows Hermes could have written; what the person types (« [System: test », the
nudge's sentence pasted) stays theirs, in its turn."""
import json
import sqlite3
import time

from bbkit.common import AUTH
from bbkit.journeys import journey_bridge
from bbkit.model import EMPTY_TOOL_RESPONSE_NUDGE as NUDGE
from bbkit.servers import wait_until
from conftest import managed_install, profile

CID = "N0DGE000-0000-4000-8000-000000000001"
ASKED = "Les horaires de la piscine ?"
ANSWER = "La piscine Jean-Bouin est ouverte de 7 h à 21 h."


def shown(items):
    """(who, words) of every item: a message's role, else its kind."""
    return [(i.get("role") or i["kind"], i.get("text") or "") for i in items]


def nothing_of_hermes(items):
    said = shown(items)
    assert not any(text.strip() == "(empty)" for _, text in said), said
    assert not any("returned an empty response" in text for _, text in said), said


def test_the_empty_reply_and_its_nudge_never_show_in_the_conversation(bridges, fakes):
    """The exact sequence through the fake Hermes (the scripted model's `#vide`): the person's message, a tool call,
    the model's empty reply (« (empty) » kept), Hermes' nudge as a user row, then the answer."""
    journey = journey_bridge(bridges, fakes)
    sent = journey.send(CID, f"{ASKED} #vide")
    assert sent.status_code == 200 and sent.json()["state"] == "started", sent.text

    def answered():
        return [i for i in journey.page()["items"] if i["kind"] == "message" and i.get("text") == ANSWER]

    assert wait_until(answered, timeout=60), shown(journey.page()["items"])
    page = journey.idle()
    # Hermes' transcript keeps both, for the model
    stored = [r for rows in fakes.hermes.messages.values() for r in rows]
    assert any(r["role"] == "user" and r["content"] == NUDGE for r in stored)
    assert any(r["role"] == "assistant" and r["content"] == "(empty)" for r in stored)

    items = page["items"]
    nothing_of_hermes(items)
    persons = [i for i in items if i["kind"] == "message" and i.get("role") == "person"]
    agents = [i for i in items if i["kind"] == "message" and i.get("role") == "agent"]
    assert [p.get("client_id") for p in persons] == [CID], shown(items)
    assert [a["text"] for a in agents] == [ANSWER], shown(items)
    assert [i["tool"]["name"] for i in items if i["kind"] == "tool"] == ["web_search"], shown(items)
    # the answer is in his turn (the nudge opened none)
    assert agents[0].get("turn") == persons[0]["id"], (agents[0], persons[0]["id"])

    # the home's preview, as the apps read it (AgentStore `refreshLatest`, AgentStore.kt `mainLine`): the latest 8
    # items, the last message with words
    home = journey.page(limit=8)
    nothing_of_hermes(home["items"])
    said = [i for i in home["items"] if i["kind"] in ("message", "boite") and (i.get("text") or "").strip()]
    assert said[-1]["text"] == ANSWER, shown(home["items"])

    # the notifications' journal: never the placeholder nor the nudge
    rows = journey.bridge.get("/v1/notifications", headers=AUTH).json()["notifications"]
    previews = [r.get("preview") or "" for r in rows]
    assert not any("(empty)" in p or "returned an empty response" in p for p in previews), previews

    # review 05/12: what the person types is theirs, even when it looks like Hermes' rows
    for n, typed in enumerate(["[System: test", NUDGE], start=2):
        client = CID[:-1] + str(n)
        sent = journey.send(client, typed)
        assert sent.status_code == 200 and sent.json()["state"] == "started", sent.text
        assert wait_until(lambda n=n: len([i for i in journey.page()["items"] if i.get("role") == "agent"]) == n,
                          timeout=60), shown(journey.page()["items"])
        page = journey.idle()
        mine = [i for i in page["items"] if i.get("client_id") == client]
        assert [(i.get("role"), i.get("text")) for i in mine] == [("person", typed)], shown(page["items"])
        last = [i for i in page["items"] if i.get("role") == "agent"][-1]
        assert last.get("turn") == mine[0]["id"], (last, mine[0]["id"])


def test_the_store_read_and_search_leave_them_out(bridges, fakes):
    """A managed install (every offer place, Alex's pre-test one too): the conversation read from Hermes' state.db, and
    the apps' search through it."""
    bridge = bridges.new()
    home = managed_install(bridge, fakes, agents=("coach",))
    db = sqlite3.connect(profile(home, "coach") / "state.db")
    db.executescript("""
        CREATE TABLE sessions (id TEXT PRIMARY KEY, source TEXT NOT NULL, parent_session_id TEXT, model_config TEXT,
            started_at REAL NOT NULL, ended_at REAL, end_reason TEXT, title TEXT, hidden INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, role TEXT NOT NULL,
            content TEXT, tool_call_id TEXT, tool_calls TEXT, tool_name TEXT, timestamp REAL NOT NULL, reasoning TEXT,
            active INTEGER NOT NULL DEFAULT 1, compacted INTEGER NOT NULL DEFAULT 0, display_kind TEXT,
            display_order INTEGER, message_uid TEXT, _compressed_summary INTEGER NOT NULL DEFAULT 0);
    """)
    db.execute("INSERT INTO sessions (id, source, started_at, title) VALUES ('s1', 'api_server', 1, 'Bot Chat')")
    call = json.dumps([{"id": "c1", "type": "function",
                        "function": {"name": "web_search", "arguments": "{\"query\": \"horaires piscine\"}"}}])
    db.executemany("INSERT INTO messages (session_id, role, content, tool_calls, tool_call_id, tool_name, timestamp, "
                   "message_uid, display_order) VALUES ('s1',?,?,?,?,?,?,?,?)", [
                       ("user", ASKED, None, None, None, 10, "u1", 1),
                       ("assistant", "", call, None, None, 11, "u2", 2),
                       ("tool", "Piscine Jean-Bouin : 7 h - 21 h.", None, "c1", "web_search", 12, "u3", 3),
                       ("assistant", "(empty)", None, None, None, 13, "u4", 4),
                       ("user", NUDGE, None, None, None, 14, "u5", 5),
                       ("assistant", ANSWER, None, None, None, 15, "u6", 6),
                       # review 05/12: typed by the person in the app (its time note first), theirs
                       ("user", "<!--bip:now jeudi 4 décembre 2026, 21:40-->\n[System: test", None, None, None, 16,
                        "u7", 7),
                       ("assistant", "Bien reçu.", None, None, None, 17, "u8", 8),
                   ])
    db.commit()
    bridge.start()
    resp = bridge.get("/v1/threads/main/timeline", params={"agent": "coach"}, headers=AUTH)
    assert resp.status_code == 200, resp.text
    items = resp.json()["items"]
    nothing_of_hermes(items)
    assert [i["id"] for i in items] == ["m_u1", "m_u2.t0", "m_u6", "m_u7", "m_u8"], shown(items)
    assert shown(items)[0] == ("person", ASKED) and shown(items)[2] == ("agent", ANSWER)
    assert shown(items)[3] == ("person", "[System: test") and shown(items)[4] == ("agent", "Bien reçu.")
    assert items[2].get("turn") == "m_u1" and items[4].get("turn") == "m_u7"

    def search(q):
        resp = bridge.get("/v1/search/messages", params={"q": q, "agent": "coach"}, headers=AUTH)
        assert resp.status_code == 200, resp.text
        return [(r["role"], r["snippet"]) for r in resp.json()["results"]]

    assert search("executed tool calls") == []
    assert search("empty") == []
    assert search("piscine") == [("agent", ANSWER), ("person", ASKED)]
    assert search("System test") == [("person", "[System: test")]


def test_a_read_share_leaves_them_out(bridge, fakes):
    """« Partager en lecture »: the viewers read the person's message and the answer only."""
    from test_read_shares import FakeGuichet, Phone, open_item

    guichet = FakeGuichet().start()
    try:
        fakes.hermes.add_session("sess-piscine", [
            {"id": 1, "role": "user", "content": ASKED},
            {"id": 2, "role": "assistant", "content": "", "tool_calls": [{"id": "c1"}]},
            {"id": 3, "role": "tool", "content": "Piscine Jean-Bouin : 7 h - 21 h."},
            {"id": 4, "role": "assistant", "content": "(empty)"},
            {"id": 5, "role": "user", "content": NUDGE},
            {"id": 6, "role": "assistant", "content": ANSWER},
        ], title="Piscine")
        share = "share0123456789abcdef"
        made = bridge.post("/v1/read-shares", headers=AUTH, json={
            "agent": "wellness", "session": "sess-piscine", "title": "Piscine", "from": "Alex", "share": share,
            "writer": "writer-token-0123456789", "guichet": guichet.url, "ends": time.time() + 30 * 86400})
        assert made.status_code == 200, made.text
        assert set(guichet.items) == {"meta", "m-1", "m-6"}, sorted(guichet.items)
        link = bridge.post(f"/v1/read-shares/{share}/invites", headers=AUTH, json={"name": "Léa"}).json()
        lea = Phone(link["link"])
        guichet.redeem(lea.invite, lea.public, lea.proof(), "1")
        assert bridge.post(f"/v1/read-shares/{share}/sync", headers=AUTH).status_code == 200
        key = lea.unwrap({v["viewer"]: v for v in guichet.viewers}["1"]["wrapped"], share, 1)
        said = [open_item(key, guichet.items[i]["data"]) for i in ("m-1", "m-6")]
        assert [(s["role"], s["text"]) for s in said] == [("user", ASKED), ("assistant", ANSWER)]
    finally:
        guichet.stop()
