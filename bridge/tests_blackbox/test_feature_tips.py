"""Features discovered over the first weeks (feature_tips.rs, Alex 2026-10-28): a moment noticed in the person's message
(the send route, its `text` and `kinds`) proposes the fitting feature once, as a hidden note for the agent and a
`bip-tip-` card « Essayer / Plus tard / Pas pour moi »; one a day, never at night, never in a routine's run, « Pas pour
moi » never again; the page `/v1/tips` with each feature's state, the costumes, the counts; a switch to turn it off."""
import json
import time

from bbkit.fakes import taken_notes, waiting_notes
from bbkit.common import AUTH, answered
from bbkit.mcp import call, give_token


def tips_file(bridge):
    return bridge.state_dir / "tips.json"


def tweak(bridge, **fields):
    """The bridge's tips state changed on disk (the clock can't be: quiet hours, the day of the last proposal)."""
    path = tips_file(bridge)
    state = json.loads(path.read_text()) if path.exists() else {"enabled": True}
    state.update(fields)
    path.write_text(json.dumps(state))


def quiet_hours(bridge, start, end):
    """The place's quiet hours (one setting with the Carnet's cards: notebook/ask.rs); the same hour twice: never."""
    done = bridge.patch("/v1/notebook/settings", headers=AUTH, json={"quiet": {"from": start, "to": end}})
    assert done.status_code == 200, done.text


def daytime(bridge):
    """Never quiet, no Friday podcast: the triggers alone."""
    quiet_hours(bridge, "03:00", "03:00")
    tweak(bridge, podcast_day=9)


def say(bridge, text, kinds=None, session="s1"):
    return waiting_notes(taken_notes(bridge, session=session, text=text, kinds=kinds or ()))


def tip_cards(bridge):
    items = bridge.get("/v1/approvals", headers=AUTH).json()["items"]
    return [i for i in items if i["run_id"].startswith("bip-tip-")]


def approve(bridge, card, choice):
    return bridge.post("/v1/approve", headers=AUTH, json={"agent": card["agent"], "run_id": card["run_id"],
                                                          "request_id": card["request_id"], "choice": choice})


def feature_of(view, id):
    return next(f for f in view["features"] if f["id"] == id)


def test_a_trip_proposes_the_project_agent_with_a_card(bridge):
    daytime(bridge)
    note = say(bridge, "On prépare un voyage à Lisbonne avec des amis")
    assert note.startswith("<!--bip:tip\n") and "project agent" in note and note.endswith("-->")
    cards = tip_cards(bridge)
    assert len(cards) == 1
    card = cards[0]
    assert card["choices"] == ["try", "later", "never"] and card["agent"] == "wellness"
    assert card["bip_tip"]["feature"] == "project" and card["bip_tip"]["action"] == {"kind": "message"}
    assert card["description"].startswith("Un agent pour un projet")
    assert "Lisbonne" not in tips_file(bridge).read_text(), "no content kept"
    done = approve(bridge, card, "try")
    assert done.status_code == 200
    assert done.json() == {"ok": True, "choice": "try", "feature": "project", "action": {"kind": "message"},
                           "costume": "beret"}
    assert approve(bridge, card, "try").status_code == 404
    logged = answered(bridge, "wellness")
    assert logged[-1]["topic"] == "tip" and logged[-1]["choice"] == "try"
    view = bridge.get("/v1/tips", headers=AUTH).json()
    assert feature_of(view, "project")["state"] == "tried"
    assert "beret" in view["costumes"]["unlocked"] and "chef" in view["costumes"]["locked"]
    assert view["stats"]["project"] == {"proposed": 1, "accepted": 1, "later": 0, "declined": 0, "tried": 1,
                                        "adopted": 0}
    # the agent is told on its next turn, the button named in its language (English: no language set)
    assert "« Try it »" in say(bridge, "merci")
    assert bridge.get("/v1/tips").status_code == 401


def test_one_a_day_and_later(bridge):
    daytime(bridge)
    assert "the vault" in say(bridge, "j'ai encore oublié mon mot de passe")
    card = tip_cards(bridge)[0]
    assert say(bridge, "voici ma facture", kinds=["pdf"]) is None   # noticed, waits: a card is there
    assert approve(bridge, card, "later").json() == {"ok": True, "choice": "later", "feature": "vault"}
    assert say(bridge, "merci") is None, "one a day"
    tweak(bridge, last_day="2000-01-01")   # the next day
    assert "Archives" in say(bridge, "salut")
    assert [c["bip_tip"]["feature"] for c in tip_cards(bridge)] == ["archives"]
    view = bridge.get("/v1/tips", headers=AUTH).json()
    assert feature_of(view, "vault")["later_until"] is not None and feature_of(view, "vault")["state"] == "proposed"


def test_quiet_hours_routines_and_busy_conversations_wait(bridge):
    import datetime
    now = datetime.datetime.now()
    hour = lambda d: (now + datetime.timedelta(hours=d)).strftime("%H:%M")
    quiet_hours(bridge, hour(-1), hour(1))   # night now
    tweak(bridge, podcast_day=9)
    assert say(bridge, "rappelle-moi d'appeler le garage") is None
    assert tip_cards(bridge) == []
    daytime(bridge)
    assert say(bridge, "rappelle-moi d'appeler le garage", session="cron_daily_20261028_080000") is None
    assert tip_cards(bridge) == []
    note = say(bridge, "ok")   # the moment noticed at night comes now
    assert "routine" in note


def test_never_again(bridge):
    daytime(bridge)
    say(bridge, "mon mot de passe Netflix")
    card = tip_cards(bridge)[0]
    assert approve(bridge, card, "never").json()["choice"] == "never"
    assert "never propose it again" in say(bridge, "ok")
    for _ in range(3):
        tweak(bridge, last_day="2000-01-01", calendar_done=[1, 2, 4, 7, 10, 14, 21, 28])
        assert say(bridge, "et mon mot de passe ?") is None
    view = bridge.get("/v1/tips", headers=AUTH).json()
    assert feature_of(view, "vault")["declined"] is True and view["stats"]["vault"]["declined"] == 1


def test_adoption_the_page_and_the_switch(bridge):
    daytime(bridge)
    assert bridge.post("/v1/tips/used", headers=AUTH, json={"feature": "carnet"}).json() == {"ok": True,
                                                                                            "costume": "apprendre"}
    assert feature_of(bridge.get("/v1/tips", headers=AUTH).json(), "carnet")["state"] == "tried"
    state = json.loads(tips_file(bridge).read_text())
    state["features"]["carnet"]["use_days"] = ["2026-01-01", "2026-01-02"]
    tips_file(bridge).write_text(json.dumps(state))
    bridge.post("/v1/tips/used", headers=AUTH, json={"feature": "carnet"})
    view = bridge.get("/v1/tips", headers=AUTH).json()
    assert feature_of(view, "carnet")["state"] == "adopted" and view["stats"]["carnet"]["adopted"] == 1
    assert bridge.post("/v1/tips/used", headers=AUTH, json={"feature": "nope"}).status_code == 422
    tried = bridge.post("/v1/tips/live/try", headers=AUTH).json()
    assert tried["action"] == {"kind": "open", "target": "live"} and tried["costume"] == "musique"
    assert bridge.post("/v1/tips/nope/try", headers=AUTH).status_code == 404
    # 1.2: no switch in the apps any more (on, and off stays off for who turned it off): its route is gone
    assert bridge.put("/v1/tips/settings", headers=AUTH, json={"enabled": False}).status_code in (404, 405)
    assert bridge.get("/v1/tips", headers=AUTH).json()["enabled"] is True


def test_a_plain_message_on_day_0(bridge):
    daytime(bridge)
    assert say(bridge, "Bonjour") is None   # day 0: nothing from the calendar
    view = bridge.get("/v1/tips", headers=AUTH).json()
    assert view["day"] == 0 and view["enabled"] is True and len(view["features"]) == 13


def test_what_the_carnet_has_near_a_message_comes_with_it_in_private_only(bridge):
    give_token(bridge)
    assert bridge.patch("/v1/notebook/settings", json={"language": "fr"}, headers=AUTH).status_code == 200
    call(bridge, "notebook_write", {"page": "Karim Benali", "kind": "person", "section": "tastes", "facts": ["Végétarien"]})
    asked = "Karim vient dîner, je fais quoi ?"
    assert "« Karim Benali »: Végétarien" in taken_notes(bridge, text=asked)
    assert "bip:carnet" not in taken_notes(bridge, text="merci")
    # the conversation shown read-only to others: nothing of the Carnet
    shares = {"probe": {"agent": "wellness", "ends": time.time() + 3600, "session": "s1"}}
    (bridge.state_dir / "read-shares.json").write_text(json.dumps({"shares": shares}))
    assert "bip:carnet" not in taken_notes(bridge, text=asked)
