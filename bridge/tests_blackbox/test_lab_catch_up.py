"""One recent occurrence per recurring routine after downtime, across restarts."""
from contextlib import closing
import json
import threading
import time

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_automations import phase, pilot
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge


@pytest.mark.parametrize("case", ["daily", "interval-retry", "once-pair", "daily-pair", "interrupted"])
def test_latest_only(bridges, case):
    started, release = threading.Event(), threading.Event()
    calls = []

    def answer(body):
        if body.get("stream"):
            calls.append(1)
            started.set()
            if case == "interrupted":
                release.wait(75)
        return {"content": "Compte rendu du jour 382."}

    fake = MockOpenAI(answer).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        pilot(b)
        count = 2 if case.endswith("-pair") else 1
        ids = []
        for i in range(count):
            made = b.post("/v1/agents/wellness/routines", headers=AUTH,
                          json={"name": f"Bilan {i}", "schedule": "every 24h", "prompt": "Fais le bilan."})
            assert made.status_code == 200, made.text
            ids.append(made.json()["job"]["id"])
        phase(b, "maintenance")
        b.stop()
        path = b.state_dir / "routines.json"

        def rows():
            return [r for r in json.loads(path.read_text())["routines"] if r["id"] in ids]

        def reports():
            with closing(b.db()) as db:
                return sorted(row[0] for row in db.execute("SELECT ntfy_id FROM outbox"))

        book = json.loads(path.read_text())
        now = int(time.time())
        first = now - 3 * 86400 - 600
        for r in book["routines"]:
            if r["id"] not in ids:
                continue
            r.update(next_run=first, repeat=6, approx=False)
            if case == "once-pair":
                r.update(schedule={"kind": "once", "at": first}, repeat=1)
            elif case == "interval-retry":
                r["schedule"] = {"kind": "interval", "minutes": 60}
                r.setdefault("frame", {})["retry_at"] = first - 1800
            elif case in ("daily", "daily-pair"):
                # In the UTC fixture, pick an hour far enough from a tick.
                slot = time.gmtime(now - 600)
                r.update(next_run=first - slot.tm_sec,
                         schedule={"kind": "cron", "expr": f"{slot.tm_min} {slot.tm_hour} * * *"})
        path.write_text(json.dumps(book))
        b.start(write=False)
        assert not calls and not reports()
        phase(b, "active")
        assert started.wait(40), b.log_tail()
        if case == "interrupted":
            b.process.kill()
            b.process.wait(timeout=10)
            b.stop()
            release.set()
            b.start(write=False)
        assert wait_until(lambda: len(reports()) >= count and len(journal(b)) >= count, timeout=45), b.log_tail()
        claimed = rows()
        assert len(claimed) == count
        for r in claimed:
            assert not (r.get("frame") or {}).get("retry_at")
            if case == "once-pair":
                assert r.get("next_run") is None
            else:
                assert r["next_run"] > time.time(), "backlog still due"
                assert r["repeat"] == 5
                if case == "interval-retry":
                    assert r["next_run"] == first + 73 * 3600
                elif case == "interrupted":
                    assert r["next_run"] == first + 4 * 86400
                else:
                    assert r["next_run"] == first - slot.tm_sec + 4 * 86400
        before = reports()
        assert all(any(k.startswith(f"routine:{rid}:") for k in before) for rid in ids)
        assert len(set(before)) == len(before) == count
        b.restart(write=False)
        time.sleep(22)
        assert len(calls) == count and reports() == before and len(journal(b)) == count
        assert {r["id"]: r.get("next_run") for r in rows()} == {r["id"]: r.get("next_run") for r in claimed}
    finally:
        release.set()
        fake.stop()
