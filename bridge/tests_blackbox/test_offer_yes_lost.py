"""« Oui » on an offer card that set no reminder and started nothing (09/12): an unasked reminder offer made at night,
answered later the way the iPhone answers it (ProactiveCards.approveBody: agent, run_id, choice, request_id), with a
bridge restart in between. The « Oui » must do what the card said (a one-time routine, listed with the agent's
routines) or say plainly that nothing was done; never a quiet « ✓ Oui »."""
import datetime
import json
import time
from zoneinfo import ZoneInfo

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, text_of
from bbkit.servers import wait_until
from test_offers import offer_cards
from test_plans import done, place, TOKEN


def night_zone():
    """A zone where it is about 02:30 now (the day's pass of 09/12 made its card at 02:30)."""
    hour = datetime.datetime.now(datetime.timezone.utc).hour
    offset = (2 - hour) % 24
    if offset > 14:
        offset -= 24
    # (Etc/GMT names are signed the other way round)
    return f"Etc/GMT{'-' if offset > 0 else '+'}{abs(offset)}" if offset else "Etc/GMT"


def at_night(bridges, fakes):
    bridge = place(bridges, fakes)
    zone = night_zone()
    assert bridge.patch("/v1/time", headers=AUTH, json={"auto": False, "time_zone": zone}).status_code == 200
    return bridge, ZoneInfo(zone)


def app_yes(bridge, card, agent="coach"):
    """POST /v1/approve as the iPhone sends it (ProactiveCards.approveBody)."""
    return bridge.post("/v1/approve", headers=AUTH, json={"agent": agent, "run_id": card["run_id"], "choice": "once",
                                                          "request_id": card.get("request_id")})


def jobs(bridge, agent="coach"):
    return bridge.get(f"/v1/agents/{agent}/routines", headers=AUTH).json()["jobs"]


def reminder_offer(zone, days=8):
    day = datetime.datetime.now(zone).date() + datetime.timedelta(days=days)
    return {"kind": "reminder", "label": "Je te mets un rappel pour le pyjama party de la crèche le 17/12 ?",
            "about": "Pyjama party", "params": {"at": f"{day.isoformat()}T08:00",
                                                "say": "Pyjama party à la crèche aujourd’hui."}}


def test_an_unasked_reminder_offer_made_at_night_is_set_by_yes_after_a_restart(bridges, fakes):
    bridge, zone = at_night(bridges, fakes)
    made = call(bridge, "offer_act", reminder_offer(zone), token=TOKEN)
    assert done(made), text_of(made)
    [card] = offer_cards(bridge)
    bridge.restart()
    yes = app_yes(bridge, card)
    assert yes.status_code == 200, yes.text
    body = yes.json()
    assert body["kind"] == "reminder" and body.get("routine"), body
    [job] = [j for j in jobs(bridge) if j["id"] == body["routine"]]
    assert job["say"] == "Pyjama party à la crèche aujourd’hui." and job["enabled"] and job["next_run_at"], job
    assert job["state"] == "scheduled", job
    assert job["schedule"]["kind"] == "once", job


def test_a_yes_to_an_offer_gone_meanwhile_says_so_and_never_answers_like_one_answered_elsewhere(bridges, fakes):
    """The card still on the phone, its offer gone on the bridge (expired, its moment passed): the « Oui » is a 410
    with a plain word, never the 404 « answered already » an app takes as answered on another device."""
    bridge, zone = at_night(bridges, fakes)
    made = call(bridge, "offer_act", reminder_offer(zone), token=TOKEN)
    assert done(made), text_of(made)
    [card] = offer_cards(bridge)
    bridge.stop()
    path = bridge.state_dir / "offers.json"
    kept = json.loads(path.read_text())
    for offer in kept["offers"]:
        offer["expires"] = time.time() - 1
    path.write_text(json.dumps(kept))
    bridge.start()
    give_token(bridge, "coach", TOKEN)
    assert wait_until(lambda: offer_cards(bridge) == [], timeout=20)
    yes = app_yes(bridge, card)
    assert yes.status_code == 410, (yes.status_code, yes.text)
    assert yes.json()["detail"]["code"] == "offer_passed", yes.text
    assert [j for j in jobs(bridge) if j.get("say") == "Pyjama party à la crèche aujourd’hui."] == []
    # answered once already (on another device): still the 404 apps fold quietly
    made = call(bridge, "offer_act", {**reminder_offer(zone, days=9), "about": "Dentiste",
                                      "label": "Je te mets un rappel pour le dentiste ?",
                                      "params": {**reminder_offer(zone, days=9)["params"], "say": "Dentiste à 15 h."}}, token=TOKEN)
    assert done(made), text_of(made)
    [card] = offer_cards(bridge)
    assert app_yes(bridge, card).status_code == 200
    assert app_yes(bridge, card).status_code == 404
