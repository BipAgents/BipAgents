"""Black-box test for 1.2.2 podcast-offline bridge status:
When Hermes `/v1/capabilities` times out (> 5 s) DURING an active turn on that agent (e.g. long podcast),
`GET /v1/status?agent=<name>` reports `{"ok": true, "busy": true}` (NOT `ok: false`).
When NO run is active and `/v1/capabilities` times out (> 5 s), `GET /v1/status?agent=<name>` reports
`{"ok": false, "error": "TimeoutError"}`.
"""
from __future__ import annotations

import threading

from bbkit.common import AUTH
from bbkit.fakes import CLOSE, sse
from bbkit.servers import wait_until


def test_status_reports_busy_not_offline_when_capabilities_times_out_during_active_run(bridges, fakes):
    bridge = bridges.new().start()
    gate = threading.Event()

    # The first run created by FakeHermes gets id "r1"; hold its SSE stream open until `gate` is set.
    fakes.hermes.runs["r1"] = [
        sse("run.started", run_id="r1"),
        gate,
        sse("assistant.delta", run_id="r1", delta="Podcast prêt."),
        sse("run.completed", run_id="r1", output="Podcast prêt."),
        CLOSE,
    ]

    main = bridge.get("/v1/threads/main", params={"agent": "wellness"}, headers=AUTH).json()
    main_id = main["id"]
    sent = bridge.post(
        f"/v1/threads/{main_id}/messages",
        headers=AUTH,
        json={"agent": "wellness", "client_id": "c-busy-status-1", "text": "Fais-moi un podcast"},
    )
    assert sent.status_code in (200, 201, 202), sent.text
    assert wait_until(lambda: "r1" in fakes.hermes.started and len(fakes.hermes.event_requests) >= 1, timeout=10.0)

    try:
        # 1. Slow Hermes (> 5 s capabilities timeout) DURING an active run -> ok: true, busy: true!
        fakes.hermes.capabilities_delay[""] = 6.5
        r_busy = bridge.get("/v1/status", params={"agent": "wellness"}, headers=AUTH, timeout=15.0)
        assert r_busy.status_code == 200, r_busy.text
        entry = r_busy.json()["agents"]["wellness"]
        assert entry.get("ok") is True, f"expected ok=true while busy, got {entry}"
        assert entry.get("busy") is True, f"expected busy=true during active run timeout, got {entry}"
    finally:
        gate.set()

    # Wait for the active run to finish cleanly on the bridge, then verify the SAME > 5 s
    # capabilities timeout when IDLE reports ok: false, error: TimeoutError.
    def _idle_timeout():
        r_idle = bridge.get("/v1/status", params={"agent": "wellness"}, headers=AUTH, timeout=15.0)
        if r_idle.status_code != 200:
            return False
        idle_entry = r_idle.json()["agents"]["wellness"]
        return idle_entry.get("ok") is False and idle_entry.get("error") == "TimeoutError"

    assert wait_until(_idle_timeout, timeout=20.0), "idle capabilities timeout did not report ok=false/TimeoutError"
