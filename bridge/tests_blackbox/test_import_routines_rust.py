"""One's own Hermes sent into a place on the Rust engine: its routines (`cron/jobs.json`, which nothing read there) come
in at the end of the import (`bipbridge adopt`, installer/bipinstall/to_place.py), never at a place's start, never twice."""
import json
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge

PAST = "2026-12-01T07:00:00+01:00"


def job(id, name, schedule=None, **more):
    return {"id": id, "name": name, "prompt": f"Fais : {name}.", "enabled": True, "state": "scheduled", "deliver": "local",
            "schedule": schedule or {"kind": "cron", "expr": "0 7 * * *", "display": "0 7 * * *"},
            "repeat": {"times": None, "completed": 3}, "created_at": PAST, "next_run_at": PAST, **more}


JOBS = [
    job("a1", "Météo du matin", skills=["meteo"]),
    job("a2", "Relevé", {"kind": "interval", "minutes": 60}),
    job("a3", "Bilan", enabled=False, state="paused", paused_at=PAST, next_run_at=None),
    job("a4", "Même heure", timezone="Europe/Paris"),
    job("b1", "Bourse de Tokyo", timezone="Asia/Tokyo"),
    job("b2", "Sauvegarde", script="save.sh"),
    job("b3", "Rappel passé", {"kind": "once", "run_at": PAST}),
    job("c1", "Finie", enabled=False, state="completed", next_run_at=None),
]
SAID = {
    "fr": "Je n’ai pas pu reprendre ces routines : Bourse de Tokyo, Sauvegarde, Rappel passé.",
    "en": "I couldn’t bring over these routines: Bourse de Tokyo, Sauvegarde, Rappel passé.",
    "de": "Diese Routinen konnte ich nicht übernehmen: Bourse de Tokyo, Sauvegarde, Rappel passé.",
    "es": "No pude traer estas rutinas: Bourse de Tokyo, Sauvegarde, Rappel passé.",
    "nl": "Deze routines kon ik niet overnemen: Bourse de Tokyo, Sauvegarde, Rappel passé.",
}


@pytest.mark.parametrize("lang", list(SAID))
def test_the_routines_of_an_imported_hermes_come_with_it_once(bridges, lang):
    model = MockOpenAI(lambda body: {"content": "ok"}).start()

    def prepare(b):
        hub = b.config["agents"]["Wellness"]["hermes_url"].split("/p/")[0]
        b.config["hermes"].update(hub_url=hub, bin=str(bridges.fakebin / "hermes"))
        b.config["agents"]["Wellness"]["hermes_url"] = hub + "/p/wellness"
        b.config.setdefault("browser", {})["language"] = lang   # nothing else says the person's language yet

    try:
        bridge = _setup_rust_bridge(bridges, model.url, prepare=prepare)
        assert bridge.put("/v1/time/device", headers=AUTH, json={"time_zone": "Europe/Paris"}).status_code == 200
        file = Path(bridge.config["hermes"]["home"]) / "profiles" / "wellness" / "cron" / "jobs.json"
        file.parent.mkdir()
        file.write_text(json.dumps({"jobs": JOBS}))

        def routines():
            return {r["name"]: r for r in bridge.get("/v1/agents/wellness/routines", headers=AUTH).json()["jobs"]}

        def said():
            page = bridge.get("/v1/threads/main/timeline", headers=AUTH, params={"agent": "wellness"}).json()
            return [i["text"] for i in page["items"] if i.get("text")]

        # a place already in service: its start reads nothing of that file
        bridge.stop()
        bridge.start()
        assert not wait_until(routines, timeout=4) and said() == []
        # the end of an import
        done = bridge.cli("adopt")
        assert done.returncode == 0, done.stderr
        bridge.stop()
        bridge.start()
        came = routines()
        assert set(came) == {"Bilan", "Même heure", "Météo du matin", "Relevé"}, came
        assert {n: r["state"] for n, r in came.items()} == {"Bilan": "paused", "Même heure": "scheduled",
                                                            "Météo du matin": "scheduled", "Relevé": "scheduled"}
        assert came["Météo du matin"]["skills"] == ["meteo"] and came["Météo du matin"]["prompt"] == "Fais : Météo du matin."
        assert came["Météo du matin"]["next_run_at"][10:16] == "T07:00", came
        assert said() == [SAID[lang]]
        # nothing left at once for an hour gone by
        assert not wait_until(lambda: [r for r in routines().values() if r["state"] == "running"], timeout=4)
        assert not [c for c in model.calls if "Fais :" in json.dumps(c)]
        # never twice, whatever the person did since
        gone = bridge.delete(f"/v1/routines/{came['Relevé']['id']}", headers=AUTH)
        assert gone.status_code < 300, gone.text
        assert bridge.cli("adopt").returncode == 0
        assert set(routines()) == {"Bilan", "Même heure", "Météo du matin"} and said() == [SAID[lang]]
    finally:
        model.stop()
