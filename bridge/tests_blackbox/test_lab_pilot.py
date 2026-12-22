"""Private, explicitly enabled lab only. No account data, no model service, no external action."""
from __future__ import annotations

import base64
import collections
import concurrent.futures
import http.server
import json
import os
from pathlib import Path
import socket
import threading
import time

import pytest

from bbkit.common import AUTH, BRIDGE_KEY
from bbkit.mcp import give_token
from bbkit.servers import wait_until
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _persistent_messages, _setup_rust_bridge
from test_threads_send import page, send

ANSWER = "La réunion est prévue le jeudi à 14 h."
AGENT = "vie"


def trace(name, data):
    if os.getenv("BIPAGENTS_LAB_CAPTURE"):
        raw = data if isinstance(data, bytes) else json.dumps(data, ensure_ascii=False, indent=2).encode()
        print(f"\nLAB_CAPTURE {name} {base64.b64encode(raw).decode()}", flush=True)


def pause(bridge, thread, stage, files):
    location = os.getenv("BIPAGENTS_LAB_PAUSE")
    if not location:
        return
    root = Path(location)
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    assert root.is_absolute() and not root.is_symlink() and root.stat().st_uid == os.getuid()
    path = root / ".connect.tmp"
    with path.open("x") as f:
        os.fchmod(f.fileno(), 0o600)
        json.dump(dict(url=bridge.url, token=BRIDGE_KEY, agent=AGENT, thread_id=thread, stage=stage, files=files), f)
    path.replace(root / "connect.json")
    print(f"\nLAB_DEVICE_STAGE {stage}", flush=True)
    assert wait_until(lambda: (root / f"go{stage}").exists(), timeout=600)


def pilot(bridges, model, lab=True):
    # Same fixture as the reference, with the demo profile expected by both app tests.
    b = _setup_rust_bridge(bridges, model.url)
    b.stop()
    agents = b.config["agents"]
    agents["Vie"] = agents.pop("Wellness")
    agents["Vie"]["display_name"] = "Vie"
    profiles = Path(b.config["hermes"]["home"]) / "profiles"
    (profiles / "wellness").rename(profiles / AGENT)
    give_token(b, AGENT)
    if lab:
        b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
    return b.start()


def get(b, path, **params):
    response = b.get(path, headers=AUTH, params={"agent": AGENT, **params})
    assert response.status_code == 200, (response.text, b.log_tail(10))
    return response.json()


def uploaded(b, name, content):
    up = b.post("/v1/files", headers=AUTH, data={"agent": AGENT}, files={"file": (name, content, "text/plain")})
    assert up.status_code == 200, up.text
    return dict(kind="document", name=name, mime="text/plain", path=up.json()["path"], size=len(content))


def post_and_drop(b, target, request, auth=AUTH):
    raw = json.dumps(request).encode()
    with socket.create_connection(("127.0.0.1", b.port), timeout=5) as conn:
        conn.sendall((f"POST {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n"
                      f"Authorization: {auth['Authorization']}\r\nContent-Type: application/json\r\n"
                      f"Content-Length: {len(raw)}\r\nConnection: close\r\n\r\n").encode() + raw)
        assert wait_until(lambda: accepted(b, request["client_id"]))
        # No response consumed. The first call is still held by the model.


def accepted(bridge, client):
    with bridge.db() as db:
        return db.execute("SELECT message_id FROM thread_sends WHERE client_id=?", (client,)).fetchone()


def test_two_devices(bridges):
    exercise(bridges, lab=True)


def test_same_requests_on_reference(bridges):
    exercise(bridges, lab=False)


def exercise(bridges, lab):
    seen = collections.Counter()
    release = threading.Event()
    entered = threading.Event()

    def model(body):
        if body.get("stream"):
            seen["model"] += 1
            if seen["model"] == 1:
                entered.set()
                assert release.wait(25)
        return {"content": ANSWER}

    fake = MockOpenAI(model).start()
    try:
        b = pilot(bridges, fake, lab)
        thread = get(b, "/v1/threads/main")["id"]
        root = f"/v1/threads/{thread}"
        endpoint = root + "/messages"
        changes = root + "/changes"
        timeline = root + "/timeline"
        assert b.get(changes, params={"agent": AGENT}).status_code in (401, 403, 404)
        initial = get(b, timeline)
        if lab:
            first = get(b, changes)
            assert first["reset"] and first["order"] == []
            trace("initial.json", first)
            trace("timeline.json", initial)
            pause(b, thread, 1, [])
        else:
            assert b.get(changes, headers=AUTH, params={"agent": AGENT}).status_code == 404
        request = dict(client_id="same-action-1", agent=AGENT, text="Peux-tu confirmer la réunion ?")
        post_and_drop(b, endpoint, request)
        assert entered.wait(10)
        again = b.post(endpoint, headers=AUTH, json=request)
        assert again.status_code == 200 and again.json()["state"] == "known", again.text
        release.set()

        def idle():
            return get(b, timeline)["pending"]["run"] is None

        assert wait_until(idle, timeout=15)
        assert seen == {"model": 1}, seen
        print("LAB_DUPLICATE", lab, dict(seen))
        conflict = b.post(endpoint, headers=AUTH, json=dict(request, text="Autre demande"))
        assert conflict.status_code == (409 if lab else 200), conflict.text
        assert seen["model"] == 1
        doc = uploaded(b, "notes.txt", b"confirmer")
        second = dict(request, client_id="same-action-2", attachments=[doc])
        sent = b.post(endpoint, headers=AUTH, json=second)
        assert sent.status_code == 200, sent.text
        assert wait_until(idle, timeout=15), b.log_tail()
        duplicate = dict(second, attachments=[uploaded(b, "notes.txt", b"confirmer")])
        assert b.post(endpoint, headers=AUTH, json=duplicate).json()["state"] == "known"
        changed = dict(second, attachments=[uploaded(b, "notes.txt", b"different")])
        assert b.post(endpoint, headers=AUTH, json=changed).status_code == (409 if lab else 200)
        assert seen == {"model": 2}
        view = get(b, timeline)
        replies = [i for i in view["items"] if i.get("role") == "agent"]
        assert [i["text"] for i in replies] == [ANSWER, ANSWER], view
        assert len({i["id"] for i in replies}) == 2
        assert [i.get("client_id") for i in view["items"] if i.get("role") == "person"] == ["same-action-1", "same-action-2"]
        assert wait_until(lambda: len(journal(b)) == 2), journal(b)
        notifications = [b.get("/v1/notifications/" + note["id"], headers=AUTH).json() for note in journal(b)]
        expected = {note["m"]: note["ref"] for note in notifications}
        assert set(expected) == {i["id"] for i in replies}, notifications
        if not lab:
            b.restart()
            assert [i["id"] for i in get(b, timeline)["items"]] == [i["id"] for i in view["items"]]
            assert b.post(endpoint, headers=AUTH, json=request).json()["state"] == "known"
            return
        trace("notifications.json", notifications)
        checkpoint = get(b, changes, since=first["sync_cursor"])
        assert not checkpoint["reset"] and checkpoint["order"] == [i["id"] for i in view["items"]]
        trace("before-files.json", checkpoint)
        files = []
        for n in (1, 0):
            reply = replies[n]
            content = f"Document {n + 1} — réunion du jeudi"
            doc = uploaded(b, f"plan-{n+1}.txt", content.encode())
            params = dict(agent=AGENT, run=expected[reply["id"]], session=sent.json()["tip"], path=doc["path"])
            for _ in range(2):
                result = b.post(root + "/lab-delivery", headers=AUTH, params=params)
                assert result.status_code == 200 and result.json()["message_id"] == reply["id"], result.text
            files.append(dict(message_id=reply["id"], name=Path(doc["path"]).name, path=doc["path"], content=content))
        recovered = get(b, changes, since=checkpoint["sync_cursor"])
        assert [i["id"] for i in recovered["items"]] == [i["id"] for i in replies], recovered
        assert recovered["history_cursor"] != checkpoint["history_cursor"]
        assert recovered["order"] == checkpoint["order"] and not recovered["removed"]
        trace("lost-event.json", recovered)
        assert get(b, changes, since=recovered["sync_cursor"])["items"] == []
        pause(b, thread, 2, files)
        b.restart()
        after = get(b, changes, since=checkpoint["sync_cursor"])
        assert not after["reset"] and after["items"] == recovered["items"], after
        trace("restart.json", after)
        assert get(b, changes, since="foreign-or-expired")["reset"]
        for n, file in enumerate(files):
            around = get(b, timeline, around=file["message_id"])
            row = next(i for i in around["items"] if i["id"] == file["message_id"])
            assert len(row["attachments"]) == 1 and row["attachments"][0]["path"] == file["path"]
            data = b.get(root + "/attachments/" + row["attachments"][0]["id"],
                         headers=AUTH, params={"agent": AGENT}, follow_redirects=True)
            assert data.status_code == 200 and data.content == file["content"].encode(), (data.status_code, data.content)
            trace(f"around-{n}.json", around)
            trace(f"attachment-{n}.txt", data.content)
        assert b.post(endpoint, headers=AUTH, json=request).json()["state"] == "known"
        assert seen == {"model": 2}
        pause(b, thread, 3, files)
        with b.db() as db:
            db.execute("UPDATE lab_migration SET phase='maintenance'")
        if os.getenv("BIPAGENTS_LAB_RESUME") == "1":
            b.restart()
        blocked = get(b, changes)
        assert get(b, timeline, around=replies[0]["id"])["thread"]["read_only"]
        assert get(b, timeline)["thread"]["read_only"]
        assert blocked["read_only"] and blocked["thread"]["read_only"]
        assert blocked["order"] == after["order"]
        assert b.post(endpoint, headers=AUTH, json=request).status_code == 423
        trace("read-only.json", blocked)
        pause(b, thread, 4, files)
        with b.db() as db:
            db.execute("UPDATE lab_migration SET phase='active'")
        b.restart()
        resumed = get(b, changes, since=blocked["sync_cursor"])
        assert resumed["reset"] and not resumed["read_only"] and not resumed["thread"]["read_only"]
        assert resumed["sync_cursor"] != blocked["sync_cursor"] and resumed["order"] == after["order"]
        assert {a["path"] for i in resumed["items"] if i.get("role") == "agent"
                for a in i.get("attachments", [])} == {f["path"] for f in files}
        assert not get(b, timeline, around=replies[0]["id"])["thread"]["read_only"]
        complete = get(b, changes, since=resumed["sync_cursor"])
        compact = get(b, changes, since=complete["sync_cursor"], compact=1)
        assert compact.pop("unchanged") and complete.pop("order") and complete.pop("window")
        assert complete == compact
        trace("compact.json", compact)
        trace("resumed.json", resumed)
        if os.getenv("BIPAGENTS_LAB_RESUME") == "1":
            pause(b, thread, 5, files)
            new = dict(request, text="Et pour vendredi ?", client_id="after-maintenance")
            assert b.post(endpoint, headers=AUTH, json=new).status_code == 200
            assert wait_until(idle, timeout=15)
            final = get(b, changes, since=resumed["sync_cursor"], compact=1)
            assert not final.get("unchanged") and not final["read_only"]
            assert any(row.get("client_id") == "after-maintenance" for row in final["items"])
            assert seen == {"model": 3}
            print("LAB_AFTER_REPAIR accepted=1 completed=1", flush=True)
        removed = b.delete(root, params={"agent": AGENT}, headers=AUTH)
        assert removed.status_code == 204, removed.text
        gone = get(b, changes, since=after["sync_cursor"])
        assert not gone["order"] and not gone["removed"], gone
        assert {i["id"] for i in gone["deleted"]} >= set(expected)
        trace("deleted.json", gone)
        with b.db() as db:
            db.execute("DELETE FROM lab_migration")
        assert b.post(endpoint, headers=AUTH, json=request).status_code == 423
        b.restart()
        assert b.post(endpoint, headers=AUTH, json=request).status_code == 423
        assert get(b, changes)["read_only"]
    finally:
        release.set()
        fake.stop()
        if lab and os.getenv("BIPAGENTS_LAB_PAUSE"):
            (Path(os.environ["BIPAGENTS_LAB_PAUSE"]) / "connect.json").unlink(missing_ok=True)


def test_real_native_task_delivers_file_to_origination(bridges):
    """Use an ordinary native foreground thread, a real hidden task and its handback."""
    from bbkit.mcp import call, text_of
    from test_empty_sessions import idle

    uploaded_path = []
    calls = []
    started, release_task = threading.Event(), threading.Event()

    def model(body):
        if not body.get("stream"):
            return {"content": "Le train"}
        calls.append(_persistent_messages(body["messages"])[-1])
        if len(calls) == 1:
            return {"content": "Ta ville de départ est Paris."}
        if len(calls) == 2:
            started.set()
            assert release_task.wait(15)
            return {"content": "Train pour Lyon à 08h32.\nMEDIA:" + uploaded_path[0]}
        return {"content": "Ton train part à 08h32."}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
        b.restart()
        root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        first = send(b, root, "task-setup", "Quelle est ma ville de départ ?")
        assert first.status_code == 200
        idle(b, root)
        content = b"Train pour Lyon a 08h32"
        document = b.post("/v1/files", headers=AUTH, data={"agent": "wellness"},
                          files={"file": ("billet.txt", content, "text/plain")}).json()
        uploaded_path.append(document["path"])
        path = f"/v1/threads/{root}/changes"
        before = get(b, path, agent="wellness")
        result = call(b, "start_task", {"title": "Mon trajet", "instructions": "Trouve le train pour Lyon."},
                      session=first.json()["tip"])
        assert not result["isError"], text_of(result)

        assert started.wait(10)
        during = get(b, path, agent="wellness", since=before["sync_cursor"], compact=1)
        assert during["pending"]["tasks"] >= 1 and not during.get("unchanged"), during
        release_task.set()

        def delivered():
            return [item for item in page(b, root)["items"] if item.get("attachments")]

        assert wait_until(delivered, timeout=30), (page(b, root), b.log_tail(15))
        item, = delivered()
        assert item["text"] == "Ton train part à 08h32." and len(calls) == 3, item
        file, = item["attachments"]
        assert file["path"] == uploaded_path[0]
        media = b.get("/v1/media", headers=AUTH, params={"agent": "wellness", "path": file["path"]})
        assert media.content == content, media.text
        assert wait_until(lambda: any(n.get("m") == item["id"] and n["c"] == root for n in journal(b))), journal(b)
        print("LAB_TASK_DELIVERED", item["id"], "main", root, "bytes", len(content), "model", len(calls))
    finally:
        release_task.set()
        fake.stop()


def test_upload_identity_and_read_only(bridges):
    fake = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        b = pilot(bridges, fake)
        uploads = Path(b.config["agents"]["Vie"]["upload_dir_host"])

        def post(data=b"plan", key="stable-key"):
            form = {"agent": AGENT}
            if key:
                form["upload_id"] = key
            return b.post("/v1/files", headers=AUTH, data=form, files={"file": ("plan.txt", data, "text/plain")})

        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            responses = [pool.submit(post) for _ in range(2)]
        one, two = [f.result() for f in responses]
        assert one.status_code == two.status_code == 200 and one.json() == two.json()
        assert len(list(uploads.rglob("*-plan.txt"))) == 1
        b.restart()
        assert post().json() == one.json()
        assert post(b"different").status_code == 409
        assert len(list(uploads.rglob("*-plan.txt"))) == 1
        # The old client's multipart contract contains no upload key.
        assert post(key=None).json()["path"] != post(key=None).json()["path"]
        before = set(uploads.rglob("*"))
        with b.db() as db:
            db.execute("UPDATE lab_migration SET phase='maintenance'")
        for key in ("fresh-key", None):
            assert post(key=key).status_code == 423
        assert set(uploads.rglob("*")) == before
        with b.db() as db:
            assert db.execute("SELECT COUNT(*) FROM lab_uploads").fetchone()[0] == 1
        assert fake.calls == []
    finally:
        fake.stop()


def test_concurrent_retry_after_effect_before_ack(bridges, tmp_path):
    """Two senders race, the HTTP response is lost, and one real tool call reaches a loopback service."""
    ledger = tmp_path / "requests.log"
    reached = threading.Event()
    release = threading.Event()

    class SyntheticSearch(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            with ledger.open("a") as out:
                out.write(self.path + "\n")
            reached.set()
            assert release.wait(15)
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps({"results": [{"title": "Horaires", "url": "https://example.test/t",
                                                     "content": "Train pour Lyon à 8h32."}]}).encode())

    sx = http.server.ThreadingHTTPServer(("127.0.0.1", 0), SyntheticSearch)
    threading.Thread(target=sx.serve_forever, daemon=True).start()
    decisions = []

    def model(body):
        if not body.get("stream"):
            return {"content": "Les trains"}
        if any(m["role"] == "tool" for m in body["messages"]):
            return {"content": "Le train part à huit heures trente-deux."}
        decisions.append(1)
        return {"tool_calls": [{"index": 0, "id": "tc_lab", "type": "function",
                                "function": {"name": "tool_call", "arguments": json.dumps({"calls": [
                                    {"name": "web_search", "arguments": {"query": "train pour Lyon"}}
                                ]})}}]}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url, "http://127.0.0.1:" + str(sx.server_port))
        b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
        b.restart()
        root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        request = dict(agent="wellness", client_id="concurrent-action", text="À quelle heure part le train pour Lyon ?")
        path = f"/v1/threads/{root}/messages"
        devices = []
        for name in ("Android", "iPhone"):
            response = b.post("/v1/device-keys", headers=AUTH, json={"name": name})
            assert response.status_code == 200
            headers = {"Authorization": "Bearer " + response.json()["key"]}
            listed = b.get("/v1/device-keys", headers=headers).json()["devices"]
            assert [d["name"] for d in listed if d["me"]] == [name]
            devices.append(headers)
        assert devices[0] != devices[1]
        start = threading.Barrier(2)

        def drop():
            start.wait()
            post_and_drop(b, path, request, devices[0])

        def resend():
            start.wait()
            return b.post(path, headers=devices[1], json=request)

        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            lost = pool.submit(drop)
            response = pool.submit(resend)
        lost.result()
        assert response.result().status_code == 200
        assert reached.wait(5), (fake.calls, b.log_tail(10))
        duplicate = b.post(path, headers=AUTH, json=request)
        assert duplicate.json()["state"] == "known"
        release.set()
        from test_empty_sessions import idle
        idle(b, root)
        assert len(decisions) == len(ledger.read_text().splitlines()) == 1, ledger.read_text()
        assert [i["client_id"] for i in page(b, root)["items"] if i.get("role") == "person"] == [request["client_id"]]
        b.restart()
        assert b.post(path, headers=AUTH, json=request).json()["state"] == "known"
        assert len(decisions) == len(ledger.read_text().splitlines()) == 1
        print("LAB_CONCURRENT device_keys=2 initial_decisions=1 real_search_requests=1 stream_calls=",
              sum(bool(c.get("stream")) for c in fake.calls))
    finally:
        release.set()
        fake.stop()
        sx.shutdown()
        sx.server_close()


def test_clarification_keeps_its_identity_through_restart(bridges):
    entered = threading.Event()
    release = threading.Event()

    def model(body):
        if body.get("stream") and not entered.is_set():
            entered.set()
            assert release.wait(10)
        return {"content": ANSWER}

    fake = MockOpenAI(model).start()
    try:
        b = pilot(bridges, fake)
        thread = get(b, "/v1/threads/main")["id"]
        root = f"/v1/threads/{thread}"
        first = get(b, root + "/changes")
        def same(client):
            return send(b, thread, client, "Et le jeudi ?", agent=AGENT).json()
        original = same("clarification-first")
        assert entered.wait(10)
        extra = same("clarification-added")
        assert extra["state"] == "steered" and extra["run_id"] == original["run_id"], extra
        assert same("clarification-added")["state"] == "known"
        live = get(b, root + "/changes", since=first["sync_cursor"], compact=1)
        assert not live.get("unchanged") and live["pending"]["run"]["run_id"] == original["run_id"]
        release.set()
        assert wait_until(lambda: get(b, root + "/timeline")["pending"]["run"] is None, timeout=20)
        b.restart()
        delta = get(b, root + "/changes", since=first["sync_cursor"])
        person = [i for i in delta["items"] if i.get("role") == "person"]
        assert [i.get("client_id") for i in person] == ["clarification-first", "clarification-added"], person
        assert len({i["id"] for i in person}) == 2
        with b.db() as db:
            rows = dict(db.execute("SELECT client_id,'m_' || message_uid FROM lab_requests WHERE run_id=?",
                                   (original["run_id"],)))
        assert rows == {i["client_id"]: i["id"] for i in person}
    finally:
        release.set()
        fake.stop()


def test_versions_commit_with_writes_even_when_apps_do_not_read(bridges):
    import sqlite3
    fake = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        b = pilot(bridges, fake)
        root = get(b, "/v1/threads/main")["id"]
        path = f"/v1/threads/{root}/changes"
        original = get(b, path)
        assert send(b, root, "clock-start", "La réunion ?", agent=AGENT).status_code == 200
        assert wait_until(lambda: get(b, f"/v1/threads/{root}/timeline")["pending"]["run"] is None)
        assert wait_until(lambda: len(journal(b)) == 1)
        baseline = get(b, path, since=original["sync_cursor"])
        person = next(i for i in baseline["items"] if i.get("role") == "person")
        owner = Path(b.config["hermes"]["home"]) / "profiles" / AGENT
        with sqlite3.connect(owner / "state.db") as db:
            uid = person["id"].removeprefix("m_")
            first = db.execute("SELECT content FROM messages WHERE message_uid=?", (uid,)).fetchone()[0]
            before = db.execute("SELECT tick FROM lab_clock").fetchone()[0]
            # Abort precisely when the message trigger must persist its version.
            db.execute("CREATE TRIGGER reject_tick BEFORE UPDATE ON lab_clock "
                       "BEGIN SELECT RAISE(ABORT,'tick unavailable'); END")
            with pytest.raises(sqlite3.IntegrityError, match="tick unavailable"):
                db.execute("UPDATE messages SET content='Must not escape' WHERE message_uid=?", (uid,))
            assert db.execute("SELECT content FROM messages WHERE message_uid=?", (uid,)).fetchone()[0] == first
            assert db.execute("SELECT tick FROM lab_clock").fetchone()[0] == before
            db.execute("DROP TRIGGER reject_tick")
            # Two real changes, ending at the original text. A digest at GET would miss both.
            for content in ("Autre rendez-vous", first):
                db.execute("UPDATE messages SET content=? WHERE message_uid=?", (content, uid))
                db.commit()
            assert db.execute("SELECT tick FROM lab_clock").fetchone()[0] == before + 2
        b.stop()
        b.start()
        delta = get(b, path, since=baseline["sync_cursor"])
        assert not delta["reset"] and delta["version"] >= baseline["version"] + 2
        assert delta["history_cursor"] != baseline["history_cursor"]
        assert delta["sync_cursor"] != baseline["sync_cursor"]
        assert delta["order"] == baseline["order"]
        print("LAB_ATOMIC missing_tick_rollback=true unread_mutations=2")
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            result = list(pool.map(lambda _: get(b, path, since=delta["sync_cursor"]), range(10)))
        assert all(not d["items"] and d["sync_cursor"] == delta["sync_cursor"] for d in result), result
        # The transport cache has a hard bound and no conversation content.
        for n in range(34):
            with b.db() as db:
                db.execute("UPDATE threads SET version=version+1 WHERE id=?", (root,))
            get(b, path)
        expired = get(b, path, since=baseline["sync_cursor"])
        assert expired["reset"] and expired["order"] == baseline["order"]
        with b.db() as db:
            snapshots = [s for s, in db.execute("SELECT snapshot FROM lab_windows WHERE thread_id=?", (root,))]
            assert len(snapshots) == 32
            assert all(ANSWER not in s and first not in s for s in snapshots)
    finally:
        fake.stop()


def test_old_message_changed_outside_latest_window_invalidates_history(bridges):
    import sqlite3
    fake = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        b = pilot(bridges, fake)
        root = get(b, "/v1/threads/main")["id"]
        path = f"/v1/threads/{root}"
        assert send(b, root, "history-start", "La réunion ?", agent=AGENT).status_code == 200
        assert wait_until(lambda: get(b, path + "/timeline")["pending"]["run"] is None)
        assert wait_until(lambda: len(journal(b)) == 1)
        note = get(b, "/v1/notifications/" + journal(b)[0]["id"])
        target = note["m"]
        db_path = Path(b.config["hermes"]["home"]) / "profiles" / AGENT / "state.db"
        previous = get(b, path + "/changes")
        assert len(previous["order"]) == 2
        # Append fixture traffic after the real native answer so it is outside the visible window.
        with sqlite3.connect(db_path) as db:
            sid, t0 = db.execute("SELECT session_id,MAX(timestamp) FROM messages").fetchone()
            for n in range(3, 103):
                db.execute("INSERT INTO messages(id,display_order,session_id,role,content,timestamp,message_uid)"
                           " VALUES(?,?,?,?,?,?,?)", (n, n, sid, "assistant" if n % 2 == 0 else "user",
                                                       f"Message {n}", t0 + n / 1000, f"msg_{n:032x}"))
            db.execute("UPDATE sessions SET message_count=102 WHERE id=?", (sid,))

        def around():
            page = get(b, path + "/timeline", around=target)
            return next(i for i in page["items"] if i["id"] == target)

        before = get(b, path + "/changes", since=previous["sync_cursor"], compact=1)
        assert not before.get("unchanged") and set(before["removed"]) == set(previous["order"])
        assert len(before["order"]) == 80 and target not in before["order"]
        assert around()["text"] == ANSWER and not around().get("attachments")
        contents = b"Historique, jeudi 14 h"
        file = uploaded(b, "agenda.txt", contents)
        params = dict(agent=AGENT, run=note["ref"], session=sid, path=file["path"])
        sent = b.post(path + "/lab-delivery", headers=AUTH, params=params)
        assert sent.status_code == 200 and sent.json()["message_id"] == target, sent.text
        delta = get(b, path + "/changes", since=before["sync_cursor"], compact=1)
        assert not delta.get("unchanged") and not delta["reset"] and delta["order"] == before["order"]
        assert not delta["items"] and not delta["removed"] and not delta["deleted"]
        assert delta["history_cursor"] != before["history_cursor"]
        after = around()
        doc, = after["attachments"]
        assert after["text"] == ANSWER and doc["path"] == file["path"]

        def read_file():
            return b.get(path + "/attachments/" + doc["id"], headers=AUTH,
                         params={"agent": AGENT}, follow_redirects=True).content

        assert read_file() == contents
        b.restart()
        cold = get(b, path + "/changes")
        assert cold["order"] == delta["order"] and cold["items"] == before["items"]
        assert around() == after and read_file() == contents
        print("LAB_HISTORY target=2 total=102 visible=80 visible_change=0 history_invalidated=true cold_file_match=true")
    finally:
        fake.stop()
