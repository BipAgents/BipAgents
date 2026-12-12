"""One slow session handover must not hold another agent's queue (msg_queue.rs)."""
import json
import threading
import time
import uuid
from concurrent.futures import ThreadPoolExecutor

import pytest

from bbkit.common import AUTH
from bbkit.fakes import split_agent
from bbkit.servers import wait_flag, wait_until
from test_agent_queue import SESSION, queue, texts, thread_of, turn


def waiting(bridge, agent, session, words, *, previous=None):
    folder = bridge.state_dir / "queue"
    folder.mkdir(parents=True, exist_ok=True)
    items = [{"id": f"q{i}", "session_id": session, "text": text, "created_at": "2026-01-01T10:00:00Z"}
             for i, text in enumerate(words)]
    (folder / f"{agent}.json").write_text(json.dumps({"paused": not previous, "items": items,
                                                      "runs": {session: previous} if previous else {}}))


def exercise(bridges, fakes, monkeypatch, action, delay):
    """Stop A inside tip_for, while chat_tip is getting a new session. Observe B at POST /v1/runs
    on the same monotonic clock for all paths. The fake's HTTP loop remains free throughout."""
    bridge = bridges.new()
    bridge.config["agents"]["coach"] = {"hermes_url": f"{fakes.hermes.url}/p/coach", "hermes_key": "k" * 32}
    waiting(bridge, "coach", "api_coach", ["A"])
    pushed = action in ("now", "two")
    if action != "direct":
        waiting(bridge, "wellness", SESSION, ["B", "Later"] if pushed else ["B"])
    hermes = fakes.hermes
    hermes.add_session("api_coach", [], agent="coach")
    hermes.add_session(SESSION, [])
    hermes.rounds = 1000
    bridge.start()
    resolved = bridge.get("/v1/threads/resolve", headers=AUTH, params={"agent": "coach", "session_id": "api_coach"})
    assert resolved.status_code == 200, resolved.text
    thread = thread_of(bridge)
    entering, release, started, finish = (threading.Event() for _ in range(4))
    handle = hermes.handle
    starts = []

    async def observe(seen):
        agent, path = split_agent(seen.path)
        if seen.method == "POST" and agent == "coach" and path == "/api/sessions":
            entering.set()
            await wait_flag(release)
        response = await handle(seen)
        if seen.method == "POST" and path == "/v1/runs" and response.status_code == 202:
            run = f"r{len(hermes.started)}"
            hermes.runs[run] = turn(run, finish, output="OK")
            if not agent:
                starts.append((time.monotonic(), not release.is_set()))
                started.set()
        return response

    monkeypatch.setattr(hermes, "handle", observe)
    # A conversation left behind by a shared-memory change, as after a restart.
    (bridge.state_dir / "agent_shared_memory.json").write_text('{"fresh":{"coach":"2099-01-01T00:00:00Z"}}')
    assert bridge.post("/v1/agents/coach/queue/resume", headers=AUTH).status_code == 200
    assert entering.wait(10), "A never reached session creation"
    timer = threading.Timer(delay, release.set)

    def ready():
        nonlocal beginning
        beginning = time.monotonic()
        timer.start()

    beginning = None
    barrier = threading.Barrier(2 if action == "two" else 1, action=ready)

    def request(_device):
        barrier.wait(timeout=10)
        if action == "direct":
            return bridge.post(f"/v1/threads/{thread}/messages", headers=AUTH,
                               json={"agent": "wellness", "client_id": uuid.uuid4().hex, "text": "B"})
        return bridge.post("/v1/agents/wellness/queue/" + ("q0/now" if pushed else "resume"), headers=AUTH)

    try:
        with ThreadPoolExecutor(max_workers=barrier.parties) as pool:
            answers = list(pool.map(request, range(barrier.parties)))
            assert started.wait(10), [r.text for r in answers]
            codes = sorted(r.status_code for r in answers)
            assert wait_until(lambda: len(hermes.started) >= 2)
            assert len(starts) == 1 and len(hermes.started) == 2 and not hermes.steers
            assert wait_until(lambda: len(hermes.event_requests) >= 2)
            assert len(hermes.event_requests) == 2
    finally:
        timer.cancel()
        release.set()
        finish.set()
    assert wait_until(lambda: queue(bridge)["running"] is None)
    snapshot = queue(bridge)
    assert texts(snapshot) == (["Later"] if pushed else []) and snapshot["paused"] == pushed
    when, independent = starts[0]
    return (when - beginning) * 1000, independent, codes


@pytest.mark.parametrize("action", ["direct", "resume", "now", "two"])
def test_a_slow_handover_does_not_hold_another_agent(bridges, fakes, monkeypatch, action):
    elapsed, independent, codes = exercise(bridges, fakes, monkeypatch, action, 2)
    assert independent, f"B waited for A's new session ({elapsed:.1f} ms, {codes})"
    assert codes == ([200, 404] if action == "two" else [200]), codes


def test_a_restart_checks_other_queues_while_a_run_is_unreachable(bridges, fakes, monkeypatch):
    """The periodic pass starts on boot. Whichever agent it picks first, it must also check the other."""
    bridge = bridges.new()
    bridge.config["agents"]["coach"] = {"hermes_url": f"{fakes.hermes.url}/p/coach", "hermes_key": "k" * 32}
    waiting(bridge, "coach", "api_coach", ["A"], previous="old_a")
    waiting(bridge, "wellness", SESSION, ["B"], previous="old_b")
    checked, release = set(), threading.Event()
    handle = fakes.hermes.handle

    async def observe(seen):
        _, path = split_agent(seen.path)
        if path in ("/v1/runs/old_a", "/v1/runs/old_b"):
            checked.add(path)
            await wait_flag(release)
        return await handle(seen)

    monkeypatch.setattr(fakes.hermes, "handle", observe)
    try:
        bridge.start()
        assert wait_until(lambda: len(checked) == 2, timeout=3), checked
    finally:
        release.set()
