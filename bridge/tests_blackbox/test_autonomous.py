"""« Ce que tes agents font tout seuls » (`GET /v1/autonomous`, bridge-rs/src/autonomous.rs): every agent's routines
(the bridge's own, routines.rs: each Hermes' jobs moved after confirmed removal), background tasks and mailbox scans
(jobs.rs) and connectors on a mechanical schedule (connectors.rs) in one list, grouped (schedule / on_change / now),
with a plain state, the last and next run, the cost fields and the actions."""
import json
import time

from starlette.responses import JSONResponse

from bbkit.common import AUTH
from bbkit.hermes_jobs import HermesJobs, listed
from bbkit.servers import wait_until

COACH_KEY = "hermes-coach-key-xyz"
WELLNESS_TRANSFER = ("GET", "GET", "DELETE j1", "GET", "GET", "DELETE j2", "GET")
ROUTINES = [
    {"id": "j1", "name": "Point du lundi", "prompt": "Fais le point sur ma semaine", "state": "scheduled",
     "enabled": True, "schedule": {"kind": "cron", "expr": "0 8 * * 1"}, "schedule_display": "0 8 * * 1",
     "next_run_at": "2026-11-02T08:00:00+00:00", "last_run_at": "2026-10-26T08:00:00+00:00", "last_status": "ok"},
    {"id": "j2", "name": "Eau", "prompt": "Rappelle-moi de boire", "state": "paused", "enabled": False,
     "schedule": {"kind": "interval", "minutes": 120}},
]


def seeded(bridges, fakes):
    bridge = bridges.new()
    bridge.config["agents"]["coach"] = {"display_name": "Coach", "hermes_url": f"{fakes.hermes.url}/p/coach",
                                        "hermes_key": COACH_KEY}
    fakes.hermes.keys["coach"] = COACH_KEY
    now = time.time()
    jobs = bridge.state_dir / "jobs"
    jobs.mkdir(parents=True, exist_ok=True)
    tasks = {
        "t0000000000a1": {"state": "proposed", "title": "Écoles du quartier", "created": now - 60,
                          "max_tokens": 300_000, "proposed_by": "agent"},
        "t0000000000a2": {"state": "done", "title": "Vieux rapport", "created": now - 9 * 86400,
                          "finished": now - 8 * 86400},
        "t0000000000a3": {"state": "done", "title": "Comparatif vélos", "created": now - 7200, "finished": now - 3600,
                          "tokens": {"input": 120_000, "output": 4_000, "cached": 0}, "max_tokens": 1_000_000},
    }
    for job_id, fields in tasks.items():
        job = {"id": job_id, "kind": "task", "agent": "wellness", "prompt": "…", "tokens": {"input": 0, "output": 0},
               **fields}
        (jobs / f"{job_id}.json").write_text(json.dumps(job))
    folder = bridge.state_dir / "connectors"
    folder.mkdir(parents=True, exist_ok=True)
    garmin = {"id": "c1", "name": "Garmin", "slug": "garmin", "status": "approved", "enabled": True,
              "last_scheduled": now - 600, "schedule": {"when": "daily 07:00", "mechanical": True, "tool": "sync"},
              "last_run": {"at": "2026-10-27T07:00:00+00:00", "ok": False, "message": "Le service n'a pas répondu à temps.",
                           "via": "schedule"}}
    manual = {"id": "c2", "name": "Strava", "slug": "strava", "status": "approved", "enabled": True}
    (folder / "connectors.json").write_text(json.dumps({"agents": {"coach": [garmin, manual]}}))

    source = HermesJobs(ROUTINES)

    def hermes(seen):
        if seen.path == "/p/coach/api/jobs":
            return JSONResponse({"error": "down"}, status_code=503)
        return source(seen)

    fakes.hermes.override = hermes
    bridge.start()
    assert wait_until(lambda: len(listed(bridge)) == 2 and fakes.hermes.seen("/p/coach/api/jobs", "GET"), timeout=15)
    assert source.rows == []
    assert source.listings == [ROUTINES, ROUTINES, ROUTINES[1:], ROUTINES[1:], []]
    source.check(fakes.hermes, *WELLNESS_TRANSFER)
    return bridge, source


def test_one_list_of_what_the_agents_do_on_their_own(bridges, fakes):
    bridge, source = seeded(bridges, fakes)
    answer = bridge.get("/v1/autonomous", headers=AUTH)
    assert answer.status_code == 200, answer.text
    body = answer.json()
    # 1.2 (Alex 28/11): « Routines et veilleurs », without « En ce moment » (the tasks are invisible), without
    # « Validé pour toi » nor any budget
    assert body["groups"] == ["schedule", "on_change"]
    assert "unreachable" not in body   # the routines are the bridge's: none « as last seen »
    assert not {"approved", "budgets_eur", "budgets_tokens"} & set(body), body.keys()
    items = {i["id"]: i for i in body["items"]}
    assert set(items) == {"routine:wellness:j1", "routine:wellness:j2", "connector:coach:c1"}
    # a 1.1 proposal nobody can start any more: forgotten at the start (jobs.rs `forget_shown_tasks`)
    assert not (bridge.state_dir / "jobs" / "t0000000000a1.json").exists()
    monday = items["routine:wellness:j1"]
    assert (monday["kind"], monday["group"], monday["state"], monday["main_action"]) == \
        ("routine", "schedule", "active", "pause")
    # `shown`: its words ready to show, in its agent's language (schedule_words.rs, 25/11)
    assert monday["when"] == {"kind": "weekly", "weekday": 1, "hour": 8, "minute": 0, "text": "Le lundi à 8\u00a0h",
                              "shown": "Every Monday at 8:00 AM"}
    assert monday["last_run"]["ok"] is True and monday["next_run"] > 0 and monday["cost"] is None
    assert monday["actions"] == ["pause", "run", "delete", "open"] and monday["ref"] == "j1"
    water = items["routine:wellness:j2"]
    assert (water["state"], water["main_action"], water["when"]["text"]) == ("paused", "resume", "Toutes les 2 h")
    garmin = items["connector:coach:c1"]
    assert (garmin["state"], garmin["when"]["text"], garmin["cost"]) == ("active", "Chaque jour à 7\u00a0h", {"ai": False})
    assert garmin["last_run"]["ok"] is False and "pas répondu" in garmin["last_run"]["error"]
    assert garmin["next_run"] > time.time() - 600
    # groups in order: the schedules first, then what wakes on a change
    groups = [i["group"] for i in body["items"]]
    assert groups == sorted(groups, key=["schedule", "on_change"].index)
    # Listing locally must not touch the two jobs again, including the paused one.
    source.check(fakes.hermes, *WELLNESS_TRANSFER)


def test_an_agent_s_routines_once_its_hermes_answers_and_after(bridges, fakes):
    bridge, source = seeded(bridges, fakes)
    coach_jobs = [{"id": "k1", "name": "Séance du jour", "enabled": True, "prompt": "La séance", "schedule": "0 7 * * *"}]
    coach = HermesJobs(coach_jobs, "/p/coach", COACH_KEY)
    coach.check(fakes.hermes, "GET")
    assert listed(bridge, "coach") == []

    def hermes(seen):
        return coach(seen) if seen.path.startswith("/p/coach/") else source(seen)

    fakes.hermes.override = hermes   # its Hermes back: its jobs move at the next look
    assert wait_until(lambda: listed(bridge, "coach"), timeout=90)
    [moved] = listed(bridge, "coach")
    assert (moved["id"], moved["agent"]) == ("k1", "coach")
    assert coach.rows == [] and coach.listings == [coach_jobs, coach_jobs, []]
    coach.check(fakes.hermes, "GET", "GET", "GET", "DELETE k1", "GET")
    source.check(fakes.hermes, *WELLNESS_TRANSFER)
    first = bridge.get("/v1/autonomous", headers=AUTH, params={"agent": "coach"}).json()
    assert {i["id"] for i in first["items"]} == {"routine:coach:k1", "connector:coach:c1"}
    assert first["items"][0]["when"]["text"] in ("Chaque jour à 7\u00a0h",)

    def down(seen):
        if seen.path.startswith("/p/coach/"):
            return JSONResponse({"error": "asleep"}, status_code=502)
        return None

    fakes.hermes.override = down   # asleep: its routines are the bridge's, listed as they are
    again = bridge.get("/v1/autonomous", headers=AUTH, params={"agent": "coach"}).json()
    assert "routine:coach:k1" in {i["id"] for i in again["items"]}
    coach.check(fakes.hermes, "GET", "GET", "GET", "DELETE k1", "GET")
    assert bridge.get("/v1/autonomous", headers=AUTH, params={"agent": "nobody"}).status_code == 404
    assert bridge.get("/v1/autonomous").status_code == 401


def test_a_connector_run_now_needs_its_schedule(bridges, fakes):
    bridge, _ = seeded(bridges, fakes)
    no_schedule = bridge.post("/v1/agents/coach/connectors/c2/run", headers=AUTH)
    assert no_schedule.status_code == 409 and no_schedule.json()["detail"]["code"] == "no_schedule"
    assert bridge.post("/v1/agents/coach/connectors/zz/run", headers=AUTH).status_code == 404
    off = bridge.patch("/v1/agents/coach/connectors/c1", headers=AUTH, json={"enabled": False})
    assert off.status_code == 200
    paused = bridge.post("/v1/agents/coach/connectors/c1/run", headers=AUTH)
    assert paused.status_code == 409 and paused.json()["detail"]["code"] == "not_running"
    row = next(i for i in bridge.get("/v1/autonomous", headers=AUTH).json()["items"] if i["id"] == "connector:coach:c1")
    assert (row["state"], row["main_action"], row["next_run"]) == ("paused", "resume", None)
