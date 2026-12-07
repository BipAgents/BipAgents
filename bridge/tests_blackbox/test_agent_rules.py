"""« Entre tes agents » as rules (bridge-rs rules.rs, rules_live.rs; Alex 21/11, piste A): the screen and its small
changes (1.2: « Isoler »), a new account's defaults, the migration at start, and two households agreeing way by way — a home (reached
only through its own long poll, family_relay.rs) and a place — each bridge telling the other its side (`POST
/family/rules`, signed with the link's own key), a proposal a card in the other person's Boîte, and their agents
asking each other with the bridge's message_agent through both bridges (`POST /family/ask`), never Bot Mode."""
import json
import os

from bbkit.common import AUTH, set_links
from bbkit.servers import wait_until
from test_family_relay import RECEIVED, echo, households, install, named
from test_households_and_peers import agent_token, ask_agent


def screen(bridge):
    answer = bridge.get("/v1/agent-rules", headers=AUTH)
    assert answer.status_code == 200, answer.text
    return answer.json()


def links(view):
    return {(l["from"], l["to"]) for l in view["effective"]["links"]}


def rule_cards(bridge):
    items = bridge.get("/v1/approvals", headers=AUTH).json()["items"]
    return [i for i in items if i["run_id"].startswith("bip-rules-")]


def test_a_new_account_s_agents_read_and_write_each_other(bridges, fakes):
    """1.2: a place's own agents read and write each other by default, the next ones too; nothing to tick."""
    bridge = bridges.new("alex").start()
    view = screen(bridge)
    assert (view["version"], view["isolated"], view["family_talks"]) == (2, [], False)
    assert oct(os.stat(bridge.state_dir / "agent-rules.json").st_mode & 0o777) == "0o600"


def test_isolate_and_what_is_gone_with_1_2(bridges, fakes):
    def change(c):
        c["agents"] = {a.title(): {"hermes_url": f"{fakes.hermes.url}/p/{a}", "hermes_key": f"{a}-key-" + "x" * 24}
                       for a in ("vie", "budget", "compta")}
    bridge = bridges.new("alex", change=change).start()
    view = screen(bridge)
    assert len(links(view)) == 6
    view = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "compta", "on": True}).json()
    assert links(view) == {("vie", "budget"), ("budget", "vie")} and view["isolated"] == ["compta"]
    assert {(r["reader"], r["source"]) for r in view["effective"]["reads"]} <= {("vie", "budget"), ("budget", "vie")}
    assert bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "nobody", "on": True}).status_code == 400
    for gone in ("/v1/agent-rules/write", "/v1/agent-rules/pairs", "/v1/agent-rules/aside", "/v1/agent-links",
                 "/v1/agent-shares"):
        assert bridge.put(gone, headers=AUTH, json={"mode": "all"}).status_code in (404, 405), gone


def test_the_rules_of_1_1_become_version_2_once_at_start(bridges, fakes):
    """What the person chose stays: « à l'écart » isolated; an agent with no link under « Certains » is not isolated
    any more (« Isoler », the one switch, Alex 30/11: isolated would cut its private tools too, review R2), so the
    person's agents open to each other as 1.2 does."""
    def change(c):
        c["agents"] = {a.title(): {"hermes_url": f"{fakes.hermes.url}/p/{a}", "hermes_key": f"{a}-key-" + "x" * 24}
                       for a in ("vie", "wellness", "budget", "compta")}
    bridge = bridges.new("alex", change=change)
    bridge.state_dir.mkdir(parents=True, exist_ok=True)
    before = {"version": 1, "write": "some", "pairs": [["vie", "wellness"]], "read": "none", "aside": ["compta"]}
    (bridge.state_dir / "agent-rules.json").write_text(json.dumps(before))
    bridge.start()
    view = screen(bridge)
    assert view["isolated"] == ["compta"]
    assert links(view) == {(a, b) for a in ("vie", "wellness", "budget") for b in ("vie", "wellness", "budget") if a != b}
    made = json.loads((bridge.state_dir / "agent-rules.json").read_text())
    assert made["version"] == 2 and "pairs" not in made and made["migrated"]["to"] == 2
    assert "agent rules: version 2" in bridge.log_tail(20000)
    text = (bridge.state_dir / "agent-rules.json").read_text()
    bridge.stop()
    bridge.start()
    assert (bridge.state_dir / "agent-rules.json").read_text() == text


def test_a_home_and_a_place_agree_way_by_way_through_the_relay(bridges, fakes):
    fakes.hermes.override = echo
    home = install(bridges, fakes, "alex", ["vie", "budget"], place=False)
    place = install(bridges, fakes, "chi", ["cuisine"], place=True)
    named(home, "Alex")
    named(place, "Chi")
    invitation = place.post("/v1/family/invite", headers=AUTH).json()
    joined = home.post("/v1/family/join", headers=AUTH, json={"url": invitation["url"], "code": invitation["code"]})
    assert joined.status_code == 200 and households(home)["chi"]["pull"] is True
    assert wait_until(lambda: sorted(a["id"] for a in screen(place)["households"][0]["agents"]) == ["budget", "vie"],
                      timeout=20), place.log_tail()

    # Chi opens her Cuisine to Alex's agents: « en attente d'Alex » until he answers his card, through his long poll
    set_in = place.put("/v1/agent-rules/households/alex", headers=AUTH,
                       json={"way": "in", "mode": "only", "agents": ["cuisine"]})
    assert set_in.status_code == 200, set_in.text
    assert set_in.json()["households"][0]["in"]["state"] == "waiting"
    assert wait_until(lambda: rule_cards(home), timeout=20), home.log_tail()
    [card] = rule_cards(home)
    assert card["description"] == "Chi opens their agent Cuisine to your agents"  # an English place
    assert card["bip_rules"]["way"] == "out" and card["bip_rules"]["agents"] == [{"id": "cuisine", "name": "Cuisine"}]
    assert screen(home)["households"][0]["out"]["state"] == "proposed"
    # « D'accord »: both agree; Alex's Vie asks Cuisine with the bridge's message_agent, its answer back in the same call
    answered = home.post("/v1/approve", headers=AUTH, json={"agent": card["agent"], "run_id": card["run_id"], "choice": "once"})
    assert answered.status_code == 200, answered.text
    assert rule_cards(home) == []
    view = screen(home)
    assert view["households"][0]["out"]["state"] == "agreed"
    assert {("vie", "cuisine__chi"), ("budget", "cuisine__chi")} <= links(view)
    assert wait_until(lambda: screen(place)["households"][0]["in"]["state"] == "agreed", timeout=20)
    vie = agent_token(home, "vie")
    text, failed = ask_agent(home, vie, "bip/cuisine__chi", "on mange quoi ?")
    assert not failed and "Cuisine (Chi) (bip/cuisine__chi) answered:" in text, text
    path, body = [r for r in RECEIVED if r[0].endswith("/v1/runs")][-1]
    assert path == "/p/cuisine/v1/runs" and body["guest_turn"], body
    assert body["input"].endswith("Message from Vie (Alex) (@vie__alex): on mange quoi ?"), body["input"]
    # no Bot Mode anywhere, on both sides
    for bridge in (home, place):
        peers = bridge.state_dir / "peers.json"
        assert not peers.exists() or json.loads(peers.read_text()).get("tokens", {}) == {}

    # Chi proposes her agents write to Alex's Vie; he says « Non merci »: she sees it, nothing works that way
    place.put("/v1/agent-rules/households/alex", headers=AUTH, json={"way": "out", "mode": "only", "agents": ["vie"]})
    assert wait_until(lambda: rule_cards(home), timeout=20), home.log_tail()
    [card] = rule_cards(home)
    assert card["description"] == "Chi suggests their agents write to your agent Vie"
    assert home.post("/v1/approve", headers=AUTH, json={"agent": card["agent"], "run_id": card["run_id"],
                                                        "choice": "deny"}).status_code == 200
    assert wait_until(lambda: screen(place)["households"][0]["out"]["state"] == "declined", timeout=20)
    cuisine = agent_token(place, "cuisine")
    sent = len(RECEIVED)
    text, failed = ask_agent(place, cuisine, "bip/vie__alex", "coucou")
    assert failed and "hasn't let you write to Vie (Alex)" in text and len(RECEIVED) == sent, text

    # a side not signed with the link's own key is refused
    key = households(home)["chi"]["key_out"]
    forged = place.post("/family/rules", headers={"Authorization": f"Bearer {key}"},
                        json={"rules": {"v": 1, "from_you": {"mode": "all"}, "to_you": {"mode": "all"}}})
    assert forged.status_code == 403, forged.text
    # unlinked: the rules go with the link
    assert place.delete("/v1/family/alex", headers=AUTH).status_code == 204
    assert screen(place)["households"] == []
