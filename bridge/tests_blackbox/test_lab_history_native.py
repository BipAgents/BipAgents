"""A real private HTTP send while a previously paged answer is off screen."""
import hashlib
import json
import sqlite3
import threading
from contextlib import ExitStack, closing
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, _persistent_messages, get, journal, pilot, send, uploaded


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


def device(b, name):
    key = b.post("/v1/device-keys", headers=AUTH, json={"name": name})
    assert key.status_code == 200
    headers = {"Authorization": "Bearer " + key.json()["key"]}
    listed = b.get("/v1/device-keys", headers=headers).json()["devices"]
    assert [d["name"] for d in listed if d["me"]] == [name]
    return headers


def page_bytes(items):
    # Compare every item field, including layout and cursors. The envelope
    # itself also carries volatile pending and version fields.
    return json.dumps(items, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


@pytest.mark.parametrize("case", [
    "append", "concurrent-old-edit", "open", "open-edit", "open-undo",
    "open-delete", "open-file", "open-grant",
])
def test_private_text_turn_on_paged_thread(bridges, case):
    opened = case.startswith("open")
    edit = case in ("concurrent-old-edit", "open-edit")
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

    streams = ExitStack()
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

        if opened:
            a, other = device(b, "iPhone"), device(b, "Android")
            assert a != other
            # Start from an already read conversation. A real unread->read
            # update between samples must still invalidate the checkpoint.
            mark = dict(agent=AGENT, thread=thread, others=True)
            assert b.post("/v1/notifications/read", headers=a, json=mark).status_code == 200
            listeners = []
            for headers in (a, other):
                events = streams.enter_context(b.stream("GET", "/v1/threads/events", headers=headers,
                                                        params=dict(agent=AGENT, thread=thread), timeout=10))
                assert events.status_code == 200
                lines = events.iter_lines()
                assert next(lines) == ": threads"
                listeners.append(lines)
            if case == "open-file":
                file = uploaded(b, "meeting.txt", b"Thursday")

        def read(headers, path, **params):
            result = b.get(path, headers=headers, params={"agent": AGENT, **params})
            assert result.status_code == 200, result.text
            return result.json()

        def resume(headers, previous):
            return read(headers, changes, since=previous["sync_cursor"], compact=1)

        def prefix(headers, current):
            result = read(headers, timeline, before=current["first"], limit=80)
            assert not result["reset"] and result["joins"] == current["first"] and not result["more_before"]
            data = page_bytes(result["items"])
            print(case, "prefix", len(data), hashlib.sha256(data).hexdigest(),
                  "history", current["history_cursor"], flush=True)
            return data

        initial = read(a, changes) if opened else get(b, changes)
        if opened:
            stale = read(other, changes)
            assert stale == initial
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
        if opened:
            assert prefix(a, initial) == prefix(other, stale) == page_bytes(cached)
            sent = b.post(root + "/messages", headers=a,
                          json=dict(agent=AGENT, client_id="native-history", text=question))
        else:
            sent = send(b, thread, "native-history", question, agent=AGENT)
        assert sent.status_code == 200, sent.text
        run = sent.json()["run_id"]
        assert sent.json()["state"] == "started" and sent.json()["tip"] == sid
        assert entered.wait(15) and question in str(_persistent_messages(calls[-1]["messages"])[-1])
        with closing(sqlite3.connect(profile)) as db, db:
            assert db.execute("SELECT count(*) FROM messages WHERE session_id=?", (sid,)).fetchone() == (83,)
        if opened:
            for lines in listeners:
                data = (json.loads(line[6:]) for line in lines if line.startswith("data: "))
                hint = next(event for event in data if event.get("reason") == "sent")
                assert hint["thread"] == thread and hint["version"] == initial["thread"]["version"] + 1
                print("sent hint", hint["version"], "held changes version", initial["version"])
            mid = resume(a, initial)
            assert not mid["reset"] and not mid.get("unchanged")
            assert mid["pending"]["run"]["run_id"] == run
            assert mid["layout"]["open"] == sent.json()["message_id"]
            assert mid["order"] == initial["order"][1:] + [sent.json()["message_id"]]
            assert mid["removed"] == initial["order"][:1] and mid["deleted"] == []
            person, = mid["items"]
            assert person["id"] == sent.json()["message_id"] and person["client_id"] == "native-history"
            expected = page_bytes(cached + initial["items"][:1])
            assert prefix(a, mid) == expected
            marked = b.post("/v1/notifications/read", headers=a, json=mark)
            assert marked.status_code == 200 and marked.json()["read"] == []
            print("during", clocks())
            if case == "open-file":
                delivery = b.post(root + "/lab-delivery", headers=other, params=dict(
                    agent=AGENT, run=first.json()["run_id"], session=sid, path=file["path"]))
                assert delivery.status_code == 200 and delivery.json()["message_id"] == cached[1]["id"]
            elif case == "open-grant":
                device(b, "Tablet")
        with closing(sqlite3.connect(profile)) as db, db:
            if case == "open-delete":
                assert db.execute("DELETE FROM messages WHERE id=2 AND session_id=?", (sid,)).rowcount == 1
            if case == "open-undo":
                original, = db.execute("SELECT content FROM messages WHERE id=2 AND session_id=?", (sid,)).fetchone()
            if edit or case == "open-undo":
                assert db.execute("UPDATE messages SET content='Horaire corrigé' WHERE message_uid=? AND session_id=?",
                                  (cached[1]["id"].removeprefix("m_"), sid)).rowcount == 1
        if case == "open-undo":
            # A second commit, so the intermediate edit cannot disappear from the clock.
            with closing(sqlite3.connect(profile)) as db, db:
                assert db.execute("UPDATE messages SET content=? WHERE id=2 AND session_id=?", (original, sid)).rowcount == 1
        if opened:
            remote = resume(other, stale)
            assert remote["pending"]["run"]["run_id"] == run and remote["order"] == mid["order"]
            assert remote["reset"] == (case == "open-grant")
            changed = case in ("open-edit", "open-delete", "open-file")
            assert (prefix(other, remote) != expected) == changed
            again = resume(a, mid)
            assert again["sync_cursor"] == remote["sync_cursor"]
            assert again["history_cursor"] == remote["history_cursor"]
            assert not release.is_set() and len(calls) == 2
        release.set()
        bumps = 3 if case == "open-file" else 2
        assert wait_until(lambda: finished(run, initial["thread"]["version"] + bumps), timeout=15)
        assert len(calls) == 2 and len(journal(b)) == 2
        print("after", clocks())
        uid = sent.json()["message_id"].removeprefix("m_")
        with closing(b.db()) as db:
            if opened:
                assert db.execute("SELECT push,read_at IS NOT NULL FROM notifications WHERE ref_id=?",
                                  (run,)).fetchone() == ("skipped:on_screen", 1)
            assert db.execute("SELECT * FROM probe_dispatch ORDER BY rowid").fetchall() == [
                ("accepted", uid, None, None, sid, 0),
                ("reserved", uid, run, None, sid, 0),
                ("started", uid, run, None, sid, 0),
            ]
            assert db.execute("SELECT turn_start+turn_writes=tick, turn_user, turn_run, turn_bumps "
                              "FROM lab_agent_clock WHERE agent=?", (AGENT,)).fetchone() == (
                                  int(case != "open-file"), sent.json()["message_id"], run, 2)
        if opened:
            final = resume(other, remote)
            assert not final["reset"] and final["pending"]["run"] is None
            assert final["order"][:-1] == mid["order"][1:]
            assert final["items"][-1]["text"] == answer
            assert (prefix(other, final) != page_bytes(cached + initial["items"][:2])) == changed
            cold = resume(a, initial)
            assert cold["sync_cursor"] == final["sync_cursor"]
            assert cold["history_cursor"] == final["history_cursor"]
            assert cold["reset"] == (case == "open-grant")
            hot = resume(a, final)
            assert hot["unchanged"] and hot["history_cursor"] == final["history_cursor"]
            # Delay the regression assertions until both samples have been captured.
            assert (remote["history_cursor"] == mid["history_cursor"]) == (case == "open")
            assert (final["history_cursor"] == mid["history_cursor"]) == (case == "open")
            assert (final["history_cursor"] == initial["history_cursor"]) == (case == "open")
            assert mid["history_cursor"] == initial["history_cursor"]
            if case == "open":
                assert final["items"] == [cold["items"][-1]] and cold["items"][0] == person
            return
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
        streams.close()
        fake.stop()
