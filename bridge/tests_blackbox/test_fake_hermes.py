"""Run admission in the black-box Hermes stand-in."""
import httpx


def test_replaying_a_run_start_returns_the_same_run(fakes):
    hermes = fakes.hermes
    with httpx.Client(base_url=hermes.url, trust_env=False) as client:
        def start(agent="vie", key="one", text="Hello"):
            headers = {"Idempotency-Key": key} if key else {}
            return client.post(f"/p/{agent}/v1/runs", headers=headers, json={"input": text, "session_id": "s1"})

        hermes.start_busy = 1
        assert start().status_code == 429
        first = start()
        replay = start()
        assert first.status_code == replay.status_code == 202
        assert "Idempotency-Replayed" not in first.headers and replay.headers["Idempotency-Replayed"] == "true"
        assert first.json() == replay.json() and list(hermes.started) == [first.json()["run_id"]]
        assert start(text="Another request").status_code == 409
        assert len(hermes.started) == 1
        for response in (start(agent="coach"), start(key="two"), start(key=None), start(key=None)):
            assert response.status_code == 202 and "Idempotency-Replayed" not in response.headers
        assert len(hermes.started) == 5
