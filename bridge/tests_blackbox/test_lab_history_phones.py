"""What a phone holds, joined as ConversationChanges.kt / .swift do, against the conversation itself (review of 23/12):
several phones, any order of actions, a clock gone back, a place put back on the version before."""
import json
import os
import random
import sqlite3
import time
from contextlib import closing
from datetime import datetime, timezone

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_history_replies import LONG, OLD, Phones, fill_after, respond
from test_lab_pilot import AGENT, get


class App:
    """One phone: older pages, then the window of /changes, joined on `history_cursor`."""

    def __init__(self, p, name):
        self.p, self.name, self.held, self.view, self.kept = p, name, [], None, 0

    def truth(self):
        return self.pages()

    def pages(self, before=None):
        out = []
        while True:
            page = get(self.p.b, self.p.root + "/timeline", limit=500, reply_react=1, **({"before": before} if before else {}))
            out = page["items"] + out
            if not page["more_before"]:
                return out
            before = page["first"]

    def read(self):
        old = self.view
        args = dict(since=old["sync_cursor"], compact=1) if old else {}
        new = get(self.p.b, self.p.root + "/changes", **args)
        if new.get("unchanged"):
            return "unchanged"
        order = new["order"]
        rows = {}
        if not new["reset"]:
            rows = {i["id"]: i for i in self.held[-len(old["order"]):]} if old["order"] else {}
            for k in new["removed"] + [d["id"] for d in new["deleted"]]:
                rows.pop(k, None)
        rows.update({i["id"]: i for i in new["items"]})
        assert set(rows) == set(order), "the app would refuse this page"
        window = [rows[k] for k in order]
        same = old and not new["reset"] and new["history_cursor"] == old["history_cursor"]
        if same:
            gone, prefix = {d["id"] for d in new["deleted"]}, []
            for i in self.held:
                if i["id"] in gone:
                    continue
                if i["id"] in order:
                    break
                prefix.append(i)
            self.held, self.kept = prefix + window, self.kept + 1
        else:
            before = self.pages(new["first"]) if new["more_before"] else []
            self.held = before + window
        self.view = new
        return "kept" if same else "read again"

    def wrong(self):
        """What it shows that the conversation no longer says (ids), or misses."""
        true = self.truth()
        a, b = {i["id"]: i for i in self.held}, {i["id"]: i for i in true}
        strip = lambda i: {k: v for k, v in i.items() if k not in ("new_day",)}
        return dict(extra=[k for k in a if k not in b], missing=[k for k in b if k not in a],
                    differs=[(k, {f: (a[k].get(f), b[k].get(f)) for f in set(a[k]) | set(b[k]) if a[k].get(f) != b[k].get(f)})
                             for k in a if k in b and strip(a[k]) != strip(b[k])],
                    order=[i["id"] for i in self.held if i["id"] in b] != [i["id"] for i in true if i["id"] in a])

    def right(self):
        w = self.wrong()
        return not (w["extra"] or w["missing"] or w["differs"] or w["order"]), {k: (v if not isinstance(v, list) else (len(v), v[:3])) for k, v in w.items()}


@pytest.fixture
def phones(bridges):
    p = Phones(bridges)
    try:
        yield p
    finally:
        p.close()


def test_gap_two_phones_many_turns(phones):
    """The Android reads; 50 text messages go by (the iPhone read twice only); the Android comes back."""
    a, i = App(phones, "android"), App(phones, "iphone")
    a.read(); i.read()
    for n in range(50):
        phones.say(f"Message {n}", f"gap-client-{n:04d}")
        if n in (24, 49):
            print("iphone", n, i.read(), i.right())
    print("android", a.read(), "reset", a.view["reset"])
    ok, why = a.right()
    assert ok, why


def test_a_turn_of_many_calls_ends(phones):
    a = App(phones, "a")
    a.read()
    phones.asked.clear()
    calls = [{"index": n, "id": f"tc_{n}", "type": "function",
              "function": {"name": "read_file", "arguments": json.dumps({"path": f"/workspace/{n}.txt"})}} for n in range(100)]
    phones.answers = [{"tool_calls": calls}, {"content": "Voilà."}]
    phones.go.clear()
    phones.send("Lis tout", "many-calls")
    assert phones.asked.wait(15)
    phones.asked.clear()
    phones.go.set()          # the calls go out
    time.sleep(.05)
    phones.go.clear()        # and the answer after them waits
    assert wait_until(lambda: phones.asked.is_set(), timeout=20)
    assert wait_until(lambda: len([i for i in a.truth() if i["kind"] == "tool"]) >= 100, timeout=20), len(a.truth())
    time.sleep(.5)
    print("during", a.read(), a.read(), a.right())
    print("again", a.read())
    phones.go.set()
    assert wait_until(lambda: phones.settled("many-calls"), timeout=30)
    print("after", a.read(), len(a.held))
    ok, why = a.right()
    assert ok, why


def test_a_clock_that_goes_back(phones):
    """A report among old messages, all written while the clock was a day ahead."""
    with closing(sqlite3.connect(phones.profile)) as db, db:
        db.execute("UPDATE messages SET timestamp=timestamp+86400")
        t, = db.execute("SELECT timestamp FROM messages WHERE id=2").fetchone()
    with closing(phones.b.db()) as db, db:
        db.execute("INSERT INTO outbox(id,agent,title,text,created_at) VALUES('o1',?,'Point','Rapport',?)",
                   (AGENT, datetime.fromtimestamp(t + .0005, timezone.utc).isoformat().replace("+00:00", "Z")))
    a = App(phones, "a")
    a.read()
    assert "o_o1" in [i["id"] for i in a.held[:3]], [i["id"] for i in a.held][:5]
    phones.say("Merci", "clock-back-1")
    print("after", a.read())
    ok, why = a.right()
    assert ok, why


@pytest.mark.skipif(not os.getenv("BB_PREVIOUS_BRIDGE"), reason="previous bridge")
def test_a_new_place_put_back(phones):
    """Made by this version, then 1.3.1 started on it, then this version."""
    b, current = phones.b, phones.b.command
    for command in ([os.environ["BB_PREVIOUS_BRIDGE"], "serve"], current):
        b.stop(); b.command = command; b.start()
        r = b.get(phones.root + "/changes", headers=AUTH, params={"agent": AGENT})
        s = b.post(phones.root + "/messages", headers=AUTH, json=dict(agent=AGENT, client_id=f"back-{time.time_ns()}", text="On y va ?"))
        print(command[0][-40:], r.status_code, r.text[:200], s.status_code, s.text[:200])
        if r.status_code != 200 or s.status_code != 200:
            print(b.log_tail(15))
        assert (r.status_code, s.status_code) == (200, 200)
        time.sleep(2)


def engine_rows(p, rows):
    """As StateDb::insert_message writes them."""
    with closing(sqlite3.connect(p.profile, timeout=20)) as db:
        for role, content in rows:
            with db:
                sid, order = db.execute("SELECT session_id,MAX(COALESCE(display_order,id))+1 FROM messages").fetchone()
                now = time.time()
                db.execute("INSERT INTO messages(session_id,role,content,timestamp,active,compacted,display_order,message_uid)"
                           " VALUES(?,?,?,?,1,0,?,?)", (sid, role, content, now, order, "msg_%032x" % random.getrandbits(120)))
                db.execute("UPDATE sessions SET message_count=message_count+1,last_activity_at=?,ended_at=?,"
                           "transcript_revision=transcript_revision+1 WHERE id=?", (now, now, sid))


@pytest.mark.parametrize("seed", range(int(os.getenv("SEEDS", "6"))))
def test_anything_in_any_order(bridges, seed):
    rnd = random.Random(seed)
    p = Phones(bridges)
    apps = [App(p, "a"), App(p, "b")]
    log, bad, n, made = [], [], 0, p.b.command
    WATCH = "<!--bip:watch\nYour watcher woke up.\n-->"
    try:
        for a in apps:
            a.read()

        def hold(words, client, **extra):
            p.go.clear(); p.asked.clear()
            p.send(words, client, **extra)
            assert p.asked.wait(20)

        def free(*clients):
            p.go.set()
            assert wait_until(lambda: all(p.settled(c) for c in clients), timeout=30), p.b.log_tail(12)

        def idle():
            p.go.set()
            assert wait_until(lambda: (lambda q: q["run"] is None and not q["queue"]["items"])(
                get(p.b, p.root + "/timeline")["pending"]), timeout=30)

        def look(tag):
            for a in apps:
                if rnd.random() < .5:
                    how = a.read()
                    ok, why = a.right()
                    log.append((tag, a.name, how))
                    if not ok:
                        bad.append((n, tag, a.name, how, why, [x[:1] + x[2:] for x in log[-6:]]))
                        a.view, a.held = None, []
                        a.read()

        for n in range(int(os.getenv("OPS", "60"))):
            c = f"any-{seed}-{n:04d}"
            some = lambda: rnd.choice([i for i in apps[0].truth() if i["kind"] == "message" and not i["id"].startswith(("s_", "i_"))])["id"]
            op = rnd.choice(["text"] * 5 + ["reply", "react", "agent", "tool", "steer", "steer2", "stop", "restart", "report", "watch",
                                            "silent", "code", "rescue", "many", "edit", "gone", "long", "compact", "oldapp", "unsent"] + ["version"] * bool(os.getenv("SWAP")))
            try:
                if op == "text":
                    p.answers = [{"content": rnd.choice([LONG, "Oui.", "Rien de nouveau."])}]
                    p.say(rnd.choice(["Merci", "Et demain ?"]), c)
                elif op == "reply":
                    p.say("Celui-là ?", c, reply_to=some())
                elif op == "react":
                    p.b.post(p.root + "/reactions", headers=AUTH, json=dict(agent=AGENT, id=some(), emoji=rnd.choice(["❤️", "👍", None])))
                elif op == "agent":
                    p.answers = [respond(emoji="❤️")]
                    p.say("Merci pour tout", c)
                elif op == "tool":
                    p.answers = [{"content": "Je regarde.", "tool_calls": [{"index": 0, "id": f"tc_{n % 3}", "type": "function", "function": {
                        "name": "read_file", "arguments": json.dumps({"path": f"/workspace/{n}.txt"})}}]}, {"content": "Voilà."}]
                    p.say("Lis", c)
                elif op in ("steer", "steer2"):
                    hold("Quel train ?", c); look(op + " during")
                    p.send("Avant midi", c + "-b")
                    if op == "steer2":
                        p.send("Ou le soir", c + "-c")
                    look(op + " added")
                    free(c); idle()
                elif op == "stop":
                    hold("Raconte", c); look("stop during")
                    p.b.post(p.root + "/stop", headers=AUTH, json=dict(agent=AGENT))
                    idle()
                elif op == "restart":
                    hold("Raconte", c)
                    if rnd.random() < .5:
                        p.send("Et après", c + "-b")
                    look("restart during")
                    p.b.stop(); p.go.set(); p.b.start(); idle(); time.sleep(1)
                elif op == "report":
                    old = rnd.choice(apps[0].truth())["at"]
                    with closing(p.b.db()) as db, db:
                        db.execute("INSERT INTO outbox(id,agent,title,text,created_at) VALUES(?,?,'Point','Rapport',?)", (c, AGENT, old))
                elif op == "watch":
                    engine_rows(p, [("user", WATCH), ("assistant", "Le train est à l'heure.")])
                elif op in ("silent", "code"):
                    engine_rows(p, [("user", WATCH), ("assistant", "Rien de nouveau.")]); look(op + " before")
                    engine_rows(p, [("assistant", "(SILENT)" if op == "silent" else "[SILENT]")])
                elif op == "rescue":
                    engine_rows(p, [("user", "[bipagents:loop_rescue] Je tournais en rond.\n\nDis-le.")]); look("rescue before")
                    engine_rows(p, [("assistant", rnd.choice(["Je n'y arrive pas.", "Operation interrupted: waiting."]))])
                elif op == "many":
                    engine_rows(p, [("user" if k % 2 == 0 else "assistant", f"Ligne {k}") for k in range(rnd.choice([20, 40, 60]))])
                elif op in ("edit", "gone"):
                    key = some()[2:]
                    with closing(sqlite3.connect(p.profile, timeout=20)) as db, db:
                        db.execute("UPDATE messages SET content='Corrigé' WHERE message_uid=?" if op == "edit" else
                                   "DELETE FROM messages WHERE message_uid=?", (key,))
                elif op == "long":
                    p.answers = [{"tool_calls": [{"index": k, "id": f"tl_{n}_{k}", "type": "function", "function": {
                        "name": "read_file", "arguments": json.dumps({"path": f"/workspace/{n}-{k}.txt"})}} for k in range(30)]}, {"content": "Voilà."}]
                    p.say("Lis tout", c)
                elif op == "oldapp":
                    hold("Quel train ?", c); look("oldapp during")
                    r = p.b.post(p.root + "/messages", headers=AUTH, json=dict(agent=AGENT, client_id=c + "-b", text="Avant midi"))
                    assert r.status_code == 200, r.text
                    time.sleep(.3); look("oldapp added")
                    free(c); idle()
                elif op == "unsent":
                    with closing(p.b.db()) as db, db:
                        db.execute("INSERT INTO thread_sends(agent,thread_id,client_id,text,created_at) VALUES(?,?,?,'Perdu',?)", (
                            AGENT, p.thread, c, datetime.fromtimestamp(time.time() - 60, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")))
                    look("unsent shown")
                    if rnd.random() < .5:
                        engine_rows(p, [("user" if k % 2 == 0 else "assistant", f"Suite {k}") for k in range(20)]); look("unsent later")
                    r = p.b.delete(p.root + f"/sends/{c}", headers=AUTH, params=dict(agent=AGENT))
                    assert r.status_code == 200, r.text
                elif op == "version":
                    p.b.stop()
                    p.b.command = [os.environ["BB_PREVIOUS_BRIDGE"], "serve"] if p.b.command == made else made
                    p.b.start(); time.sleep(.5)
                elif op == "compact":
                    with closing(sqlite3.connect(p.profile, timeout=20)) as db, db:
                        db.execute("UPDATE messages SET active=0,compacted=1 WHERE id<(SELECT MAX(id)-30 FROM messages)")
                log.append((op, "", ""))
            except AssertionError as e:
                log.append((op, "FAILED", str(e)[-300:]))
                print("op failed", n, op, str(e)[-400:])
                p.answers = []; idle()
            p.answers = []
            idle()
            look(op)
        kept = sum(a.kept for a in apps)
        print("seed", seed, "reads", len([x for x in log if x[1] in "ab" and x[1]]), "kept", kept, "bad", len(bad))
        by = {}
        for tag, name, how in log:
            if name in ("a", "b"):
                by.setdefault(tag, []).append(how)
        print("BY", {k: {h: v.count(h) for h in set(v)} for k, v in by.items()})
        for x in bad:
            print("BAD", x)
        assert not bad
    finally:
        p.close()
