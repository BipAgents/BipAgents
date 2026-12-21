"""Stop a real bridge after commit, on either side of the APNs request."""
import signal
import threading
import time

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_flag, wait_until
from test_notifications_journal import journal
from test_task_frame import jobs

TOKEN = "a" * 64
TEXT = "The morning report is ready."


def start(bridges):
    bridge = bridges.new(change=lambda c: c["outbox"].update(audio_wait_seconds=8)).start()
    added = bridge.post("/v1/devices", headers=AUTH,
                        json={"token": TOKEN, "environment": "sandbox", "agent_ids": ["wellness"]})
    assert added.is_success, added.text
    return bridge


def make(bridge):
    made = bridge.post("/v1/agents/wellness/routines", headers=AUTH,
                       json={"name": "Report", "schedule": "every 2h", "prompt": "Make the report."})
    return made.json()["job"]["id"]


def run(bridge, rid):
    assert bridge.post(f"/v1/routines/{rid}/run", headers=AUTH).status_code == 200


def alerts(fakes):
    return [r for r in fakes.apns.pushes() if r.json().get("t") == "boite"]


def kill(bridge):
    bridge.process.kill()
    assert bridge.process.wait(timeout=5) == -signal.SIGKILL
    bridge.stop()


def settled(bridge, expected):
    def done():
        rows = [r for r in journal(bridge) if r["type"] == "boite"]
        return len(rows) == 1 and rows[0]["push"] == expected

    assert wait_until(done, timeout=5), journal(bridge)
    [row] = [r for r in journal(bridge) if r["type"] == "boite"]
    assert row["boite"]["text"] == TEXT
    return row


@pytest.mark.parametrize("case", ["clean", "kill", "old", "read", "muted"])
def test_restart_during_audio(bridges, fakes, case):
    bridge = start(bridges)
    rid = make(bridge)
    blocked, release = threading.Event(), threading.Event()

    async def hold_audio(request):
        if request.path == "/v1/audio/speech" and request.json()["response_format"] == "mp3":
            blocked.set()
            await wait_flag(release)

    fakes.pocket.override = hold_audio
    fakes.hermes.run_output = TEXT
    try:
        run(bridge, rid)
        assert blocked.wait(15), bridge.log_tail()
        with bridge.db() as db:
            [(oid,)] = db.execute("SELECT id FROM outbox WHERE text=?", (TEXT,)).fetchall()
        assert not alerts(fakes)
        if case == "read":
            [row] = [r for r in journal(bridge) if r["ref"] == oid]
            read = bridge.post("/v1/notifications/read", headers=AUTH, json={"ids": [row["id"]]})
            assert read.json()["read"] == [row["id"]]
        elif case == "muted":
            assert bridge.put(f"/v1/cron-jobs/wellness/{rid}", headers=AUTH, json={"notify": False}).is_success
        if case == "clean":
            before = time.monotonic()
            assert bridge.stop() == 0
            assert time.monotonic() - before < 4
            assert len(alerts(fakes)) == 1
        else:
            kill(bridge)
            assert not alerts(fakes)
    finally:
        release.set()
        fakes.pocket.override = None
    if case == "old":
        with bridge.db() as db:
            for table, field in [("outbox", "id"), ("notifications", "ref_id")]:
                db.execute(f"UPDATE {table} SET created_at=strftime('%Y-%m-%dT%H:%M:%fZ','now','-2 hours') "
                           f"WHERE {field}=?", (oid,))
    bridge.start()
    expected = {"old": "skipped:expired", "read": "skipped:read", "muted": "skipped:muted"}.get(case, "sent:1")
    row = settled(bridge, expected)
    assert row["ref"] == oid
    bridge.restart()
    assert settled(bridge, expected)["id"] == row["id"]
    bridge.stop()
    if expected == "sent:1":
        [push] = alerts(fakes)
        assert push.json()["n"] == row["id"] and push.json()["m"] == "o_" + oid
        assert push.header("apns-collapse-id") == "boite:" + oid
    else:
        assert not alerts(fakes)


@pytest.mark.parametrize("clean", [False, True])
def test_lost_ack_reuses_the_same_notification_and_collapse_id(bridges, fakes, clean):
    bridge = start(bridges)
    release = threading.Event()

    async def hold_ack(request):
        await wait_flag(release)

    fakes.apns.override = hold_ack
    fakes.hermes.run_output = TEXT
    try:
        run(bridge, make(bridge))
        assert wait_until(lambda: alerts(fakes), timeout=15)
        if clean:
            before = time.monotonic()
            assert bridge.stop() == 0
            assert time.monotonic() - before < 5
        else:
            kill(bridge)
    finally:
        release.set()
        fakes.apns.override = None
    bridge.start()
    row = settled(bridge, "sent:1")
    bridge.restart()
    bridge.stop()
    assert len(alerts(fakes)) == 2
    assert {r.json()["n"] for r in alerts(fakes)} == {row["id"]}
    assert {r.header("apns-collapse-id") for r in alerts(fakes)} == {"boite:" + row["ref"]}


def test_ai_outage_card_survives_a_failed_journal_write(bridges, fakes):
    bridge = start(bridges)
    rid = make(bridge)
    with bridge.db() as db:
        db.execute("""CREATE TRIGGER reject_card BEFORE INSERT ON notifications
                      WHEN NEW.ref_id LIKE 'bip-fix-%' BEGIN SELECT RAISE(ABORT, 'disk full'); END""")
    for n in range(1, 4):
        fakes.hermes.run_info[f"r{n}"] = {"status": "failed", "error": "APIConnectionError: Connection error."}
        run(bridge, rid)
        assert wait_until(lambda: jobs(bridge)["Report"]["failures"] == n
                          and jobs(bridge)["Report"]["state"] != "running", timeout=30)
    card = jobs(bridge)["Report"]["fix"]
    assert card.startswith("bip-fix-")
    bridge.stop()
    assert not [p for p in fakes.apns.payloads() if p.get("r") == card]
    with bridge.db() as db:
        db.execute("DROP TRIGGER reject_card")
    bridge.start()
    assert wait_until(lambda: any(r["ref"] == card and r["push"] == "sent:1" for r in journal(bridge)))
    bridge.restart()
    bridge.stop()
    assert len([p for p in fakes.apns.payloads() if p.get("r") == card]) == 1
