"""08/12 (Alex, « Admin Kerfy »): to a context-less « C'est fait pour Yonos Cloud. » the agent made up a client,
« Nicolas Monnier (Monnier Trading) : accord de principe sur 2 500 € … LinkedIn Ads », and filed it in the Carnet. A
Carnet write whose names and amounts are neither in the person's words nor in a tool's result of the conversation is
refused, with a note telling the agent to ask (bridge-rs/src/notebook/grounded.rs); what the person said, or what a
mail said, is filed as before. Managed install: the conversation read from Hermes' state.db. Scripted, no model."""
import sqlite3
import threading

from bbkit.common import AUTH, sse
from bbkit.mcp import call as mcp_call, give_token, text_of
from conftest import managed_install, profile

TOKEN = "agent-token-for-coach-0123456789abcd"
SCHEMA = """
    CREATE TABLE sessions (id TEXT PRIMARY KEY, source TEXT NOT NULL, parent_session_id TEXT, model_config TEXT,
        started_at REAL NOT NULL, ended_at REAL, end_reason TEXT, title TEXT, hidden INTEGER NOT NULL DEFAULT 0);
    CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, role TEXT NOT NULL,
        content TEXT, tool_call_id TEXT, tool_calls TEXT, tool_name TEXT, timestamp REAL NOT NULL, reasoning TEXT,
        active INTEGER NOT NULL DEFAULT 1, compacted INTEGER NOT NULL DEFAULT 0, display_kind TEXT,
        display_order INTEGER, message_uid TEXT, _compressed_summary INTEGER NOT NULL DEFAULT 0);
"""
INVENTED = {"page": "Nicolas Monnier", "kind": "person", "section": "who",
            "facts": ["Monnier Trading : accord de principe sur 2 500 € de budget pour un chantier LinkedIn Ads",
                      "Demande un chiffrage par phase"]}


def store_rows(db, rows):
    for n, (role, content) in enumerate(rows):
        db.execute("INSERT INTO messages (session_id, role, content, timestamp, message_uid) VALUES ('s1',?,?,?,?)",
                   (role, content, 10 + n, f"u{n}"))
    db.commit()


def turn_going_on(bridges, fakes, rows):
    """A managed agent « coach » whose Bot Chat (s1) holds `rows`, a turn of it going on (held by the gate)."""
    bridge = bridges.new()
    home = managed_install(bridge, fakes, agents=("coach",))
    db = sqlite3.connect(profile(home, "coach") / "state.db")
    db.executescript(SCHEMA)
    db.execute("INSERT INTO sessions (id, source, started_at, title) VALUES ('s1', 'api_server', 1, 'Bot Chat')")
    store_rows(db, rows)
    bridge.start()
    give_token(bridge, "coach", TOKEN)
    gate = threading.Event()
    fakes.hermes.runs["r1"] = [sse("run.started", run_id="r1"), gate, sse("run.completed", run_id="r1", output="Ok.")]
    thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "coach"}).json()["id"]
    sent = bridge.post(f"/v1/threads/{thread}/messages", headers=AUTH,
                       json={"agent": "coach", "client_id": "C0FFEE00-0000-4000-8000-000000000001", "text": rows[-1][1]})
    assert sent.status_code == 200 and sent.json()["state"] == "started", sent.text
    return bridge, db, gate


def test_an_invented_client_is_never_filed(bridges, fakes):
    bridge, db, gate = turn_going_on(bridges, fakes, [("user", "C'est fait pour Yonos Cloud.")])
    try:
        refused = mcp_call(bridge, "notebook_write", INVENTED, token=TOKEN, session="s1")
        said = text_of(refused)
        assert refused["isError"] is False and said.startswith("Not saved, nothing in this conversation says it:"), said
        assert "« Nicolas »" in said and "« LinkedIn »" in said and "ask them one short question" in said, said
        pages = bridge.get("/v1/notebook/pages", headers=AUTH, params={"kind": "person"})
        assert "Monnier" not in pages.text, pages.text
        # asked again after its refusal (stored as the tool's answer): still refused
        store_rows(db, [("tool", said)])
        again = text_of(mcp_call(bridge, "notebook_write", INVENTED, token=TOKEN, session="s1"))
        assert again.startswith("Not saved"), again
        # a task or a record made of it: refused the same
        task = mcp_call(bridge, "notebook_task", {"action": "add", "title": "Envoyer le chiffrage à Nicolas Monnier"},
                        token=TOKEN, session="s1")
        assert text_of(task).startswith("Not saved"), text_of(task)
        # what the person then says is filed
        store_rows(db, [("assistant", "De quoi parles-tu ?"),
                        ("user", "IONOS Cloud : j'ai créé le compte de Kerfy Studio, le serveur coûte 15 € par mois.")])
        kept = mcp_call(bridge, "notebook_write", {"page": "Kerfy Studio", "kind": "subject", "section": "status",
                                                   "facts": ["IONOS Cloud : compte créé, serveur à 15 € par mois"]},
                        token=TOKEN, session="s1")
        assert text_of(kept).startswith("Saved: Kerfy Studio"), text_of(kept)
    finally:
        gate.set()


def test_what_a_mail_said_is_filed(bridges, fakes):
    bridge, _, gate = turn_going_on(bridges, fakes, [
        ("user", "Note dans mon Carnet ce que dit le dernier mail."),
        ("assistant", ""),
        ("tool", "From: Nicolas Monnier <n.monnier@example.org>\nSubject: Devis\n\nBonjour, Monnier Trading donne son "
                 "accord de principe pour 2 500 € de budget LinkedIn Ads. Pouvez-vous chiffrer chaque phase ?"),
    ])
    try:
        kept = mcp_call(bridge, "notebook_write", INVENTED, token=TOKEN, session="s1")
        assert kept["isError"] is False and text_of(kept).startswith("Saved: Nicolas Monnier"), text_of(kept)
    finally:
        gate.set()
