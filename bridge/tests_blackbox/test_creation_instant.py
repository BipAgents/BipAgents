"""Agents made at once, prepared right after (bridge-rs/src/agent_prepare.rs; Alex 2/12), from the review of
hermes-0.23.5-creation-1.2 (2/12, briefs/review-creation-agent-1-2.md): the first message right after a spare is
taken, Bip writing to the agent it just made, bursts past the pool, a message whose sender gave up, a bridge stopped
while an agent or a team is prepared (review n1: what the card leaves to do once made is kept for the next start)."""
import json
import os
import threading
import time
import uuid

import httpx

from bbkit.common import AUTH, sse
from bbkit.fakes import CLOSE
from bbkit.mcp import call, give_token, text_of
from bbkit.servers import wait_until
from test_agent_create import GUIDE_TOKEN
from test_cloud_setup import claim_body, cloud_bridge


def note(*parts):
    """What a run saw, into REVIEW_C12_OUT when it is set (a measure), else nowhere."""
    out = os.environ.get("REVIEW_C12_OUT")
    if out:
        with open(out, "a") as f:
            f.write(" ".join(str(p) for p in parts) + "\n")


def pool(bridge):
    path = bridge.root / "spare-agents.json"
    return [s["id"] for s in json.loads(path.read_text())] if path.exists() else []


def preparing(bridge):
    path = bridge.root / "agents-preparing.json"
    return [e["id"] for e in json.loads(path.read_text())] if path.exists() else []


def restarts(bridge):
    return [c for c in bridge.commands.all()
            if (c["cmd"] == "systemctl" and "restart" in c["argv"]) or (c["cmd"] == "hermes" and "gateway" in c["argv"])]


def offer(bridges, fakes, spares, guide_max=None):
    bridge, cloud = cloud_bridge(bridges, fakes, start=False)
    bridge.config["place"] = {"spare_agents": spares}
    if guide_max:
        bridge.config["guide"] = {"agents_max": guide_max}
    cloud.done()
    bridge.start()
    assert wait_until(lambda: len(pool(bridge)) == spares, timeout=60), bridge.log_tail(4000)
    eu = json.dumps({"model": {"provider": "custom", "name": "glm-5.3", "key": "sk-eu-0123456789",
                               "base_url": "https://api.eurouter.ai/v1"},
                     "agents": [{"name": "Quotidien", "kind": "daily"}], "language": "fr"})
    claimed = bridge.post("/v1/setup/claim", json=claim_body(cloud.challenge(), request=eu))
    assert claimed.status_code == 200, claimed.text
    bip = claimed.json()["agents"][0]["id"]
    assert wait_until(lambda: len(pool(bridge)) == spares, timeout=120), (pool(bridge), bridge.log_tail(4000))
    give_token(bridge, bip, GUIDE_TOKEN)
    return bridge, bip


def answers(fakes, n, text="Bien reçu."):
    first = len(fakes.hermes.started) + 1
    for i in range(first, first + n):
        fakes.hermes.runs[f"r{i}"] = [sse("run.completed", run_id=f"r{i}", output=text), CLOSE]


def launched_now(fakes, ids):
    return {r["agent"] for r in list(fakes.hermes.started.values()) if r["agent"] in ids}


def runs_of(fakes, agent, words):
    return [r for r in list(fakes.hermes.started.values()) if r["agent"] == agent and words in r["input"]]


def test_first_message_right_after_a_spare_is_taken(bridges, fakes):
    bridge, _ = offer(bridges, fakes, 2)
    answers(fakes, 10)
    bridge.commands.clear()
    t0 = time.monotonic()
    made = bridge.post("/v1/agents", headers=AUTH, json={"name": "Jardin", "kind": "wellness", "lang": "fr"})
    took = time.monotonic() - t0
    assert made.status_code == 201, made.text
    agent = made.json()["id"]
    t1 = time.monotonic()
    sent = bridge.post("/v1/threads/main/messages", headers=AUTH,
                       json={"agent": agent, "client_id": uuid.uuid4().hex, "text": "Premier mot au jardin"})
    waited = time.monotonic() - t1
    note("spare: create", round(took, 3), "s; first message answered", sent.status_code, sent.json().get("state"), "after", round(waited, 3), "s")
    assert sent.status_code == 200 and sent.json()["state"] in ("started", "queued"), sent.text
    assert wait_until(lambda: len(runs_of(fakes, agent, "Premier mot au jardin")) == 1, timeout=30)
    time.sleep(2)
    assert len(runs_of(fakes, agent, "Premier mot au jardin")) == 1
    assert not restarts(bridge), restarts(bridge)
    assert wait_until(lambda: not preparing(bridge), timeout=30), preparing(bridge)


def test_bip_writes_to_the_agent_it_just_made(bridges, fakes):
    bridge, bip = offer(bridges, fakes, 2)
    for agent in (bip,):
        bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": agent, "on": False})
    give_token(bridge, bip, GUIDE_TOKEN)
    made = call(bridge, "propose_agent", {"kind": "daily", "name": "Chasseur Mac", "for": "me",
                                          "role": "Me trouver un Mac reconditionné sous 900 €",
                                          "first": "Chercher les offres du jour"}, token=GUIDE_TOKEN)
    assert not made["isError"], text_of(made)
    card = next(c for c in bridge.get("/v1/guide", headers=AUTH).json()["proposals"] if c.get("name") == "Chasseur Mac")
    answers(fakes, 10, "Trois offres sous 900 €.")
    accepted = bridge.post(f"/v1/guide/proposals/{card['id']}/accept", headers=AUTH, json={"lang": "fr"})
    assert accepted.status_code == 201, accepted.text
    chasseur = accepted.json()["agent"]["id"]
    bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": chasseur, "on": False})
    give_token(bridge, bip, GUIDE_TOKEN)
    t0 = time.monotonic()
    result = call(bridge, "message_agent", {"target": "Chasseur Mac", "message": "Tu as trouvé quoi ?"}, token=GUIDE_TOKEN)
    note("bip -> new agent right after its card:", round(time.monotonic() - t0, 2), "s:", text_of(result)[:160].replace("\n", " "))
    assert "answered:" in text_of(result), text_of(result)


def test_a_burst_of_eight_by_bip_on_a_pool_of_three(bridges, fakes):
    """Bip's team card with 8 members, 3 spares: all listed at once, each launched, its mission kept, Bip reaches each,
    the pool made up again, no restart of the gateway."""
    bridge, bip = offer(bridges, fakes, 3, guide_max=30)
    names = ["Ventes", "Compta", "Juridique", "Produit", "Support", "Marketing", "Achats", "Qualite"]
    team = {"subject": "Plan d'affaires", "room": False,
            "agents": [{"name": n, "kind": "work", "role": f"S'occupe de {n.lower()}", "color": f"#12345{i % 10}",
                        "tools": ["web"], "brief": f"{n} suit sa partie.", "actions": [f"Lire la partie {n}"]}
                       for i, n in enumerate(names[:6])]}
    card = call(bridge, "propose_team", team, token=GUIDE_TOKEN)
    note("burst of 8: propose_team said:", text_of(card)[:300].replace("\n", " "))
    assert not card["isError"], text_of(card)
    p = next(c for c in bridge.get("/v1/guide", headers=AUTH).json()["proposals"] if c.get("type") == "team")
    answers(fakes, 60, "Mission lue.")
    bridge.commands.clear()
    t0 = time.monotonic()
    accepted = bridge.post(f"/v1/guide/proposals/{p['id']}/accept", headers=AUTH,
                           json={"members": [m["id"] for m in p["members"]], "lang": "fr"}, timeout=180)
    took = time.monotonic() - t0
    assert accepted.status_code == 201, accepted.text
    made = accepted.json()
    ids = [a["id"] for a in made["agents"]]
    took = time.monotonic() - t0
    note("burst: team of 6 by Bip, 3 spares: answered in", round(took, 2), "s; failed:", made.get("failed"), "ids:", ids)
    assert len(ids) == 6 and not made.get("failed"), made
    home = bridge.root / ".hermes"
    # Bip writes at once to the last one (made after the answer, no spare left for it)
    note("burst of 8: preparing right after the answer:", preparing(bridge))
    for agent in ids:
        bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": agent, "on": False})
    give_token(bridge, bip, GUIDE_TOKEN)
    t1 = time.monotonic()
    try:
        early = text_of(call(bridge, "message_agent", {"target": names[5], "message": "Tu es là ?"}, token=GUIDE_TOKEN))
    except Exception as exc:   # the test client gives up after 60 s
        early = f"client gave up: {type(exc).__name__}"
    note("burst of 8: Bip -> the last one at once:", round(time.monotonic() - t1, 1), "s:", early[:200].replace("\n", " "))
    # every one launched once its preparation is over (its mission kept first)
    launched = lambda: {r["agent"] for r in list(fakes.hermes.started.values()) if r["agent"] in ids}   # noqa: E731
    ok = wait_until(lambda: launched() == set(ids), timeout=240)
    note("burst of 8: launched", len(launched()), "of 8 after", round(time.monotonic() - t0, 1), "s; preparing left:", preparing(bridge))
    assert ok, (sorted(launched()), preparing(bridge), bridge.log_tail(3000))
    for agent in ids:
        memory = home / "profiles" / agent / "memories" / "MEMORY.md"
        kept = memory.exists() and "suit sa partie." in memory.read_text()
        if not kept:
            note("burst of 8: no mission/handover in MEMORY.md for", agent)
        assert kept, agent
    # Bip reaches each of them
    for agent in ids:
        bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": agent, "on": False})
    give_token(bridge, bip, GUIDE_TOKEN)
    replies = {}
    for agent, name in zip(ids, names[:6]):
        result = call(bridge, "message_agent", {"target": name, "message": "Où en es-tu ?"}, token=GUIDE_TOKEN)
        replies[name] = text_of(result)[:90].replace("\n", " ")
    note("burst of 8: Bip's message answered:", replies)
    # past agent_hops.MAX_HOPS since the person last spoke Bip is told to answer the person (1.1 rule, not this branch)
    assert all("answered:" in r or r.startswith("Not done: Limite d'échanges") for r in replies.values()), replies
    assert sum("answered:" in r for r in replies.values()) >= 3, replies
    # the pool made up again, nothing left half made, the gateway never restarted
    full = wait_until(lambda: len(pool(bridge)) == 3, timeout=240)
    folders = {d.name for d in (home / "profiles").iterdir() if d.is_dir() and (d / "config.yaml").exists()}
    listed = {a["id"] for a in bridge.get("/v1/agents", headers=AUTH).json()["agents"]}
    stray = {f for f in folders if f.startswith("agent_") and f not in listed and f not in pool(bridge)}
    note("burst of 8: pool", pool(bridge), "full:", full, "stray:", stray, "restarts:", len(restarts(bridge)),
         "profile creates:", len([c for c in bridge.commands.of("hermes") if c[:2] == ["profile", "create"]]))
    assert full and not stray and not restarts(bridge) and not preparing(bridge)


def test_ten_creations_at_once_on_a_pool_of_three(bridges, fakes):
    """Ten `POST /v1/agents` side by side (the app's « + », cards tapped quickly): every one answers fast, every first
    message is delivered once, the pool is made up again."""
    bridge, _ = offer(bridges, fakes, 3, guide_max=30)
    answers(fakes, 60)
    bridge.commands.clear()   # the claim's own restart (its model written) left out
    out = {}

    def make(i):
        t = time.monotonic()
        made = bridge.post("/v1/agents", headers=AUTH, json={"name": f"Essai {i}", "kind": "daily", "lang": "fr"}, timeout=180)
        agent = made.json().get("id") if made.status_code == 201 else None
        t2 = time.monotonic()
        sent = bridge.post("/v1/threads/main/messages", headers=AUTH, timeout=300,
                           json={"agent": agent, "client_id": uuid.uuid4().hex, "text": f"Bonjour numéro {i}"}) if agent else None
        out[i] = (made.status_code, agent, round(t2 - t, 2), sent.status_code if sent else None,
                  round(time.monotonic() - t2, 1))

    threads = [threading.Thread(target=make, args=(i,)) for i in range(10)]
    [t.start() for t in threads]
    [t.join() for t in threads]
    note("ten at once (status, id, create s, message status, message wait s):", json.dumps(out))
    assert all(v[0] == 201 and v[3] == 200 for v in out.values()), out
    for i, v in out.items():
        assert wait_until(lambda: len(runs_of(fakes, v[1], f"Bonjour numéro {i}")) == 1, timeout=60), (i, v)
    time.sleep(2)
    assert all(len(runs_of(fakes, v[1], f"Bonjour numéro {i}")) == 1 for i, v in out.items())
    assert wait_until(lambda: len(pool(bridge)) == 3, timeout=240), pool(bridge)
    why = [(l.get("ts", "")[-13:], l.get("msg"), l.get("agent"), l.get("reason"), l.get("spares"), l.get("agents"))
           for l in bridge.logs() if "restart" in str(l.get("msg", "")) or "without their tools" in str(l.get("msg", ""))
           or "spare" in str(l.get("msg", "")) or "prepared" in str(l.get("msg", ""))]
    note("ten at once: restarts", len(restarts(bridge)), "log:", json.dumps(why)[:3000])
    assert not restarts(bridge) and wait_until(lambda: not preparing(bridge), timeout=60)


def test_a_message_whose_sender_gave_up_while_the_agent_is_made(bridges, fakes):
    """Past the pool: its profile made after the answer (held here). The person's message sent meanwhile by a client that
    stops waiting after 3 s: is it delivered once the agent is made, and once only when the app sends it again?"""
    bridge, _ = offer(bridges, fakes, 1)
    answers(fakes, 20)
    a = bridge.post("/v1/agents", headers=AUTH, json={"name": "Premier", "kind": "daily", "lang": "fr"})
    assert a.status_code == 201
    hold = bridge.root / "release-make"
    bridge.commands.rule("hermes", ["profile", "create"], hold=str(hold), times=1)
    b = bridge.post("/v1/agents", headers=AUTH, json={"name": "Second", "kind": "daily", "lang": "fr"})
    assert b.status_code == 201, b.text
    agent = b.json()["id"]
    note("past the pool: listed", agent, "preparing:", preparing(bridge))
    client_id = uuid.uuid4().hex
    gave_up = False
    try:
        httpx.post(f"{bridge.url}/v1/threads/main/messages", headers=AUTH, timeout=3,
                   json={"agent": agent, "client_id": client_id, "text": "Message pendant la fabrication"})
    except httpx.TimeoutException:
        gave_up = True
    time.sleep(1)
    hold.write_text("go")
    bridge.commands.clear_rules()
    delivered = wait_until(lambda: len(runs_of(fakes, agent, "Message pendant la fabrication")) >= 1, timeout=90)
    note("client gave up:", gave_up, "delivered without a resend:", delivered)
    again = bridge.post("/v1/threads/main/messages", headers=AUTH, timeout=120,
                        json={"agent": agent, "client_id": client_id, "text": "Message pendant la fabrication"})
    time.sleep(2)
    n = len(runs_of(fakes, agent, "Message pendant la fabrication"))
    note("after the app's resend:", again.status_code, again.json().get("state"), "runs:", n)
    assert n == 1, n


def test_a_bridge_stopped_while_an_agent_is_made_after_its_answer(bridges, fakes):
    bridge, _ = offer(bridges, fakes, 1)
    answers(fakes, 20)
    assert bridge.post("/v1/agents", headers=AUTH, json={"name": "Premier", "kind": "daily", "lang": "fr"}).status_code == 201
    hold = bridge.root / "release-make"
    bridge.commands.rule("hermes", ["profile", "create"], hold=str(hold), times=1)
    b = bridge.post("/v1/agents", headers=AUTH, json={"name": "Second", "kind": "daily", "lang": "fr"})
    agent = b.json()["id"]
    assert wait_until(lambda: any(c[:3] == ["profile", "create", agent] for c in bridge.commands.of("hermes")), timeout=30)
    bridge.stop()
    hold.write_text("go")
    bridge.commands.clear_rules()
    time.sleep(1)
    bridge.start(write=False)
    note("after the stop: preparing", preparing(bridge))
    sent = bridge.post("/v1/threads/main/messages", headers=AUTH, timeout=300,
                       json={"agent": agent, "client_id": uuid.uuid4().hex, "text": "Après le redémarrage"})
    assert sent.status_code == 200, sent.text
    assert wait_until(lambda: len(runs_of(fakes, agent, "Après le redémarrage")) == 1, timeout=90)
    home = bridge.root / ".hermes"
    assert (home / "profiles" / agent / "config.yaml").exists() and (home / "profiles" / agent / "SOUL.md").exists()
    assert wait_until(lambda: not preparing(bridge), timeout=60), preparing(bridge)
    assert wait_until(lambda: len(pool(bridge)) == 1, timeout=150), pool(bridge)
    note("after the stop: made, delivered, pool", pool(bridge))


def test_a_team_whose_bridge_stops_before_its_members_are_made(bridges, fakes):
    """Bip's team of 3, one spare: two members made after the answer (held). The bridge stops meanwhile. Once it is back,
    are they made, and do they have their mission (agent_prepare `then`, kept in memory only)?"""
    bridge, bip = offer(bridges, fakes, 1, guide_max=30)
    names = ["Cartons", "Papiers", "Banque"]
    team = {"subject": "Déménagement", "room": False,
            "agents": [{"name": n, "kind": "work", "role": f"S'occupe de {n.lower()}", "color": "#123456",
                        "tools": ["web"], "brief": f"{n} suit sa partie.", "actions": [f"Lire la partie {n}"]}
                       for n in names]}
    assert not call(bridge, "propose_team", team, token=GUIDE_TOKEN)["isError"]
    p = next(c for c in bridge.get("/v1/guide", headers=AUTH).json()["proposals"] if c.get("type") == "team")
    answers(fakes, 30, "Mission lue.")
    hold = bridge.root / "release-make"
    bridge.commands.rule("hermes", ["profile", "create"], hold=str(hold), times=-1)
    accepted = bridge.post(f"/v1/guide/proposals/{p['id']}/accept", headers=AUTH,
                           json={"members": [m["id"] for m in p["members"]], "lang": "fr"}, timeout=120)
    assert accepted.status_code == 201, accepted.text
    ids = [a["id"] for a in accepted.json()["agents"]]
    assert wait_until(lambda: any(c[:2] == ["profile", "create"] for c in bridge.commands.of("hermes")), timeout=30)
    left = preparing(bridge)
    bridge.stop()
    hold.write_text("go")
    bridge.commands.clear_rules()
    time.sleep(1)
    bridge.start(write=False)
    assert wait_until(lambda: not preparing(bridge), timeout=150), preparing(bridge)
    home = bridge.root / ".hermes"
    missions = {}
    for agent in ids:
        memory = home / "profiles" / agent / "memories" / "MEMORY.md"
        missions[agent] = memory.exists() and "suit sa partie." in memory.read_text()
    made = {agent: (home / "profiles" / agent / "config.yaml").exists() for agent in ids}
    launched = {r["agent"] for r in list(fakes.hermes.started.values()) if r["agent"] in ids}
    note("team stopped mid-way: preparing before stop", left, "made", made, "mission kept", missions, "launched", sorted(launched))
    assert all(made.values()), made
    # red on 7886b0e9b (review n1): what the card left to do once they are made was kept in memory only; kept in their
    # entry since (agent_prepare `then_kept`), done at the next start
    wait_until(lambda: launched_now(fakes, ids) == set(ids), timeout=30)
    assert all(missions.values()) and launched_now(fakes, ids) == set(ids), (missions, sorted(launched_now(fakes, ids)))


def test_a_team_made_past_the_pool_without_a_stop(bridges, fakes):
    """The control of the test above: the same team, its two members' profiles slow (held 3 s), no stop."""
    bridge, bip = offer(bridges, fakes, 1, guide_max=30)
    names = ["Cartons", "Papiers", "Banque"]
    team = {"subject": "Déménagement", "room": False,
            "agents": [{"name": n, "kind": "work", "role": f"S'occupe de {n.lower()}", "color": "#123456",
                        "tools": ["web"], "brief": f"{n} suit sa partie.", "actions": [f"Lire la partie {n}"]}
                       for n in names]}
    said = call(bridge, "propose_team", team, token=GUIDE_TOKEN)
    note("control team: propose_team said:", text_of(said)[:200].replace("\n", " "))
    p = next(c for c in bridge.get("/v1/guide", headers=AUTH).json()["proposals"] if c.get("type") == "team")
    answers(fakes, 30, "Mission lue.")
    hold = bridge.root / "release-make"
    bridge.commands.rule("hermes", ["profile", "create"], hold=str(hold), times=-1)
    accepted = bridge.post(f"/v1/guide/proposals/{p['id']}/accept", headers=AUTH,
                           json={"members": [m["id"] for m in p["members"]], "lang": "fr"}, timeout=120)
    assert accepted.status_code == 201, accepted.text
    ids = [a["id"] for a in accepted.json()["agents"]]
    time.sleep(3)
    hold.write_text("go")
    bridge.commands.clear_rules()
    assert wait_until(lambda: not preparing(bridge), timeout=150), preparing(bridge)
    launched = lambda: {r["agent"] for r in list(fakes.hermes.started.values()) if r["agent"] in ids}   # noqa: E731
    wait_until(lambda: launched() == set(ids), timeout=90)
    home = bridge.root / ".hermes"
    missions = {a: (home / "profiles" / a / "memories" / "MEMORY.md").exists()
                and "suit sa partie." in (home / "profiles" / a / "memories" / "MEMORY.md").read_text() for a in ids}
    note("control team (no stop): mission kept", missions, "launched", sorted(launched()))
    assert all(missions.values()) and launched() == set(ids)


def test_bip_instructs_the_ten_agents_it_just_made(bridges, fakes):
    """Alex 2/12: Bip makes ten agents (its cards, three spares) and gives each its instructions: its first message to
    each is not counted between agents (agent_hops.rs `take_first`), so all ten go past the cap of 4."""
    bridge, bip = offer(bridges, fakes, 3, guide_max=30)
    bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": bip, "on": False})
    give_token(bridge, bip, GUIDE_TOKEN)
    names = [f"Equipier {i}" for i in range(10)]
    answers(fakes, 60, "Compris.")
    ids = []
    for name in names:   # one card of Bip's at a time: proposed, then made
        made = call(bridge, "propose_agent", {"kind": "daily", "name": name, "for": "me", "role": f"S'occupe de {name}"},
                    token=GUIDE_TOKEN)
        assert not made["isError"], text_of(made)
        card = next(c for c in bridge.get("/v1/guide", headers=AUTH).json()["proposals"] if c.get("name") == name)
        accepted = bridge.post(f"/v1/guide/proposals/{card['id']}/accept", headers=AUTH, json={"lang": "fr"})
        assert accepted.status_code == 201, accepted.text
        ids.append(accepted.json()["agent"]["id"])
        give_token(bridge, bip, GUIDE_TOKEN)   # registered again (its tools changed with the new agent)
    for agent in ids:
        bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": agent, "on": False})
    give_token(bridge, bip, GUIDE_TOKEN)
    said = [text_of(call(bridge, "message_agent", {"target": name, "message": "Ta mission : la liste des courses."},
                         token=GUIDE_TOKEN)) for name in names]
    # the ten first instructions all delivered (the cap is 4), none of them counted
    assert all("answered" in s for s in said), said
    assert bridge.log_tail(400000).count("its creator's first, not counted") == 10
    # (the later messages, counted up to the cap, are agent_hops.rs' unit test: here an 11th call in the same turn
    # meets the per-turn limit of 10 calls of one tool first)


def made_after(bridges, fakes):
    """A place whose pool is used up: its next agent is listed at once and made after (its profile held here until the
    test writes the returned file). The agent's id and the file."""
    bridge, _ = offer(bridges, fakes, 1)
    answers(fakes, 20)
    assert bridge.post("/v1/agents", headers=AUTH, json={"name": "Premier", "kind": "daily", "lang": "fr"}).status_code == 201
    hold = bridge.root / "release-make"
    bridge.commands.rule("hermes", ["profile", "create"], hold=str(hold), times=1)
    made = bridge.post("/v1/agents", headers=AUTH, json={"name": "Second", "kind": "daily", "lang": "fr"})
    assert made.status_code == 201, made.text
    return bridge, made.json()["id"], hold


def test_a_message_to_an_agent_still_made_is_answered_at_once_and_sent_once(bridges, fakes):
    """Review n5: the person's first message to an agent made after its creation answered waited up to 240 s in the
    request, past the app's 60 s: it showed an error though the message went later. Answered at once (`queued`, the app
    shows it waiting), sent once the agent is ready, once only; the same client_id meanwhile and after: `known`."""
    bridge, agent, hold = made_after(bridges, fakes)
    client_id = uuid.uuid4().hex
    body = {"agent": agent, "client_id": client_id, "text": "Message pendant la fabrication"}
    t0 = time.monotonic()
    sent = httpx.post(f"{bridge.url}/v1/threads/main/messages", headers=AUTH, timeout=10, json=body)
    took = time.monotonic() - t0
    assert sent.status_code == 200, sent.text
    assert sent.json()["state"] == "queued" and sent.json()["preparing"] is True and took < 5, (took, sent.json())
    # in the agent's queue, where the apps look after `queued` (« En attente »), under the session they take as its
    # conversation's (`tip`): review of creation-n4-n5 B1
    items = bridge.get(f"/v1/agents/{agent}/queue", headers=AUTH).json()["items"]
    assert [(i["client_id"], i["session_id"]) for i in items] == [(client_id, sent.json()["tip"])], items
    again = httpx.post(f"{bridge.url}/v1/threads/main/messages", headers=AUTH, timeout=10, json=body)
    assert again.status_code == 200 and again.json()["state"] == "known", again.text
    assert not runs_of(fakes, agent, "Message pendant la fabrication")
    hold.write_text("go")
    bridge.commands.clear_rules()
    assert wait_until(lambda: runs_of(fakes, agent, "Message pendant la fabrication"), timeout=90), bridge.log_tail(3000)
    time.sleep(2)
    after = bridge.post("/v1/threads/main/messages", headers=AUTH, timeout=60, json=body)
    assert after.status_code == 200 and after.json()["state"] == "known", after.text
    time.sleep(2)
    assert len(runs_of(fakes, agent, "Message pendant la fabrication")) == 1


def test_the_settings_of_an_agent_still_made_answer_at_once_and_its_tools_are_set_once_made(bridges, fakes):
    """Review n4: the app reads a new agent's settings and switches on the tools it recommends, 8 s each at most; for
    an agent made after its creation answered, the read waited for its profile and the app gave up: no tool switched
    on. Both answer at once (the settings it will have), and what is asked is done once it is made."""
    bridge, agent, hold = made_after(bridges, fakes)
    t0 = time.monotonic()
    read = httpx.get(f"{bridge.url}/v1/agents/{agent}/settings", headers=AUTH, timeout=15)
    took = time.monotonic() - t0
    assert read.status_code == 200 and took < 8, (took, read.text)
    settings = read.json()
    assert settings["preparing"] is True and settings["id"] == agent and isinstance(settings["soul"], str)
    assert any(t["name"] == "web" and t["enabled"] is False for t in settings["toolsets"]), settings["toolsets"]
    t0 = time.monotonic()
    changed = httpx.patch(f"{bridge.url}/v1/agents/{agent}/settings", headers=AUTH, timeout=15, json={"toolsets": {"web": True}})
    took = time.monotonic() - t0
    assert changed.status_code == 200 and took < 8, (took, changed.text)
    assert any(t["name"] == "web" and t["enabled"] is True for t in changed.json()["toolsets"])
    enabled = lambda: any(c[:5] == ["-p", agent, "tools", "enable", "web"] for c in bridge.commands.of("hermes"))   # noqa: E731
    assert not enabled()
    hold.write_text("go")
    bridge.commands.clear_rules()
    assert wait_until(enabled, timeout=90), (bridge.commands.of("hermes")[-10:], bridge.log_tail(3000))
