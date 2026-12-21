"""Stop a real bridge after commit, on either side of the APNs request."""
import signal
import sqlite3
import threading
import time

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_flag, wait_until
from test_fcm import LIVE, with_fcm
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


def hold_voice(fakes):
    blocked, release = threading.Event(), threading.Event()

    async def hold_audio(request):
        if request.path == "/v1/audio/speech" and request.json()["response_format"] == "mp3":
            blocked.set()
            await wait_flag(release)

    fakes.pocket.override = hold_audio
    return blocked, release


@pytest.mark.parametrize("case", ["clean", "kill", "old", "read", "muted"])
def test_restart_during_audio(bridges, fakes, case):
    bridge = start(bridges)
    rid = make(bridge)
    blocked, release = hold_voice(fakes)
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
            assert "Application shutdown timed out" not in bridge.log_path.read_text(errors="replace")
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


@pytest.mark.parametrize("leave", [True, False])
def test_presence_is_decided_after_the_voice_wait(bridges, fakes, leave):
    fakes.hermes.add_session("api_main", [{"role": "user", "content": "Hello"}], title="Bot Chat")
    bridge = start(bridges)
    rid = make(bridge)
    fakes.hermes.run_output = TEXT
    blocked, release = hold_voice(fakes)
    try:
        with bridge.stream("GET", "/v1/threads/events", headers=AUTH,
                           params={"agent": "wellness", "thread": "main"}, timeout=15) as screen:
            lines = screen.iter_lines()  # dropping the iterator would close the stream before the report
            assert next(lines) == ": threads"
            run(bridge, rid)
            assert blocked.wait(15), bridge.log_tail()
            [row] = [r for r in journal(bridge) if r["type"] == "boite"]
            assert row["read_at"] is None and row["push"] == "pending"
            if not leave:
                release.set()
                assert settled(bridge, "skipped:on_screen")["read_at"]
                assert not alerts(fakes)
                return
        time.sleep(0.5)  # let the bridge observe the stream closing while audio is still blocked
    finally:
        release.set()
        fakes.pocket.override = None
    assert settled(bridge, "sent:1")["read_at"] is None
    assert len(alerts(fakes)) == 1


@pytest.mark.parametrize("muted_first", [True, False])
def test_one_alert_for_the_first_unmuted_routine_on_the_card(bridges, fakes, muted_first):
    bridge = start(bridges)
    for index, muted in enumerate((muted_first, not muted_first, False)):
        name = f"Routine {index}"
        rid = bridge.post("/v1/agents/wellness/routines", headers=AUTH, json={
            "name": name, "schedule": "every 2h", "prompt": "Look.", "muted": muted}).json()["job"]["id"]
        for n in range(1, 4):
            fakes.hermes.run_info[f"r{3 * index + n}"] = {"status": "failed", "error": "APIConnectionError: Connection error."}
            run(bridge, rid)
            assert wait_until(lambda: jobs(bridge)[name]["failures"] == n
                              and jobs(bridge)[name]["state"] != "running", timeout=40)
        if index == 0:
            card = jobs(bridge)[name]["fix"]
        assert jobs(bridge)[name]["fix"] == card
        silent = index == 0 and muted
        expected = "skipped:muted" if silent else "sent:1"
        assert wait_until(lambda: [r["push"] for r in journal(bridge) if r["ref"] == card] == [expected], timeout=8)
        assert len([p for p in fakes.apns.payloads() if p.get("r") == card]) == (0 if silent else 1)


def test_two_attempts_even_across_repeated_crashes(bridges, fakes):
    bridge = start(bridges)
    fakes.hermes.run_output = TEXT
    release = threading.Event()

    async def never(request):
        await wait_flag(release)

    fakes.apns.override = never
    try:
        run(bridge, make(bridge))
        for attempt in (1, 2):
            assert wait_until(lambda: len(alerts(fakes)) == attempt, timeout=15)
            kill(bridge)
            bridge.start()
        settled(bridge, "skipped:attempts")
        bridge.restart()
        settled(bridge, "skipped:attempts")
        with bridge.db() as db:
            assert db.execute("SELECT push_attempts FROM notifications WHERE type='boite'").fetchall() == [(2,)]
        assert len(alerts(fakes)) == 2 and len({r.json()["n"] for r in alerts(fakes)}) == 1
    finally:
        release.set()
        fakes.apns.override = None


def test_ten_reports_to_an_android_phone(bridges, fakes):
    """Firebase keeps at most four collapse keys for a phone out of reach; without a key, a hundred messages."""
    bridge = with_fcm(bridges, fakes)
    bridge.start()
    assert bridge.post("/v1/devices", headers=AUTH, json={"token": LIVE, "environment": "fcm"}).is_success
    rid = make(bridge)
    for n in range(10):
        fakes.hermes.run_output = f"Report number {n}."
        run(bridge, rid)
        assert wait_until(lambda: len(fakes.fcm.sends()) == n + 1, timeout=25), bridge.log_tail()
    keys = [r.json()["message"]["android"].get("collapse_key") for r in fakes.fcm.sends()]
    assert keys == [None] * 10
    assert len({r.json()["message"]["data"]["n"] for r in fakes.fcm.sends()}) == 10


@pytest.mark.parametrize("damage", ["none", "old_row"])
def test_a_first_start_on_a_journal_with_a_damaged_page(bridges, damage):
    """Indexing a damaged journal on upgrade must only disable replay."""
    bridge = bridges.new()
    row = ("INSERT INTO notifications (id, agent, type, preview, state, created_at, read_at, push, dedupe_key) "
           "VALUES (?,?,?,?,?,?,?,?,?)")
    bridge.start()
    bridge.stop()
    with sqlite3.connect(str(bridge.db_path)) as db:
        db.execute("DROP INDEX IF EXISTS pending_boite")
        if any(c[1] == "alert_urgent" for c in db.execute("PRAGMA table_info(outbox)")):
            db.execute("ALTER TABLE outbox DROP COLUMN alert_urgent")
        if any(c[1] == "push_attempts" for c in db.execute("PRAGMA table_info(notifications)")):
            db.execute("ALTER TABLE notifications DROP COLUMN push_attempts")
        for n in range(600):
            db.execute(row, (f"n_{n}", "wellness", "boite", f"MARK{n:04d}" + "x" * 900, "open",
                             "2026-11-02T20:00:00.000Z", "2026-11-02T21:00:00.000Z", "sent:1", f"k{n}"))
        size = db.execute("PRAGMA page_size").fetchone()[0]
    with sqlite3.connect(str(bridge.db_path)) as db:
        db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    if damage != "none":
        raw = bytearray(bridge.db_path.read_bytes())
        page = raw.index(b"MARK0300") // size * size
        raw[page:page + 64] = b"\xff" * 64
        bridge.db_path.write_bytes(raw)
    bridge.start()
    assert bridge.get("/health").status_code == 200
    assert ("outbox replay skipped" in bridge.log_path.read_text(errors="replace")) == (damage == "old_row")
