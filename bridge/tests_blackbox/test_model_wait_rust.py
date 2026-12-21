"""Model waits and failure notices through a real Rust turn, with a loopback model."""
import json
import time

import pytest

from bbkit.common import AUTH, read_sse
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send


def turn(bridge, thread, text):
    sent = send(bridge, thread, "model-wait-test", text).json()
    run = sent["run_id"]
    with bridge.stream("GET", f"/v1/runs/{run}/events?agent=wellness", headers=AUTH, timeout=120) as response:
        return run, read_sse(response)


@pytest.mark.slow
def test_home_model_can_read_for_ninety_seconds_without_replay(bridges):
    def answer(_):
        time.sleep(90)
        return {"content": "Ready."}

    model = MockOpenAI(answer).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url)
        thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        _, events = turn(bridge, thread, "Please read this.")
        assert [d["output"] for k, d in events if k == "run.completed"] == ["Ready."]
        assert sum(bool(call.get("stream")) for call in model.calls) == 1
    finally:
        model.stop()


def test_failed_model_turn_has_a_safe_warning_and_a_persistent_notice(bridges):
    model = MockOpenAI(lambda _: {"http_status": 503}).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url)
        thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        run, events = turn(bridge, thread, "Bonjour, peux-tu préparer mon rapport privé ZX4815 pour demain ?")
        line = "Ton modèle n’a pas pu répondre. Réessaie."
        assert [d["error"] for k, d in events if k == "run.failed"] == [line]
        notices = [i["notice"] for i in page(bridge, thread)["items"] if i["kind"] == "notice"]
        assert [n["text"] for n in notices if n["code"] == "failed_turn"] == [line]
        warnings = [e for e in bridge.logged("agent turn failed") if e["run_id"] == run]
        assert len(warnings) == 1
        entry = warnings[0]
        assert entry["level"] == "warning" and entry["agent"] == "wellness"
        assert entry["reason"] == "model_http" and entry["http_status"] == 503
        assert entry["duration_ms"] > 0
        assert "ZX4815" not in json.dumps(entry) and "test-key" not in json.dumps(entry)
    finally:
        model.stop()


@pytest.mark.parametrize("status,expected", [
    (401, "La clé d’IA de ton agent est refusée."),
    (402, "Plus de crédit d’IA pour l’instant."),
    (413, "Conversation trop longue. Commence-en une nouvelle."),
])
def test_permanent_failure_notice_after_reload(bridges, status, expected):
    model = MockOpenAI(lambda _: {"http_status": status}).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url)
        thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        _, events = turn(bridge, thread, "Bonjour, peux-tu préparer mon rapport pour demain ?")
        assert any(k == "run.failed" for k, _ in events)
        notices = [i["notice"] for i in page(bridge, thread)["items"] if i["kind"] == "notice"]
        assert [n["text"] for n in notices if n["code"] == "failed_turn"] == [expected]
    finally:
        model.stop()
