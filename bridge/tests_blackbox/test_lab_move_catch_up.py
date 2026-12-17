"""Move recovery on the real HTTP bridge, with a real clock, isolated files and local fakes."""
import json
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection, parse_headers

import pytest

from bbkit.common import AUTH, HERMES_KEY
from bbkit.servers import wait_until
from test_lab_delivery import start as start_pilot
from test_routine_context import app_routine
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_task_frame import routine_runs

MOVE = "/v1/place/move"
AGENT = "wellness"
A, B, C, D = (f"deca0000000{i}" for i in range(1, 5))


def post(b, path):
    response = b.post(path, headers=AUTH, json={})
    assert response.status_code == 200, response.text
    return response.json()


def rows(b):
    return {r["id"]: r for r in json.loads((b.state_dir / "routines.json").read_text())["routines"]}


def job(rid, due, **extra):
    return dict(id=rid, agent=AGENT, name=rid, prompt="Bilan " + rid, repeat=7, next_run=due,
                schedule={"kind": "interval", "minutes": 60}, created=due - 20000, **extra)


def entry(r, agent=AGENT):
    return dict(id=r["id"], agent=agent, due=r["next_run"])


def seed(b, jobs, plan=None):
    assert not b.running
    if jobs is not None:
        book = dict(routines=jobs, migrated=[name.lower() for name in b.config["agents"]])
        (b.state_dir / "routines.json").write_text(json.dumps(book))
    if plan is not None:
        move = dict(state="switching", since=time.time() - 10000, paused_jobs=[], postponed=plan)
        (b.state_dir / "place-move.json").write_text(json.dumps(move))
    b.start(write=False)


def streams(fake):
    return sum(bool(body.get("stream")) for body in fake.calls)


@pytest.mark.parametrize("target", ["move", "routine"])
def test_resume_reads_the_body_before_reusing_the_connection(bridge, target):
    """Keep {} apart from the headers without a sleep. The next request must work on the same connection."""
    path = MOVE + "/resume"
    if target == "routine":
        routine = app_routine(bridge, "Matin", "Donne le bilan.")
        path = f"/v1/routines/{routine['id']}/resume"
    client = HTTPConnection("127.0.0.1", bridge.port, timeout=5)
    try:
        client.request("POST", path, headers={**AUTH, "Content-Length": "2", "Expect": "100-continue"})
        connection = client.sock
        with connection.makefile("rb") as wire:
            assert wire.readline().startswith(b"HTTP/1.1 100 ")
            parse_headers(wire)
        client.send(b"{}")
        first = client.getresponse()
        assert first.status == 200
        first.read()
        client.request("POST", MOVE + "/resume", body=b"{}", headers=AUTH)
        again = client.getresponse()
        assert client.sock is connection
        assert again.status == 200 and not json.load(again)["caught_up"]
    finally:
        client.close()


@pytest.mark.slow
@pytest.mark.parametrize("first", ["clock", "move"])
def test_move_calls_model_once(bridges, first):
    """A late contender after the real clock, or duplicate submissions on a fresh move."""
    manual, release = threading.Event(), threading.Event()

    def answer(body):
        if body.get("stream") and streams(fake) == 2 and manual.is_set():
            release.wait(45)
        return {"content": "Compte rendu 417."}

    fake = MockOpenAI(answer).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        b.stop()
        r = job(A, int(time.time()) - 600)
        if first == "clock":
            seed(b, [r])
            assert wait_until(lambda: rows(b)[A].get("last_status") == "sent", timeout=45), b.log_tail()
            b.stop()
            claimed = rows(b)[A]
            assert claimed["repeat"] == 6 and claimed["next_run"] > time.time() and streams(fake) == 1
            # Reopen the original plan without touching the committed clock.
            seed(b, None, [entry(r)])
        else:
            seed(b, [r], [entry(r), entry(r)])
        result = post(b, MOVE + "/resume")
        n = 1 if first == "clock" else 2
        assert result["routines_resumed"] == n and result["caught_up"] == [{"agent": AGENT, "id": A}] * n
        assert not post(b, MOVE + "/resume")["caught_up"]
        assert wait_until(lambda: rows(b)[A].get("last_status") == "sent", timeout=45), b.log_tail()
        time.sleep(22)
        assert streams(fake) == 1, "move replay called the model again"
        assert rows(b)[A]["repeat"] == 6 and rows(b)[A]["next_run"] > time.time()
        if first == "clock":
            assert rows(b)[A] == claimed
            return
        # Two intentional starts are both accepted, even while the first is busy.
        manual.set()
        assert post(b, f"/v1/routines/{A}/run")["ok"]
        assert wait_until(lambda: streams(fake) == 2, timeout=30), b.log_tail()
        assert post(b, f"/v1/routines/{A}/run")["ok"]
        release.set()
        assert wait_until(lambda: streams(fake) == 3 and rows(b)[A]["repeat"] == 4, timeout=45), b.log_tail()

        def reports():
            with b.db() as db:
                return db.execute("SELECT COUNT(*) FROM outbox WHERE ntfy_id LIKE ?", (f"routine:{A}:%",)).fetchone()[0]

        assert wait_until(lambda: reports() == 3, timeout=30), b.log_tail()
        assert streams(fake) == 3
    finally:
        release.set()
        fake.stop()


@pytest.mark.slow
def test_long_move_failure_and_ordinary_miss(bridges, fakes):
    """Only the correctly owned, postponed occurrence bypasses the ordinary two-hour cutoff."""
    b = bridges.new()
    b.config["agents"]["Coach"] = dict(hermes_url=fakes.hermes.url + "/p/coach", hermes_key=HERMES_KEY)
    b.start()
    b.stop()
    fakes.hermes.add_session("api_main", [{"role": "user", "content": "Bonjour"}], title="Bot Chat")
    fakes.hermes.run_info["r1"] = {"status": "failed", "error": "a tool crashed"}
    old = int(time.time()) - 9000
    a, other, absent = [job(i, old) for i in (A, B, C)]
    paused = job(D, old, enabled=False)
    paused["next_run"] = None
    seed(b, [a, other, absent, paused], [entry(a), entry(a), entry(other, "coach"),
                                        dict(id=D, agent=AGENT, due=old)])
    result = post(b, MOVE + "/resume")
    assert result["routines_resumed"] == len(result["caught_up"]) == 4 and not result["failed"]
    assert wait_until(lambda: rows(b)[A]["last_status"] == "ended failed, told", timeout=40), b.log_tail()
    assert wait_until(lambda: all(rows(b)[i]["last_status"] == "missed" for i in (B, C)), timeout=45), b.log_tail()
    after = rows(b)
    assert len(routine_runs(fakes)) == 1
    assert after[A]["repeat"] == 6 and after[A]["next_run"] > time.time()
    assert after[A]["frame"]["failures"] == 1 and not after[A]["frame"].get("retry_at")
    for i in (B, C, D):
        assert after[i]["repeat"] == 7 and after[i].get("last_run") is None
    assert not after[D]["enabled"] and after[D].get("next_run") is None


@pytest.mark.slow
@pytest.mark.parametrize("pilot", [False, True], ids=["ordinary", "pilot"])
def test_move_probe(bridges, fakes, pilot):
    """Port of the double-plan probe: two drains, competing resumes, retry and manual intent."""
    fake = MockOpenAI(lambda body: {"content": "Bonjour."}).start()
    try:
        if pilot:
            b, _, _ = start_pilot(bridges, fake)
        else:
            fakes.hermes.add_session("api_main", [], title="Bot Chat")
            b = bridges.new().start()
        b.stop()
        before = streams(fake)
        t = int(time.time())
        a, one, two, retry = [job(i, at, muted=True, say=i)
                              for i, at in [(A, t - 8100), (B, t - 900), (C, t - 900), (D, t + 1800)]]
        for r in (one, two):
            r.update(schedule={"kind": "once", "at": r["next_run"]}, repeat=1)
        a["frame"] = {"retry_at": t - 10800, "failures": 1}
        retry["frame"] = {"retry_at": t - 900, "failures": 1}
        plan = [entry(r) for r in (a, one, two, a)] + [dict(id=D, agent=AGENT, due=t - 2400)]
        seed(b, [a, one, two, retry], plan)
        for _ in range(2):
            assert post(b, MOVE + "/drain")["postponed"] == plan
        barrier = threading.Barrier(2, timeout=10)

        def resume():
            barrier.wait()
            return post(b, MOVE + "/resume")

        with ThreadPoolExecutor(max_workers=2) as pool:
            futures = [pool.submit(resume) for _ in range(2)]
            results = [f.result() for f in futures]
        expected = [dict(agent=AGENT, id=i) for i in (A, B, C, A, D)]
        assert any(result["caught_up"] == expected for result in results)
        for result in results:
            assert not result["failed"] and not result["resumed_jobs"]
            assert result["caught_up"] in (expected, []) and result["routines_resumed"] == len(result["caught_up"])
        assert b.get(MOVE, headers=AUTH).json()["state"] == "idle"
        assert not post(b, MOVE + "/resume")["caught_up"]

        def finished():
            view = b.get(f"/v1/agents/{AGENT}/routines", headers=AUTH).json()["jobs"]
            return {r["id"] for r in view if r["last_status"] == "said" and r["state"] != "running"} == {A, B, C, D}

        assert wait_until(finished, timeout=65), b.log_tail()
        initial = rows(b)
        for i, count in [(A, 6), (B, 0), (C, 0), (D, 7)]:
            assert initial[i]["repeat"] == count and initial[i]["last_run"] >= t
            assert not initial[i].get("frame", {}).get("retry_at")
        expected_next = t + 2700 if pilot else initial[A]["last_run"] + 3600
        assert abs(initial[A]["next_run"] - expected_next) < 0.001
        assert initial[B]["next_run"] is None and initial[C]["next_run"] is None
        assert initial[D]["next_run"] == t + 1800
        time.sleep(22)
        assert finished() and rows(b) == initial
        post(b, f"/v1/routines/{A}/resume")
        # Resuming clears failure counters, but isn't a new run.
        resumed = rows(b)[A]
        assert resumed["repeat"] == initial[A]["repeat"]
        for key in ("last_run", "next_run"):
            assert abs(resumed[key] - initial[A][key]) < 0.001
        assert post(b, f"/v1/routines/{A}/run")["ok"]
        assert wait_until(lambda: rows(b)[A]["repeat"] == 5 and finished(), timeout=30), b.log_tail()
        final = rows(b)
        assert final[A]["last_run"] > initial[A]["last_run"]
        for i in (B, C, D):
            assert final[i]["repeat"] == initial[i]["repeat"]
            assert abs(final[i]["last_run"] - initial[i]["last_run"]) < 0.001
        assert streams(fake) == before and not routine_runs(fakes)
    finally:
        fake.stop()
