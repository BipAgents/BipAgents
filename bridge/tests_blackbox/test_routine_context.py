"""What the bridge posts in a conversation under the agent's name reaches the agent (posted.rs, Alex 08/12: « quand une
routine tourne, l'agent ne l'a pas dans son contexte… quand tu lui réponds par rapport à la routine, il ne comprend
pas »; his « C'est fait pour IONOS Cloud » answered a reminder his agent had never seen, so it guessed). A routine's
report lands as a Boîte message where its reports go; the person's next message there carries it, once, as a hidden
note saying who posted it (never as the person's words); another conversation never gets it."""
import threading
import time

from starlette.responses import JSONResponse

from bbkit.common import AUTH, boite_items, sse
from bbkit.fakes import CLOSE, taken_notes
from bbkit.servers import wait_until

TOKEN = "c" * 64
NOW = "2026-12-08T08:00:00.000Z"


def started_bridge(bridges, fakes):
    fakes.hermes.add_session("api_main", [{"role": "user", "content": "Bonjour"},
                                          {"role": "assistant", "content": "Bonjour !"}], title="Bot Chat")
    bridge = bridges.new()
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", "[]", NOW, NOW))])
    bridge.start()
    fakes.hermes.rounds = 1
    return bridge


def app_routine(bridge, name, prompt):
    made = bridge.post("/v1/agents/wellness/routines", headers=AUTH,
                       json={"name": name, "schedule": "every day at 7:00", "prompt": prompt})
    assert made.status_code == 200, made.text
    return made.json()["job"]


def run_routine(bridge, fakes, job, output):
    """Runs it now with `output` as its report; back once its Boîte message is there."""
    fakes.hermes.run_output = output
    assert bridge.post(f"/v1/routines/{job['id']}/run", headers=AUTH).status_code == 200
    assert wait_until(lambda: [i for i in boite_items(bridge) if i["text"] == output], timeout=20), boite_items(bridge)
    return [i for i in boite_items(bridge) if i["text"] == output][0]


def test_a_routines_reminder_reaches_the_agent_with_the_persons_answer_once(bridges, fakes):
    """An app's routine (no conversation of its own) reports in the main conversation (« Bot Chat »): the person's
    « décale-le à 10 h » carries it, said as posted by the routine; the next message no more."""
    bridge = started_bridge(bridges, fakes)
    job = app_routine(bridge, "Dentiste", "Rappelle-moi le dentiste.")
    item = run_routine(bridge, fakes, job, "Rappel : rendez-vous dentiste demain 9 h")
    assert item["session_id"] == "api_main"
    notes = taken_notes(bridge, session="api_main", text="décale-le à 10 h")
    assert notes.count("Rappel : rendez-vous dentiste demain 9 h") == 1, notes
    assert "<!--bip:posted" in notes and "posted by your routine « Dentiste »" in notes, notes
    assert "not written by your person, never their words" in notes
    # given once: never twice
    again = taken_notes(bridge, session="api_main", text="merci")
    assert "dentiste" not in again and "bip:posted" not in again, again


def test_two_routines_both_in_one_note_in_their_order(bridges, fakes):
    bridge = started_bridge(bridges, fakes)
    renew = app_routine(bridge, "Renouvellements", "Rappelle-moi ce qui expire.")
    weather = app_routine(bridge, "Météo", "Dis-moi la météo.")
    run_routine(bridge, fakes, renew, "Rappel : renouveler IONOS Cloud avant vendredi.")
    run_routine(bridge, fakes, weather, "Soleil toute la journée, 18 °C.")
    notes = taken_notes(bridge, session="api_main", text="C'est fait pour IONOS Cloud.")
    assert notes.count("<!--bip:posted") == 1, notes
    assert notes.count("Rappel : renouveler IONOS Cloud avant vendredi.") == 1
    assert notes.count("Soleil toute la journée, 18 °C.") == 1
    assert notes.index("« Renouvellements »") < notes.index("« Météo »"), notes


def test_a_report_posted_while_a_turn_runs_waits_for_the_next_message(bridges, fakes):
    """Alex's sequence (08/12): the reminder lands while the agent works on something else; that turn is never told
    it as if the person had said it (no steer); the person's next message carries it, said as the routine's."""
    bridge = started_bridge(bridges, fakes)
    job = app_routine(bridge, "Renouvellements", "Rappelle-moi ce qui expire.")
    gate = threading.Event()
    fakes.hermes.runs["r1"] = [sse("tool.started", run_id="r1", tool="web_search", preview="x"), gate,
                               sse("run.completed", run_id="r1", output="Voilà les trains."), CLOSE]
    sent = bridge.post("/v1/threads/main/messages", headers=AUTH,
                       json={"agent": "wellness", "client_id": "C1A2B3C4D5", "text": "Trouve-moi un train pour Lyon"})
    assert sent.status_code == 200 and sent.json()["state"] == "started", sent.text
    steers = len(fakes.hermes.steers)
    run_routine(bridge, fakes, job, "Rappel : renouveler IONOS Cloud avant vendredi.")
    time.sleep(0.5)
    assert len(fakes.hermes.steers) == steers   # never pushed into the turn going on
    assert "IONOS" not in fakes.hermes.started["r1"]["input"]
    gate.set()
    assert wait_until(lambda: bridge.get("/v1/threads/main/timeline", headers=AUTH, params={"agent": "wellness"})
                      .json()["pending"].get("run") is None, timeout=30)
    notes = taken_notes(bridge, session="api_main", text="C'est fait pour IONOS Cloud.")
    assert notes.count("Rappel : renouveler IONOS Cloud avant vendredi.") == 1, notes
    assert "posted by your routine « Renouvellements »" in notes


def test_a_routine_made_in_a_conversation_tells_that_one_only_once(bridges, fakes):
    """A routine made in conversation « Carnet » reports there: a message in the main conversation carries nothing,
    one in « Carnet » carries it once (no second copy from the old routine recap)."""
    fakes.hermes.add_session("api_c", [{"role": "user", "content": "Corrige le Carnet ce soir"}], title="Carnet")
    jobs = [{"id": "j1", "name": "Réparer le Carnet", "prompt": "Corrige le Carnet.", "enabled": True,
             "state": "scheduled", "schedule": {"kind": "cron", "expr": "0 23 * * *"}, "origin_session_id": "api_c",
             "repeat": {"times": None, "completed": 0}}]

    def hermes(seen):
        if seen.path == "/api/jobs" and seen.method == "GET":
            return JSONResponse({"jobs": jobs})
        if seen.path == "/api/jobs/j1" and seen.method == "DELETE":
            return JSONResponse({"ok": True})
        return None

    fakes.hermes.override = hermes
    bridge = started_bridge(bridges, fakes)
    assert wait_until(lambda: bridge.get("/v1/agents/wellness/routines", headers=AUTH).json()["jobs"], timeout=15)
    item = run_routine(bridge, fakes, {"id": "j1"}, "J'ai corrigé 12 fiches du Carnet.")
    assert item["session_id"] == "api_c"
    elsewhere = taken_notes(bridge, session="api_main", text="Bonjour")
    assert "12 fiches" not in elsewhere, elsewhere
    there = taken_notes(bridge, session="api_c", text="Lesquelles ?")
    assert there.count("J'ai corrigé 12 fiches du Carnet.") == 1, there
    assert "bip:routine\nMeanwhile" not in there


def test_in_a_conversation_shared_read_only_the_owner_still_gets_it_once(bridges, fakes):
    """« Partager en lecture »: friends read, only the person writes; her message there carries what was posted."""
    from test_read_shares import FakeGuichet
    guichet = FakeGuichet().start()
    try:
        bridge = started_bridge(bridges, fakes)
        made = bridge.post("/v1/read-shares", headers=AUTH, json={
            "agent": "wellness", "session": "api_main", "title": "Bot Chat", "from": "Alex",
            "share": "share0123456789abcdef", "writer": "writer-token-0123456789", "guichet": guichet.url,
            "ends": time.time() + 30 * 86400})
        assert made.status_code == 200, made.text
        job = app_routine(bridge, "Dentiste", "Rappelle-moi le dentiste.")
        run_routine(bridge, fakes, job, "Rappel : rendez-vous dentiste demain 9 h")
        notes = taken_notes(bridge, session="api_main", text="décale-le à 10 h")
        assert notes.count("Rappel : rendez-vous dentiste demain 9 h") == 1, notes
    finally:
        guichet.stop()
