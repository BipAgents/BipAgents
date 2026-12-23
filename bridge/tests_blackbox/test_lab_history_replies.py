"""What the apps of 1.3.2 send and show, on a conversation longer than the window: an answer to a message, a reaction,
the 👀. `history_cursor` stays while nothing older changed, during the turn and once it ends, for every phone, and
changes with a sign or a line put on what was already there."""
import json
import os
import sqlite3
import threading
from contextlib import closing
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_cache_causes import fill
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, get, journal, pilot

OLD = "m_msg_%032x" % 3
LONG = "Trois trains le matin.\n\n<!--bip:say Il y a trois trains, le premier à huit heures.-->"


class Phones:
    """Two phones on the same conversation. The iPhone reads at each step, the Android only when it is asked to."""

    def __init__(self, bridges):
        self.asked, self.go, self.answers = threading.Event(), threading.Event(), []
        self.go.set()
        self.fake = MockOpenAI(self.model).start()
        self.b = pilot(bridges, self.fake)
        self.thread = get(self.b, "/v1/threads/main")["id"]
        self.root = f"/v1/threads/{self.thread}"
        self.say("Quand se voir ?", "history-first")
        self.profile = Path(self.b.config["hermes"]["home"]) / "profiles" / AGENT / "state.db"
        fill(self.profile, 82)
        self.android = self.last = get(self.b, self.root + "/changes")
        assert self.last["more_before"] and len(self.last["order"]) == 80
        self.before()

    def model(self, body):
        if not body.get("stream"):
            return {"content": ANSWER}
        self.asked.set()
        assert self.go.wait(25)
        return self.answers.pop(0) if self.answers else {"content": ANSWER}

    def before(self):
        """The older page, as a phone that scrolled up holds it."""
        return get(self.b, self.root + "/timeline", before=self.last["first"], limit=80, reply_react=1)["items"]

    def send(self, text, client, **extra):
        r = self.b.post(self.root + "/messages", headers=AUTH,
                        json=dict(agent=AGENT, client_id=client, text=text, reply_react=1, **extra))
        assert r.status_code == 200, r.text
        return r.json()

    def settled(self, client):
        with closing(self.b.db()) as db:
            row = db.execute("SELECT 1 FROM lab_dispatch WHERE client_id=? AND phase='started'", (client,)).fetchone()
        pending = get(self.b, self.root + "/timeline")["pending"]
        return row and pending["run"] is None and not pending["queue"]["items"] and all(
            n["push"] != "pending" for n in journal(self.b))

    def say(self, text, client, **extra):
        self.send(text, client, **extra)
        assert wait_until(lambda: self.settled(client), timeout=20), self.b.log_tail(12)

    def read(self, since=None):
        old = since or self.last
        new = get(self.b, self.root + "/changes", since=old["sync_cursor"], compact=1)
        assert not new["reset"]
        if since is None and not new.get("unchanged"):
            self.last = new
        return new

    def same(self, *views):
        return {v["history_cursor"] for v in views} == {self.android["history_cursor"]}

    def react(self, target, emoji):
        r = self.b.post(self.root + "/reactions", headers=AUTH, json=dict(agent=AGENT, id=target, emoji=emoji))
        assert r.status_code == 200, r.text

    def close(self):
        self.go.set()
        self.fake.stop()


@pytest.fixture
def phones(bridges):
    p = Phones(bridges)
    try:
        yield p
    finally:
        p.close()


def respond(**args):
    return {"tool_calls": [{"index": 0, "id": "tc_end", "type": "function",
                            "function": {"name": "respond", "arguments": json.dumps(args)}}]}


@pytest.mark.parametrize("extra", [{}, {"kinds": ["voice"]}, {"reply_to": OLD}], ids=["words", "voice", "answer"])
def test_a_message_of_a_phone_leaves_the_history_alone(phones, extra):
    phones.go.clear()
    phones.asked.clear()
    phones.answers = [{"content": LONG}]
    phones.send("Et le premier ?", "history-second", **extra)
    assert phones.asked.wait(15)
    during = phones.read()
    assert during["pending"]["run"] and during["items"][-1]["text"] == "Et le premier ?"
    phones.go.set()
    assert wait_until(lambda: phones.settled("history-second"), timeout=20)
    after = phones.read()
    assert after["items"][-1]["text"] == "Trois trains le matin." and after["items"][-1]["spoken"]
    # any number of turns between two reads
    phones.say("Merci", "history-third")
    phones.say("À jeudi", "history-fourth")
    late = phones.read(since=phones.android)
    if "reply_to" in extra:
        assert next(i for i in late["items"] if i.get("client_id") == "history-second")["reply_to"]["id"] == OLD
        older = {i["id"]: i for i in phones.before()}
        assert "reactions" not in older[OLD] and "reply_to" not in older[OLD]
    assert phones.same(during, after, late, phones.read())


def test_a_reaction_of_the_person_on_an_old_message_changes_the_history(phones):
    phones.say("Merci", "history-second")
    now = phones.read()
    assert phones.same(now) and OLD not in now["order"]
    for emoji in ("❤️", None):
        phones.react(OLD, emoji)
        signed = phones.read()
        assert signed["history_cursor"] != now["history_cursor"]
        old = next(i for i in phones.before() if i["id"] == OLD)
        assert [s["emoji"] for s in old.get("reactions", [])] == ([emoji] if emoji else [])
        now = signed
    # during a turn: neither its end nor the next one hides it
    phones.go.clear()
    phones.asked.clear()
    phones.send("Et le premier ?", "history-third")
    assert phones.asked.wait(15)
    assert phones.read()["history_cursor"] == now["history_cursor"]
    phones.react(OLD, "👍")
    phones.go.set()
    assert wait_until(lambda: phones.settled("history-third"), timeout=20)
    end = phones.read()
    assert end["history_cursor"] != now["history_cursor"]
    assert phones.read(since=phones.android)["history_cursor"] == end["history_cursor"]


def test_a_reaction_of_the_agent_on_a_message_already_shown_changes_the_history(phones):
    phones.go.clear()
    phones.asked.clear()
    phones.answers = [respond(emoji="❤️")]
    phones.send("Merci pour tout", "history-second")
    assert phones.asked.wait(15)
    shown = phones.read()
    assert phones.same(shown) and "reactions" not in shown["items"][-1]
    phones.go.set()
    assert wait_until(lambda: phones.settled("history-second"), timeout=20)
    signed = phones.read()
    row = next(i for i in signed["items"] if i["id"] == shown["items"][-1]["id"])
    assert row["reactions"][0]["author"] == "agent:" + AGENT and row["reactions"][0]["emoji"] == "❤️"
    assert signed["history_cursor"] != shown["history_cursor"]
    assert phones.read(since=phones.android)["history_cursor"] == signed["history_cursor"]


def test_the_eyes_on_a_message_sent_while_it_works_leave_the_history_alone(phones):
    phones.go.clear()
    phones.asked.clear()
    phones.send("Quel train ?", "history-second")
    assert phones.asked.wait(15)
    phones.send("Avant midi", "history-added")
    during = phones.read()
    added = during["items"][-1]
    assert added["text"] == "Avant midi" and added["reactions"][0]["emoji"] == "👀"
    # the turn takes it: its row, still under the 👀
    phones.asked.clear()
    phones.answers = [{"content": "Je regarde."}]
    phones.go.set()
    assert wait_until(lambda: phones.settled("history-added"), timeout=20)
    end = phones.read()
    assert added["id"] in end["removed"]
    row = next(i for i in end["items"] if i.get("client_id") == "history-added")
    assert row["id"] in end["order"] and "reactions" not in row
    assert phones.same(during, end, phones.read(since=phones.android))


def test_what_was_only_seen_on_its_way_is_never_kept_as_history(phones):
    phones.go.clear()
    phones.asked.clear()
    phones.send("Quel train ?", "history-second")
    assert phones.asked.wait(15)
    phones.send("Avant midi", "history-added")
    provisional = phones.read()
    phones.go.set()
    assert wait_until(lambda: phones.settled("history-added"), timeout=20)
    with closing(sqlite3.connect(phones.profile)) as db:
        n, = db.execute("SELECT MAX(id) FROM messages").fetchone()
    fill_after(phones.profile, n, 90)
    late = get(phones.b, phones.root + "/changes", since=provisional["sync_cursor"], compact=1)
    assert len(late["order"]) == 80 and (late["reset"] or late["history_cursor"] != provisional["history_cursor"])


def test_a_report_placed_among_the_old_messages_changes_the_history(phones):
    phones.say("Merci", "history-second")
    now = phones.read()
    with closing(sqlite3.connect(phones.profile)) as db, db:
        n, = db.execute("SELECT MAX(id)+1 FROM messages").fetchone()
        db.execute("INSERT INTO messages(id,display_order,session_id,role,content,timestamp,message_uid)"
                   " SELECT ?,2,session_id,'assistant','Rapport de la nuit',timestamp,? FROM messages WHERE id=2",
                   (n, f"msg_{n:032x}"))
    phones.say("À jeudi", "history-third")
    end = phones.read()
    assert end["history_cursor"] != now["history_cursor"]
    assert "Rapport de la nuit" in [i["text"] for i in phones.before()]


@pytest.mark.skipif(not os.getenv("BB_PREVIOUS_BRIDGE"), reason="requires the previous bridge binary")
def test_a_place_updated_then_put_back_keeps_the_guarantee(bridges, monkeypatch):
    current = os.environ["BRIDGE_CMD"].split()
    previous = [os.environ["BB_PREVIOUS_BRIDGE"], "serve"]
    monkeypatch.setenv("BRIDGE_CMD", " ".join(previous))
    p = Phones(bridges)

    def edited(words):
        with closing(sqlite3.connect(p.profile)) as db, db:
            db.execute("UPDATE messages SET content=? WHERE id=1", (words,))
        old, new = p.last, p.read()
        assert new["history_cursor"] != old["history_cursor"]

    try:
        for n, command in enumerate([current, previous, current]):
            p.b.stop()
            p.b.command = command
            p.b.start()
            p.say("On y va ?", f"warm-up-{n}")  # the engine opens the profile: the clock takes this version's rule
            p.android = p.last = get(p.b, p.root + "/changes")
            p.say("Merci", f"history-{n}", kinds=["voice"])
            now = p.read()
            assert command is previous or p.same(now)
            edited(f"Autre heure {n}")
    finally:
        p.close()


def fill_after(profile, last, count):
    with closing(sqlite3.connect(profile)) as db, db:
        db.executemany("INSERT INTO messages(id,display_order,session_id,role,content,timestamp,message_uid)"
                       " SELECT ?,(SELECT MAX(COALESCE(display_order,id))+1 FROM messages),session_id,?,?,timestamp+?,?"
                       " FROM messages WHERE id=?",
                       ((n, "user" if n % 2 else "assistant", f"Line {n}", (n - last) / 1000, f"msg_{n:032x}", last)
                        for n in range(last + 1, last + count + 1)))
