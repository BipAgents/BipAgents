"""Agents an agent makes ask the person nothing (Alex 07/12, Android 1.2: « À chaque fois que je fais créer un agent
par Bip, l'agent s'ouvre et je dois valider ou pas les outils de web search… S'il en crée plein, il reste dans Bip »).

A « Créer X » card's agent has its first tools on before its first turn, whatever the card listed: the web search
always, its kind's tiles that need nothing (guide_team.rs `base_tiles`). One agent made alone is opened by the apps
(`open`); a second card of the same agent's tapped in a row, or one while others still wait, keeps the person in
Bip's conversation, the agents made together named there (`together`)."""
from bbkit.common import AUTH
from bbkit.mcp import call, give_token, text_of
from bbkit.servers import wait_until
from test_agent_create import GUIDE_TOKEN
from test_guide import place


def bip(bridge):
    made = bridge.post("/v1/guide/create-agent", headers=AUTH, json={"lang": "fr"}).json()["agent"]["id"]
    give_token(bridge, made, GUIDE_TOKEN)
    return made


def card(bridge, name, **fields):
    made = call(bridge, "propose_agent", {"kind": "daily", "name": name, "role": f"Le {name.lower()}", "for": "me",
                                          **fields}, token=GUIDE_TOKEN)
    assert not made["isError"], text_of(made)
    return next(p for p in bridge.get("/v1/guide", headers=AUTH).json()["proposals"] if p.get("name") == name)


def accept(bridge, proposal):
    accepted = bridge.post(f"/v1/guide/proposals/{proposal['id']}/accept", headers=AUTH, json={"lang": "fr"})
    assert accepted.status_code == 201, accepted.text
    return accepted.json()


def enabled(bridge, agent):
    """The toolsets the bridge turned on for `agent` with `hermes tools enable`."""
    return {name for argv in bridge.commands.of("hermes") if argv[:4] == ["-p", agent, "tools", "enable"]
            for name in argv[4:] if not name.startswith("--") and name != "api_server"}


def test_one_card_alone_is_opened_with_its_web_search_on_whatever_the_card_listed(bridges, fakes):
    bridge, _ = place(bridges, fakes, agents=("coach",))
    bip(bridge)
    out = accept(bridge, card(bridge, "Voyages"))   # no tools listed by Bip
    agent = out["agent"]["id"]
    assert out["open"] is True and out["together"] == [{"id": agent, "name": "Voyages"}]
    # the daily kind's tiles that need nothing, set before its first turn: the web search first
    assert wait_until(lambda: {"web", "memory"} <= enabled(bridge, agent), timeout=30), \
        (bridge.commands.of("hermes"), bridge.log_tail())
    assert not enabled(bridge, agent) & {"browser", "file"}, "nothing that needs the person's OK"


def test_several_cards_keep_the_person_with_bip_and_name_the_agents_made(bridges, fakes):
    bridge, _ = place(bridges, fakes, agents=("coach",))
    bip(bridge)
    # (one card per kind: a card of the same kind takes the place of the one before, guide.rs `key_of`)
    budget, courses, sport = card(bridge, "Budget", kind="finance"), card(bridge, "Courses", kind="home"), \
        card(bridge, "Sport", kind="wellness")
    first = accept(bridge, budget)
    # the others still wait: not opened
    assert first["open"] is False and [a["name"] for a in first["together"]] == ["Budget"]
    second = accept(bridge, courses)
    assert second["open"] is False and [a["name"] for a in second["together"]] == ["Budget", "Courses"]
    # the last one, none waiting any more: made together with the two before, not opened either
    third = accept(bridge, sport)
    assert third["open"] is False
    assert [a["id"] for a in third["together"]] == [first["agent"]["id"], second["agent"]["id"], third["agent"]["id"]]
    # a tap again answers the same (its answer kept)
    again = bridge.post(f"/v1/guide/proposals/{sport['id']}/accept", headers=AUTH, json={"lang": "fr"})
    assert again.status_code in (200, 201) and again.json()["open"] is False
    # each has its web search on, the wellness one too (its kind doesn't list it)
    for out in (first, second, third):
        agent = out["agent"]["id"]
        assert wait_until(lambda: "web" in enabled(bridge, agent), timeout=30), bridge.commands.of("hermes")
