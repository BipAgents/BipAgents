"""Real private Rust path, synthetic account, local model only. No timing-based fault points."""

import concurrent.futures
import threading
from contextlib import closing

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, _persistent_messages, get, pilot


def devices(b):
    keys = []
    for name in ("iPhone", "Android"):
        r = b.post("/v1/device-keys", headers=AUTH, json={"name": name})
        assert r.status_code == 200
        headers = {"Authorization": "Bearer " + r.json()["key"]}
        listed = b.get("/v1/device-keys", headers=headers).json()["devices"]
        assert [d["name"] for d in listed if d["me"]] == [name]
        keys.append(headers)
    assert keys[0] != keys[1]
    return keys


def race(b, path, body, keys):
    barrier = threading.Barrier(2, timeout=10)

    def retry(headers):
        barrier.wait()
        response = b.post(path, headers=headers, json=body)
        assert response.status_code == 200, response.text
        return response.json()

    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        return list(pool.map(retry, keys))


def stored(b, client):
    with closing(b.db()) as db:
        return db.execute("""
            SELECT d.phase, r.run_id, s.message_id, d.seq
            FROM lab_requests r JOIN lab_dispatch d USING(agent, client_id, message_uid)
            JOIN thread_sends s USING(agent, client_id, thread_id)
            WHERE r.client_id=? AND s.message_id='m_'||r.message_uid
        """, (client,)).fetchone()


def crash(b):
    assert b.running
    b.process.kill()
    b.process.wait(timeout=10)
    b.stop()


def streams(fake):
    return [body for body in fake.calls if body.get("stream")]


@pytest.mark.parametrize("cut", ["accepted", "reserved"])
def test_restart_before_native_start(bridges, cut):
    entered, release = threading.Event(), threading.Event()

    def model(body):
        if body.get("stream"):
            entered.set()
            assert release.wait(30)
        return {"content": ANSWER}

    fake = MockOpenAI(model).start()
    try:
        b = pilot(bridges, fake)
        keys = devices(b)
        root = "/v1/threads/" + get(b, "/v1/threads/main")["id"]
        path = root + "/messages"
        body = dict(agent=AGENT, client_id="dispatch-retry", text="Même texte", notes="retained-note")
        client = body["client_id"]
        # Close the next transition inside the commit being tested. No test hooks in the binary.
        event = "INSERT" if cut == "accepted" else "UPDATE OF phase"
        with closing(b.db()) as db, db:
            db.execute(f"""CREATE TRIGGER cut AFTER {event} ON lab_dispatch WHEN NEW.phase='{cut}'
                       BEGIN UPDATE lab_migration SET phase='maintenance'; END""")
        response = b.post(path, headers=keys[0], json=body)
        assert response.status_code in (200, 423), response.text
        phase, run, message, seq = stored(b, client)
        assert phase == cut and bool(run) == (cut == "reserved")
        assert not streams(fake)
        crash(b)
        b.start()
        assert get(b, root + "/sends/" + client)["state"] == "read_only"
        assert b.post(path, headers=keys[1], json=body).status_code == 423
        assert stored(b, client) == (cut, run, message, seq)
        assert not streams(fake)
        b.stop()
        with closing(b.db()) as db, db:
            db.execute("DROP TRIGGER cut")
            db.execute("UPDATE lab_migration SET phase='active'")
        b.start()
        # Autonomous recovery must precede any client retry.
        assert entered.wait(20), b.log_tail()
        phase, attempt, same, order = stored(b, client)
        assert phase == "started" and (same, order) == (message, seq)
        assert attempt and (not run or run == attempt)
        replies = race(b, path, body, keys)
        assert all(r["state"] == "known" and r["run_id"] == attempt and r["message_id"] == message for r in replies)
        assert b.post(path, headers=keys[1], json=dict(body, notes="other")).status_code == 409
        assert len(streams(fake)) == 1
        assert "retained-note" in str(streams(fake)[0]["messages"])
        release.set()
        assert wait_until(lambda: get(b, root + "/sends/" + client)["dispatch_state"] == "completed", timeout=20)
        b.restart()
        assert get(b, root + "/sends/" + client)["dispatch_state"] == "completed"
        assert len(streams(fake)) == 1
        print(f"LAB_DISPATCH cut={cut} devices=2 starts=1 retries=2")
    finally:
        release.set()
        fake.stop()


def test_started_without_receipt_never_relaunches(bridges):
    entered, release = threading.Event(), threading.Event()

    def model(body):
        if body.get("stream"):
            entered.set()
            assert release.wait(30)
        return {"content": ANSWER}

    fake = MockOpenAI(model).start()
    try:
        b = pilot(bridges, fake)
        keys = devices(b)
        root = "/v1/threads/" + get(b, "/v1/threads/main")["id"]
        path = root + "/messages"
        body = dict(agent=AGENT, client_id="dispatch-uncertain", text="Action simulée")
        first = b.post(path, headers=keys[0], json=body)
        assert first.status_code == 200, first.text
        assert entered.wait(15)
        before = stored(b, body["client_id"])
        assert before[0] == "started" and before[1] == first.json()["run_id"]
        crash(b)
        release.set()
        for _ in range(2):
            b.restart()
            status = get(b, root + "/sends/" + body["client_id"])
            assert status["state"] == "needs_review" and status["next"] is None
            for reply in race(b, path, body, keys):
                assert reply["state"] == "needs_review" and reply["run_id"] == before[1]
                assert reply["message_id"] == before[2]
            assert stored(b, body["client_id"]) == before
            assert len(streams(fake)) == 1
        print("LAB_DISPATCH cut=model_received devices=2 starts=1 replays=0 needs_review=1")
    finally:
        release.set()
        fake.stop()


def test_rebuild_queue_after_interruption_preserves_order_and_cancellation(bridges):
    fake = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        b = pilot(bridges, fake)
        root = "/v1/threads/" + get(b, "/v1/threads/main")["id"]
        path = root + "/messages"
        queue = f"/v1/agents/{AGENT}/queue"
        # Block reservation alone. Acceptance, projection and cancellation can still commit.
        with closing(b.db()) as db, db:
            db.execute("""CREATE TRIGGER cut BEFORE UPDATE OF phase ON lab_dispatch
                          WHEN NEW.phase='reserved' BEGIN SELECT RAISE(ABORT,'cut'); END""")
        clients = ["queue-ordered-b", "queue-cancelled", "queue-ordered-a"]
        for client in clients:
            body = dict(agent=AGENT, client_id=client, text="Identique", after=True, notes=client)
            response = b.post(path, headers=AUTH, json=body)
            assert response.status_code == 200 and response.json()["state"] == "queued", response.text
        items = get(b, queue)["items"]
        assert [i["client_id"] for i in items] == clients
        assert b.delete(queue + "/" + items[1]["id"], headers=AUTH).status_code == 200
        assert stored(b, clients[1])[0] == "cancelled"
        assert not streams(fake)
        crash(b)
        for file in (b.data / "queue").glob("*.json"):
            file.unlink()
        with closing(b.db()) as db, db:
            db.execute("DROP TRIGGER cut")
        b.start()
        assert wait_until(lambda: get(b, root + "/sends/" + clients[-1])["dispatch_state"] == "completed",
                          timeout=30), b.log_tail()
        assert get(b, root + "/sends/" + clients[1])["state"] == "cancelled"
        assert len(streams(fake)) == 2
        for request, key in zip(streams(fake), clients[::2]):
            assert key in str(_persistent_messages(request["messages"])[-1])
        assert stored(b, clients[0])[1] != stored(b, clients[-1])[1]
        assert not get(b, queue)["items"]
        print("LAB_DISPATCH queue_missing=1 accepted=3 cancelled=1 starts=2 ordered=1")
    finally:
        fake.stop()


def test_two_devices_resume_a_persisted_request_before_start(bridges):
    fake = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        b = pilot(bridges, fake)
        keys = devices(b)
        root = "/v1/threads/" + get(b, "/v1/threads/main")["id"]
        path = root + "/messages"
        body = dict(agent=AGENT, client_id="dispatch-race", text="Deux appareils", after=True)
        with closing(b.db()) as db, db:
            db.execute("""CREATE TRIGGER cut BEFORE UPDATE OF phase ON lab_dispatch
                          WHEN NEW.phase='reserved' BEGIN SELECT RAISE(ABORT,'cut'); END""")
        assert b.post(path, headers=keys[0], json=body).json()["state"] == "queued"
        queue = f"/v1/agents/{AGENT}/queue"
        paused = b.post(queue + "/pause", headers=keys[0]).json()
        assert paused["paused"] and len(paused["items"]) == 1
        item = paused["items"][0]
        before = stored(b, body["client_id"])
        assert before[0] == "accepted" and not before[1] and not streams(fake)
        crash(b)
        with closing(b.db()) as db, db:
            db.execute("DROP TRIGGER cut")
        b.start()
        assert all(r["dispatch_state"] == "queued" for r in race(b, path, body, keys))
        barrier = threading.Barrier(2, timeout=10)

        def start(headers):
            barrier.wait()
            return b.post(queue + "/" + item["id"] + "/now", headers=headers)

        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            outcomes = list(pool.map(start, keys))
        assert sorted(r.status_code for r in outcomes) == [200, 404], [r.text for r in outcomes]
        run = next(r.json()["run_id"] for r in outcomes if r.status_code == 200)
        assert wait_until(lambda: get(b, root + "/sends/" + body["client_id"])["dispatch_state"] == "completed",
                          timeout=20), b.log_tail()
        assert stored(b, body["client_id"]) == ("started", run, *before[2:])
        assert len(streams(fake)) == 1
        print("LAB_DISPATCH before_start devices=2 starts=1 queue_now=200,404")
    finally:
        fake.stop()
