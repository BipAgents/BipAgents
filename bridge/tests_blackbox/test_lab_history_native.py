"""A real private HTTP send while a previously paged answer is off screen."""
import hashlib
import sqlite3
import threading
from contextlib import closing
from pathlib import Path

import pytest

from bbkit.servers import wait_until
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, get, journal, pilot, send


def trace_writes(db, tables):
    # Installed before either checkpoint. These fixture-only observers log
    # operations, never message text, and see writes on other connections.
    db.execute("CREATE TABLE probe_writes(op TEXT)")
    for table in tables:
        for event in ("INSERT", "UPDATE", "DELETE"):
            db.execute(f"CREATE TRIGGER probe_{table}_{event} AFTER {event} ON {table} "
                       f"BEGIN INSERT INTO probe_writes VALUES('{table}.{event}'); END")


def trace_dispatch(db):
    db.execute("CREATE TABLE probe_dispatch(phase, uid, run, target, session, generation)")
    for event, ref in [("INSERT", "NEW"), ("UPDATE", "NEW"), ("DELETE", "OLD")]:
        db.execute(f"""CREATE TRIGGER probe_phase_{event} AFTER {event} ON lab_dispatch BEGIN
            INSERT INTO probe_dispatch VALUES({ref}.phase, {ref}.message_uid,
                (SELECT run_id FROM lab_requests WHERE agent={ref}.agent AND client_id={ref}.client_id),
                {ref}.target_run, {ref}.session_id, {ref}.generation);
            END""")
    db.execute("""CREATE TRIGGER probe_credit AFTER UPDATE ON lab_agent_clock BEGIN
        INSERT INTO probe_writes VALUES(printf('clock %s tick=%d writes=%d run=%s',
            NEW.agent,NEW.tick,NEW.turn_writes,NEW.turn_run));
        END""")


@pytest.mark.parametrize("edit", [False, True], ids=["append", "concurrent-old-edit"])
def test_private_text_turn_on_paged_thread(bridges, edit):
    entered, release = threading.Event(), threading.Event()
    calls = []
    question, answer = "Quelle salle pour jeudi ?", "Ce sera la salle trois."

    def model(body):
        if body.get("stream"):
            calls.append(body)
            if len(calls) == 2:
                entered.set()
                assert release.wait(25)
                return {"content": answer}
        return {"content": ANSWER}

    fake = MockOpenAI(model).start()
    try:
        b = pilot(bridges, fake)
        thread = get(b, "/v1/threads/main")["id"]
        root = f"/v1/threads/{thread}"
        changes, timeline = root + "/changes", root + "/timeline"
        first = send(b, thread, "initial-history", "Quand se voir ?", agent=AGENT)
        assert first.status_code == 200, first.text
        sid = first.json()["tip"]

        def finished(run, min_version=0):
            with closing(b.db()) as db:
                settled = db.execute(
                    "SELECT 1 FROM notifications n JOIN threads t ON t.id=n.thread_id "
                    "WHERE n.ref_id=? AND n.push<>'pending' AND t.id=? AND t.version>=?",
                    (run, thread, min_version)).fetchone()
            return settled and get(b, timeline)["pending"]["run"] is None

        assert wait_until(lambda: finished(first.json()["run_id"]), timeout=15)
        assert len(journal(b)) == 1
        profile = Path(b.config["hermes"]["home"]) / "profiles" / AGENT / "state.db"
        with closing(sqlite3.connect(profile)) as db, db:
            t0, = db.execute("SELECT MAX(timestamp) FROM messages WHERE session_id=?", (sid,)).fetchone()
            db.executemany(
                "INSERT INTO messages(id,display_order,session_id,role,content,timestamp,message_uid)"
                " VALUES(?,?,?,?,?,?,?)",
                ((n, n, sid, "user" if n % 2 else "assistant", f"Message {n}",
                  t0 + n / 100000, f"msg_{n:032x}") for n in range(3, 83)),
            )
            db.execute("UPDATE sessions SET message_count=82 WHERE id=?", (sid,))
            trace_writes(db, ["messages", "sessions"])
        with closing(b.db()) as db, db:
            trace_writes(db, ["lab_requests", "thread_sends", "thread_files", "threads", "thread_segments",
                              "notifications", "turn_times", "thread_instant", "outbox", "lab_deletions", "lab_dispatch"])
            trace_dispatch(db)

        def clocks():
            with closing(sqlite3.connect(profile)) as db, closing(b.db()) as store:
                for source in (db, store):
                    print("writes", [op for op, in source.execute("SELECT op FROM probe_writes ORDER BY rowid")])
                print("phase uid run target session generation",
                      store.execute("SELECT * FROM probe_dispatch ORDER BY rowid").fetchall(), flush=True)
                return (db.execute("SELECT * FROM lab_clock").fetchone(),
                        store.execute("SELECT * FROM lab_agent_clock WHERE agent="
                                      "(SELECT agent FROM threads WHERE id=?)", (thread,)).fetchone())

        initial = get(b, changes)
        assert initial["more_before"] and len(initial["order"]) == 80
        assert initial["items"][0]["text"] == "Message 3"
        boundary = initial["first"]

        def older():
            page = get(b, timeline, before=boundary, limit=2)
            assert not page["reset"] and page["joins"] == boundary
            return page["items"]

        cached = older()
        assert [i["text"] for i in cached] == ["Quand se voir ?", ANSWER]
        assert get(b, changes, since=initial["sync_cursor"], compact=1)["unchanged"]
        print("before", clocks())
        sent = send(b, thread, "native-history", question, agent=AGENT)
        assert sent.status_code == 200, sent.text
        run = sent.json()["run_id"]
        assert sent.json()["state"] == "started" and sent.json()["tip"] == sid
        assert entered.wait(15) and question in str(calls[-1]["messages"][-1])
        with closing(sqlite3.connect(profile)) as db, db:
            assert db.execute("SELECT count(*) FROM messages WHERE session_id=?", (sid,)).fetchone() == (83,)
            if edit:
                assert db.execute("UPDATE messages SET content='Horaire corrigé' WHERE message_uid=? AND session_id=?",
                                  (cached[1]["id"].removeprefix("m_"), sid)).rowcount == 1
        release.set()
        assert wait_until(lambda: finished(run, initial["thread"]["version"] + 2), timeout=15)
        assert len(calls) == 2 and len(journal(b)) == 2
        print("after", clocks())
        uid = sent.json()["message_id"].removeprefix("m_")
        with closing(b.db()) as db:
            assert db.execute("SELECT * FROM probe_dispatch ORDER BY rowid").fetchall() == [
                ("accepted", uid, None, None, sid, 0),
                ("reserved", uid, run, None, sid, 0),
                ("started", uid, run, None, sid, 0),
            ]
            assert db.execute("SELECT turn_start+turn_writes=tick, turn_user, turn_run, turn_bumps "
                              "FROM lab_agent_clock WHERE agent=?", (AGENT,)).fetchone() == (
                                  1, sent.json()["message_id"], run, 2)
        delta = get(b, changes, since=initial["sync_cursor"], compact=1)
        assert not delta["reset"] and not delta.get("unchanged") and not delta["read_only"]
        assert delta["sync_cursor"] != initial["sync_cursor"] and delta["version"] > initial["version"]
        assert delta["removed"] == sorted(initial["order"][:2]) and delta["deleted"] == []
        person, reply = delta["items"]
        assert (person["role"], person["text"], person["client_id"]) == ("person", question, "native-history")
        assert (reply["role"], reply["text"]) == ("agent", answer)
        assert delta["order"] == initial["order"][2:] + [person["id"], reply["id"]]
        assert get(b, timeline, limit=80)["items"] == initial["items"][2:] + [person, reply]
        page = older()
        assert page[0] == cached[0] and page[1]["id"] == cached[1]["id"]
        assert page[1]["text"] == ("Horaire corrigé" if edit else ANSWER)
        assert (page == cached) == (not edit)
        hot = get(b, changes, since=delta["sync_cursor"], compact=1)
        assert hot["unchanged"] and hot["sync_cursor"] == delta["sync_cursor"]
        assert hot["history_cursor"] == delta["history_cursor"] == get(b, changes)["history_cursor"]
        assert hot["history_cursor"] != hashlib.sha256(f"history:{hot['sync_cursor']}".encode()).hexdigest()
        assert (hot["history_cursor"] == initial["history_cursor"]) == (page == cached)
    finally:
        release.set()
        fake.stop()
