"""What the agent does now (turn_status.rs, docs/conversations.md §6.5b; Alex 16/11: « on attend 5-6 min et on sait
pas trop ce que l'agent essaye de faire »): an app that asks (`status=1`) gets one `turn.status` per change in the
run's stream, with a page's bare domain and never a call's arguments; an app that doesn't ask gets none, live or
replayed; on by default since 21/11, off with `[status] enabled = false`."""
import json

from bbkit.common import AUTH, read_sse, sse

from test_threads_send import SESSION, agent, send, user

CARD = "4970 1012 3456 7890"


def start(bridges, fakes, enabled):
    fakes.hermes.v0225 = True
    fakes.hermes.rounds = 1000
    fakes.hermes.add_session(SESSION, [user("Bonjour"), agent("Salut")], title="Bot Chat", last_active=10, started_at=1)
    change = (lambda c: c.update(status={"enabled": enabled})) if enabled is not None else None
    bridge = bridges.new(change=change).start()
    thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
    fakes.hermes.runs["r1"] = [
        sse("run.started", run_id="r1"),
        sse("tool.started", run_id="r1", tool="mcp__stealth__type_text", tool_call_id="a",
            preview=f"https://www.example-shop.fr/checkout/payment?card={CARD.replace(' ', '')} {CARD}"),
        sse("tool.completed", run_id="r1", tool="mcp__stealth__type_text", tool_call_id="a", duration=0.4, error=False),
        sse("message.delta", run_id="r1", delta="C'est fait."),
        sse("run.completed", run_id="r1", output="C'est fait.")]
    assert send(bridge, thread, "C5D00000-0000-4000-8000-0000000000F1", "Paie la commande").json()["state"] == "started"
    return bridge


def events(bridge, asked):
    params = {"agent": "wellness", **({"status": "1"} if asked else {})}
    with bridge.stream("GET", "/v1/runs/r1/events", params=params, headers=AUTH, timeout=30) as resp:
        assert resp.status_code == 200
        return read_sse(resp, timeout=60)


def test_an_app_that_asks_reads_what_the_agent_does_and_never_its_arguments(bridges, fakes):
    bridge = start(bridges, fakes, enabled=True)
    seen = events(bridge, asked=True)
    names = [name for name, _ in seen]
    statuses = [data for name, data in seen if name == "turn.status"]
    assert statuses, names
    first = statuses[0]
    assert names.index("turn.status") == names.index("tool.started") + 1, "right after the event that changed it"
    assert (first["state"], first["kind"], first["action"], first["site"]) == ("tool", "browser", "fill", "example-shop.fr")
    assert first["run_id"] == "r1" and first["v"] == 1 and first["since"] <= first["now"]
    # in the agent's language (this place's agent speaks English)
    assert first["text"] in ("On example-shop.fr: filling in a form", "Sur example-shop.fr : je remplis un formulaire")
    assert statuses[-1]["state"] == "model", "the model's turn again once the call ended"
    for status in statuses:
        # without its clocks: on 21/12 the time itself (1797890449) held the card's « 7890 »
        assert all(isinstance(status[clock], (int, float)) for clock in ("since", "started", "now")), status
        raw = json.dumps({k: v for k, v in status.items() if k not in ("since", "started", "now")}, ensure_ascii=False)
        assert "4970" not in raw and "7890" not in raw and "checkout" not in raw, raw


def test_an_app_that_does_not_ask_gets_none_live_or_replayed(bridges, fakes):
    bridge = start(bridges, fakes, enabled=True)
    assert "turn.status" not in [name for name, _ in events(bridge, asked=False)]
    # the same run asked for again (its replay): only the app that asks gets them
    assert "turn.status" in [name for name, _ in events(bridge, asked=True)]
    assert "turn.status" not in [name for name, _ in events(bridge, asked=False)]


def test_off_when_switched_off(bridges, fakes):
    bridge = start(bridges, fakes, enabled=False)
    assert "turn.status" not in [name for name, _ in events(bridge, asked=True)]


def test_on_by_default(bridges, fakes):
    """21/11: both apps read them since rc-1118 and the review's points before switching on are done."""
    bridge = start(bridges, fakes, enabled=None)
    assert "turn.status" in [name for name, _ in events(bridge, asked=True)]


def test_the_brake_route_answers_plainly(bridges, fakes):
    """« Continuer » / « Arrêter » on a loop (POST /v1/runs/{id}/brake): a run over or unknown is gone, an unknown
    action refused (the loop itself: runs.rs the_brakes_two_thirds_are_told_to_the_person_who_may_go_on_once_or_stop)."""
    bridge = start(bridges, fakes, enabled=True)
    events(bridge, asked=True)  # the run is over

    def post(run, action):
        return bridge.post(f"/v1/runs/{run}/brake", params={"agent": "wellness"}, headers=AUTH, json={"action": action})

    assert post("r1", "jump").status_code == 400
    assert post("r1", "continue").status_code == 404
    assert post("r9", "stop").status_code == 404
