"""« Trouver une date » as a card of the conversation (1.2, passation-pro/liste-1-2.md, 29/11): the Boîte is gone, so
each step that waits for the person is a card of the bridge (`bip-meet-<id>-<state>`, meet.rs `pending_items`) in the
main conversation of a personal agent, answered through `/v1/approve` (`once` with the slots ticked, `deny`), the next
step a new card, the one answered kept answered; the slots only cross as before, and the date reaches the calendar."""
from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_households_and_peers import household
from test_rooms_family_followups import calendar, day, meets


def main_of(bridge, agent, fakes):
    fakes.hermes.v0225 = True
    fakes.hermes.add_session("api_main", [{"role": "user", "content": "Bonjour"}, {"role": "assistant", "content": "Salut"}],
                             title="Bot Chat", last_active=10, started_at=1, agent=agent)
    answer = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": agent})
    assert answer.status_code == 200, answer.text
    return answer.json()["id"]


def timeline(bridge, agent, main):
    answer = bridge.get(f"/v1/threads/{main}/timeline", headers=AUTH, params={"agent": agent})
    assert answer.status_code == 200, answer.text
    return answer.json()


def meet_cards(bridge, agent, main):
    return [a for a in timeline(bridge, agent, main)["pending"]["approvals"] or [] if a["run_id"].startswith("bip-meet-")]


def card_of(bridge, agent, main, state):
    def found():
        return [c for c in meet_cards(bridge, agent, main) if c["bip_meet"]["state"] == state]

    assert wait_until(found, timeout=10), f"a {state} card in {agent}'s main conversation: {meet_cards(bridge, agent, main)}"
    return found()[0]


def approve(bridge, card, choice, slots=None):
    body = {"agent": card["agent"], "run_id": card["run_id"], "request_id": card["request_id"], "choice": choice}
    if slots is not None:
        body["slots"] = slots
    return bridge.post("/v1/approve", headers=AUTH, json=body)


def test_finding_a_date_is_a_card_in_the_conversation_from_the_slots_to_the_calendar(bridges, fakes):
    a = household(bridges, fakes, "alex", ["vie"])
    b = household(bridges, fakes, "lea", ["cuisine"])
    assert a.put("/v1/family/name", headers=AUTH, json={"name": "Alex"}).status_code == 200
    assert b.put("/v1/family/name", headers=AUTH, json={"name": "Léa"}).status_code == 200
    invitation = a.post("/v1/family/invite", headers=AUTH).json()
    assert b.post("/v1/family/join", headers=AUTH, json={"url": invitation["url"], "code": invitation["code"]}).status_code == 200
    calendar(a, [])
    calendar(b, [])
    a_main, b_main = main_of(a, "vie", fakes), main_of(b, "cuisine", fakes)

    # Alex's draft (the app's « Trouver une date avec… »): a card in Vie's main conversation, nothing sent yet
    draft = a.post("/v1/meet", headers=AUTH, json={"household": "Léa", "title": "Dîner", "from": day(3), "to": day(5),
                                                    "part": "evening", "minutes": 120}).json()
    card = card_of(a, "vie", a_main, "draft")
    assert card["run_id"] == f"bip-meet-{draft['id']}-draft" and card["agent"] == "vie", card
    assert card["choices"] == ["once", "deny"] and card["bip_meet"]["offered"] == draft["offered"], card
    assert card["command"] == "Dîner · Léa", card
    assert meets(b) == []
    # a slot not offered is refused, nothing moves
    assert approve(a, card, "once", [f"{day(20)}T19:00:00+00:00"]).status_code == 422
    sent = approve(a, card, "once", draft["offered"][:2])
    assert sent.status_code == 200, sent.text
    assert sent.json()["meet"]["state"] == "sent"
    assert wait_until(lambda: not meet_cards(a, "vie", a_main), timeout=10), "the step answered: no card waits"
    answered = [i for i in timeline(a, "vie", a_main)["items"]
                if i["kind"] == "approval" and i["approval"]["run_id"] == card["run_id"]]
    assert answered and answered[0]["approval"]["choice"] == "once", "kept answered where it was asked"
    # answered again (another device): gone
    assert approve(a, card, "once", draft["offered"][:1]).status_code == 404

    # Léa: a card in Cuisine's main conversation, she ticks one
    offered = card_of(b, "cuisine", b_main, "offered")
    assert offered["bip_meet"]["role"] == "guest" and offered["bip_meet"]["offered"] == draft["offered"][:2], offered
    assert approve(b, offered, "once", draft["offered"][1:2]).status_code == 200

    # Alex keeps the date both have
    common = card_of(a, "vie", a_main, "answered")
    assert common["bip_meet"]["common"] == draft["offered"][1:2], common
    assert approve(a, common, "once", draft["offered"][1:2]).status_code == 200

    # Léa says yes: booked on both sides, asked to her phone's calendar
    asked = card_of(b, "cuisine", b_main, "asked")
    assert approve(b, asked, "once").status_code == 200
    assert meets(b)[0]["state"] == "booked" and meets(b)[0]["booked"] is True
    assert wait_until(lambda: meets(a)[0]["state"] == "booked", timeout=10)
    assert not meet_cards(b, "cuisine", b_main)

    # « Non merci » on a card declines, and the other side is told
    again = a.post("/v1/meet", headers=AUTH, json={"household": "lea", "title": "Ciné", "from": day(6), "to": day(7)}).json()
    assert approve(a, card_of(a, "vie", a_main, "draft"), "once", again["offered"][:1]).status_code == 200
    assert approve(b, card_of(b, "cuisine", b_main, "offered"), "deny").status_code == 200
    assert [x["state"] for x in meets(a) if x["id"] == again["id"]] == ["refused"]
    assert not meet_cards(b, "cuisine", b_main)
