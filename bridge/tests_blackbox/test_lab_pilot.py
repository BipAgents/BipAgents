"""Private, explicitly enabled lab only. No account data, no model service, no external action."""
from __future__ import annotations

import base64
import collections
import concurrent.futures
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
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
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


def post_and_drop(b, target, request):
    raw = json.dumps(request).encode()
    with socket.create_connection(("127.0.0.1", b.port), timeout=5) as conn:
        conn.sendall((f"POST {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n"
                      f"Authorization: {AUTH['Authorization']}\r\nContent-Type: application/json\r\n"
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
            seen["simulated_effect"] += 1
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
        assert seen == {"model": 1, "simulated_effect": 1}, seen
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
        assert seen == {"model": 2, "simulated_effect": 2}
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
        assert seen == {"model": 2, "simulated_effect": 2}
        pause(b, thread, 3, files)
        with b.db() as db:
            db.execute("UPDATE lab_migration SET phase='maintenance'")
        blocked = get(b, changes)
        assert blocked["read_only"] and blocked["thread"]["read_only"]
        assert blocked["order"] == after["order"]
        assert b.post(endpoint, headers=AUTH, json=request).status_code == 423
        trace("read-only.json", blocked)
        pause(b, thread, 4, files)
        with b.db() as db:
            db.execute("UPDATE lab_migration SET phase='active'")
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

    def model(body):
        if not body.get("stream"):
            return {"content": "Le train"}
        calls.append(body["messages"][-1])
        if len(calls) == 1:
            return {"content": "Ta ville de départ est Paris."}
        if len(calls) == 2:
            return {"content": "Train pour Lyon à 08h32.\nMEDIA:" + uploaded_path[0]}
        return {"content": "Ton train part à 08h32."}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        first = send(b, root, "task-setup", "Quelle est ma ville de départ ?")
        assert first.status_code == 200
        idle(b, root)
        content = b"Train pour Lyon a 08h32"
        document = b.post("/v1/files", headers=AUTH, data={"agent": "wellness"},
                          files={"file": ("billet.txt", content, "text/plain")}).json()
        uploaded_path.append(document["path"])
        result = call(b, "start_task", {"title": "Mon trajet", "instructions": "Trouve le train pour Lyon."},
                      session=first.json()["tip"])
        assert not result["isError"], text_of(result)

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
        fake.stop()
