"""What only informs, said at once (Alex 29/11: « Il m'a demandé 2 fois la même chose en 2 jours… Il devrait juste me
dire : la semaine prochaine, pour ton événement, il va faire beau »; bridge-rs/src/plans/offers.rs `direct`,
offer_ideas.rs `only_informs`; contracts/offers `direct`). An offer that changes nothing, sends nothing and pays
nothing (the weather, a travel time, a simple search) makes no card: in a turn, the agent is told to do it now and say
it; from a day's pass, the bridge starts that one turn itself and its reply comes as the agent's own message. The card
stays for what acts (a reminder, the calendar, a page, a draft, a basket). The day's limits hold for both, and the same
thing is never said twice in 14 days, whatever its words or its tool. An agent other people talk to says nothing of
its own. A fake Hermes and a fake model only."""
import threading
import time

from bbkit.common import AUTH, sse
from bbkit.mcp import call, give_token, not_done, rpc, text_of
from bbkit.servers import wait_until
from test_agent_proactive import own_and_project
from test_offers import kinds, offer_cards
from test_plans import done, place, TOKEN
from test_smart_offers import add, look, page_offer, passes, smart_place, talk

#: Told at once by the pass's turn (the fake Hermes' answer).
TOLD = "Samedi prochain, pour l'anniversaire de Léa, il fera beau : 18 °C."


def weather(label="Je regarde la météo pour l'anniversaire de Léa ?", topic="Anniversaire Léa", tool="web_search", **extra):
    """(the web search: the test's agent has its « Météo » off; the weather's own tool is offer_ideas::tests')"""
    return {"label": label, "topic": topic, "prompt": "Regarde la météo de samedi prochain à Lyon pour l'anniversaire de Léa.",
            "uses": [{"tool": tool}], **extra}


def persons_turn(bridge, fakes, run, session):
    """A turn of the person's own conversation, held open until the gate is set: the calls in it are « asked »."""
    gate = threading.Event()
    fakes.hermes.runs[run] = [sse("tool.started", run_id=run, tool="mcp_bipagents_offer_act", preview="x"),
                              gate, sse("run.completed", run_id=run, output="D'accord.")]
    assert bridge.post("/v1/watch", headers=AUTH, json={"agent": "coach", "run_id": run, "session_id": session}).status_code == 200
    assert wait_until(lambda: fakes.hermes.seen(f"/p/coach/v1/runs/{run}/events"))
    time.sleep(0.3)
    return gate


def card_pushes(fakes):
    return [p for p in fakes.apns.payloads() if str(p.get("r", "")).startswith("bip-offer-")]


def test_what_only_informs_makes_no_card_the_agent_does_it_now_and_says_it(bridges, fakes):
    bridge = smart_place(bridges, fakes)
    gate = persons_turn(bridge, fakes, "run_w", "api_w")
    try:
        told = call(bridge, "offer_act", weather(), token=TOKEN, session="api_w")
        assert not told["isError"], text_of(told)
        said = text_of(told)
        assert said.startswith("No card") and "Do it now, in this reply" in said and "Don't ask" in said, said
        assert "Regarde la météo de samedi prochain" in said, said
        # a web search or a route the same: no card
        assert text_of(call(bridge, "offer_act", weather(label="Je cherche le trajet jusqu'au restaurant ?",
                                                         topic="Restaurant samedi", tool="web_extract"),
                            token=TOKEN, session="api_w")).startswith("No card")
        # what acts keeps its card (and the reply's two are taken: a third is refused)
        third = call(bridge, "offer_act", page_offer(), token=TOKEN, session="api_w")
        assert not_done(third) and "two offers per reply" in text_of(third), text_of(third)
    finally:
        gate.set()
    assert offer_cards(bridge) == [] and card_pushes(fakes) == []
    # unasked (another conversation's turn: a routine's): what acts is a card
    assert done(call(bridge, "offer_act", page_offer(), token=TOKEN, session="api_later"))
    assert len(offer_cards(bridge)) == 1
    # the same thing again, said otherwise and by another tool: never said twice in 14 days
    again = call(bridge, "offer_act", weather(label="Tu veux la météo pour l'anniversaire ?", topic="Météo anniversaire",
                                              tool="web_search"), token=TOKEN, session="api_later")
    assert not_done(again) and "in the last 14 days" in text_of(again), text_of(again)
    # no text of it kept
    kept = (bridge.state_dir / "offers.json").read_text()
    assert "Léa" not in kept and "météo" not in kept and "anniversaire" not in kept


def test_a_pass_s_idea_that_only_informs_is_told_as_the_agent_s_own_message(bridges, fakes):
    bridge = smart_place(bridges, fakes, gap_hours=0)
    assert look(bridge) == []
    add(fakes, "s1", talk(3, words="C'est l'anniversaire de Léa samedi prochain à Lyon"))
    fakes.model.idea_lines = [dict(weather(), conversation="c1")]
    fakes.hermes.run_output = TOLD
    [run] = look(bridge)
    assert (run["reason"], run["placed"], run["told"]) == ("told", False, True), run
    # no card, no card's push: its one turn, in the conversation it is about, with what to say and how
    assert offer_cards(bridge) == [] and card_pushes(fakes) == []

    def turns():
        return [(rid, r) for rid, r in fakes.hermes.started.items() if "Nobody asked" in (r["input"] or "")]
    assert wait_until(turns, timeout=20)
    [(rid, turn)] = turns()
    assert turn["session_id"] == "s1", turn
    note = turn["input"]
    assert "Regarde la météo de samedi prochain à Lyon" in note and "one or two short lines" in note, note
    assert "no question, no offer" in note and "[SILENT]" in note, note
    # its reply is the agent's own message there, pushed as one
    assert wait_until(lambda: [p for p in fakes.apns.payloads() if p.get("r") == rid], timeout=30)
    # the next pass with the same, said otherwise and by another tool: not told again
    add(fakes, "s1", talk(3, words="C'est l'anniversaire de Léa samedi prochain à Lyon") + talk(3, words="On sera dix"))
    fakes.model.idea_lines = [dict(weather(label="Tu veux la météo pour l'anniversaire ?", topic="Météo anniversaire",
                                           tool="web_search"), conversation="c1")]
    [run] = look(bridge)
    assert (run["reason"], run["refused"], run["told"]) == ("refused", 1, False), run
    time.sleep(1)
    assert len(turns()) == 1 and len(passes(fakes)) == 2


def test_what_only_informs_keeps_the_day_s_limits_and_is_never_held_by_a_card(bridges, fakes):
    bridge = smart_place(bridges, fakes)
    # unasked (a routine's turn, a watcher's…): a card waiting holds another card, never a message that only informs
    assert done(call(bridge, "offer_act", page_offer(), token=TOKEN, session="api_routine"))
    told = call(bridge, "offer_act", weather(), token=TOKEN, session="api_routine")
    assert text_of(told).startswith("No card"), text_of(told)
    # two things of its own a day, cards and messages together
    third = call(bridge, "offer_act", weather(label="Je regarde la météo pour le marché ?", topic="Marché dimanche"),
                 token=TOKEN, session="api_routine")
    assert not_done(third) and "Not more before tomorrow" in text_of(third), text_of(third)


def test_the_old_route_and_search_offers_are_gone_what_acts_stays(bridges, fakes):
    bridge = place(bridges, fakes)
    listed = kinds(bridge)
    assert "search" not in listed and "route" not in listed and "page" in listed, listed
    for kind, spec in (("search", {"kind": "search", "label": "Je regarde les hôtels ?", "about": "Lisbonne",
                                   "prompt": "Cherche 3 hôtels près de Baixa. Ne réserve rien."}),
                       ("route", {"kind": "route", "label": "Je cherche le trajet ?", "about": "Dentiste",
                                  "params": {"to": "Cabinet du Dr Martin", "mode": "walking"}})):
        refused = call(bridge, "offer_act", spec, token=TOKEN)
        assert not_done(refused) and "only informs" in text_of(refused), (kind, text_of(refused))
    assert offer_cards(bridge) == []
    assert done(call(bridge, "offer_act", {"kind": "page", "label": "Je te fais la liste de bagages ?", "about": "Lisbonne",
                                           "prompt": "Fais une page avec la liste de bagages pour Lisbonne."}, token=TOKEN))
    assert len(offer_cards(bridge)) == 1


def test_an_agent_other_people_talk_to_tells_nothing_of_its_own(bridges, fakes):
    bridge, project = own_and_project(bridges, fakes)
    token = "project-token-0123456789abcdefghijkl"
    give_token(bridge, project, token)
    # its tool is not listed, and a call is closed before any card or any word of its own
    assert "offer_act" not in [t["name"] for t in rpc(bridge, "tools/list", token=token).json()["result"]["tools"]]
    refused = call(bridge, "offer_act", weather(), token=token)
    assert not_done(refused) and "project agent" in text_of(refused), text_of(refused)
    assert offer_cards(bridge, project) == [] and fakes.hermes.started == {}
