"""Relecture indépendante de bridge-work-1-2 (29/11) : un test rouge par trou trouvé. Chaque test dit ce que la 1.2
promet (passation-pro/liste-1-2.md) ; tous rouges sur 180e77a68, verts depuis bridge-work-fix-1-2."""
import json
import threading

from bbkit.common import AUTH, sse, tasks
from bbkit.mcp import not_done, text_of
from bbkit.servers import wait_until
from conftest import managed_install, profile, wait_registered
from test_agent_messages import MCP, TOKENS, ask, give_tokens
from test_households_and_peers import household
from test_shared_agents import link

PLAN = "Prépare un plan d'entraînement de 8 semaines pour le 10 km d'Alex."


def linked(bridge, fakes, links):
    hub = managed_install(bridge, fakes, agents=("quotidien", "coach", "budget"))
    for name in ("quotidien", "coach", "budget"):
        (profile(hub, name) / "config.yaml").write_text("model:\n  provider: custom\n  base_url: http://gpu:8888/v1\n")
    bridge.start()
    wait_registered(bridge, ["quotidien", "coach", "budget"])
    assert bridge.put("/v1/agent-links", headers=AUTH, json={"links": links}).status_code == 200
    give_tokens(bridge, TOKENS)
    return hub


def two_agents(bridges, fakes, links=None):
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    linked(bridge, fakes, links or [{"from": "quotidien", "to": "coach"}])
    fakes.hermes.add_session("botchat-coach", [], title="Bot Chat", agent="coach", last_active=1.0)
    fakes.hermes.add_session("botchat-quotidien", [], title="Bot Chat", agent="quotidien", last_active=1.0)
    return bridge


def call_in_session(bridge, who, session, arguments):
    """`message_agent` as Hermes calls it with patch 0028: the call says its session (`_meta`), so its turn is that
    session's run (runs.rs `turn_of`), never a guess."""
    body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "message_agent", "arguments": arguments, "_meta": {"hermes-agent/session_id": session}}}
    result = bridge.post(MCP, json=body, headers={"Authorization": f"Bearer {TOKENS[who]}"}).json()["result"]
    return text_of(result), not_done(result) or result.get("isError") is True


# -- 2. le stop ------------------------------------------------------------------------------------------------------

def test_red_the_stop_reaches_what_the_agent_started_in_another_agent(bridges, fakes):
    """« Le stop arrête l'agent et tout ce qu'il a lancé, y compris ce qu'il a lancé chez un autre agent. »
    jobs.rs `stop_launched` ne garde que les tâches de l'agent arrêté (`agent_of(j) == agent.name`) : la tâche que
    Quotidien a lancée chez Coach continue."""
    bridge = two_agents(bridges, fakes)
    fakes.hermes.rounds = 1000
    fakes.hermes.runs["r1"] = []
    text, failed = ask(bridge, "quotidien", target="bip/coach", start=True, back=True, message=PLAN)
    assert not failed and "is on it" in text, text
    [task] = tasks(bridge, "coach")
    assert task["state"] == "running"
    main = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "quotidien"}).json()["id"]
    stopped = bridge.post(f"/v1/threads/{main}/stop", headers=AUTH, json={"agent": "quotidien"})
    assert stopped.status_code == 200, stopped.text
    assert wait_until(lambda: tasks(bridge, "coach")[0]["state"] != "running", timeout=20), \
        "la tâche lancée chez Coach tourne encore après le stop de Quotidien"
    assert fakes.hermes.started[task["run_id"]]["status"] == "cancelled"


def test_red_the_conversation_says_when_its_launched_work_still_runs(bridges, fakes):
    """Le stop est le seul moyen d'arrêter une tâche (pas d'outil, Alex 28/11), mais une fois le tour fini
    (« Je m'en occupe en arrière-plan »), la page de la conversation ne dit plus rien de ce qui tourne :
    `pending.run` est vide, `bips_now` est parti. L'app n'a donc aucune raison de montrer le bouton stop pendant
    les trois heures de la tâche. Le nom du champ ci-dessous est une proposition."""
    from test_subtasks_hidden import page, setup, start_from
    bridge, thread = setup(bridges, fakes)
    fakes.hermes.rounds = 1000
    gate, task = start_from(bridge, fakes, thread, "r1")
    gate.set()
    assert wait_until(lambda: page(bridge, thread)["pending"]["run"] is None, timeout=20)
    assert tasks(bridge)[0]["state"] == "running"
    pending = page(bridge, thread)["pending"]
    assert pending.get("tasks") or pending.get("working"), f"rien ne dit qu'il reste du travail à arrêter : {pending}"


# -- 3. un agent qui en lance un autre ---------------------------------------------------------------------------------

def test_red_a_start_never_reaches_the_familys_agent(bridges, fakes):
    """Jamais vers l'agent de la famille : sa conversation est lue par toute la famille. agent_messages.rs `launched`
    ne vérifie que `may_write`, et rules.rs `may_write` laisse passer un lien à part vers lui (sous « Certains »)."""
    bridge = two_agents(bridges, fakes)
    # Coach devient l'agent de la famille de cette place (family_agent.rs `owns`), le lien Quotidien → Coach gardé
    (bridge.state_dir / "family-agent.json").write_text(json.dumps({"agent": "coach", "created": 1.0, "lang": "fr"}))
    text, failed = ask(bridge, "quotidien", target="bip/coach", start=True, message=PLAN)
    assert tasks(bridge, "coach") == [], f"une tâche lancée chez l'agent de la famille : {text}"


def test_red_a_start_never_reaches_an_agent_shared_with_a_relative(bridges, fakes):
    """Jamais vers un agent partagé : Marie lit les conversations d'Alex avec Coach (agent_feed.rs). Le message de
    Quotidien n'y allait jamais (test_agent_pairs `a_relative_never_sees_the_pair_conversation`) ; avec `start`, la
    tâche et son résultat arrivent dans la conversation principale de Coach, que Marie lit."""
    a = household(bridges, fakes, "alex", ["quotidien", "coach"])
    b = household(bridges, fakes, "marie", ["vie"])
    link(a, b)
    assert a.put("/v1/agents/coach/shares", headers=AUTH, json={"households": ["marie"], "confirmed": True}).status_code == 200
    assert b.post("/v1/shared-agents/coach__alex/add", headers=AUTH).status_code == 200
    assert a.put("/v1/agent-links", headers=AUTH, json={"links": [{"from": "quotidien", "to": "coach"}]}).status_code == 200
    give_tokens(a, TOKENS)
    fakes.hermes.rounds = 1000
    text, failed = ask(a, "quotidien", target="bip/coach", start=True, message="Prépare les menus sans gluten d'Alex (son intolérance).")
    assert tasks(a, "coach") == [], f"une tâche lancée chez un agent partagé avec Marie : {text}"


def test_red_the_started_agent_knows_its_report_goes_back(bridges, fakes):
    """Fuite de données : avec `back: true`, le rapport complet de Coach (jobs.rs `report_back`, 4000 caractères) part
    chez Quotidien, mais la consigne de la tâche dit à Coach que ce qu'il trouve va à « ta personne, dans ta
    conversation avec elle » : il ne sait pas qu'il écrit aussi pour un autre agent (la santé d'un agent Santé…)."""
    bridge = two_agents(bridges, fakes)
    fakes.hermes.rounds = 1000
    fakes.hermes.runs["r1"] = []
    text, failed = ask(bridge, "quotidien", target="bip/coach", start=True, back=True, message=PLAN)
    assert not failed, text
    [task] = tasks(bridge, "coach")
    said = fakes.hermes.started[task["run_id"]]["input"].split("<!--bip:task-rules")[0]
    tail = said.split(PLAN, 1)[1]
    assert "Quotidien" in tail and ("report" in tail and tail.index("report") < tail.rindex("Quotidien")), tail


def test_red_report_back_turns_carry_the_chain(bridges, fakes):
    """Pas de boucle sans fin : Quotidien lance Coach (`back`), le rapport revient dans un tour de Quotidien
    (jobs.rs `report_back`, un tour neuf), qui relance Coach, et ainsi de suite. Ce tour n'est rattaché à aucune
    chaîne (agent_hops.rs `follow` jamais appelé pour lui) : chaque relance repart de zéro saut, le plafond de 4
    n'arrive jamais. Attendu : la 5e relance refusée."""
    bridge = two_agents(bridges, fakes)
    fakes.hermes.rounds = 1
    fakes.hermes.run_output = "Plan prêt : trois séances par semaine."
    gates = {}
    for n in range(1, 61):
        rid = f"r{n}"
        gates[rid] = threading.Event()
        fakes.hermes.runs[rid] = [sse("run.started", run_id=rid), gates[rid],
                                  sse("run.completed", run_id=rid, output="ok")]

    def report_turn(rid):
        run = fakes.hermes.started.get(rid) or {}
        return run.get("agent") == "quotidien" and "The task you gave" in str(run.get("input"))

    done = threading.Event()

    def open_others():   # every run but Quotidien's report turns ends at once (their sessions free again)
        while not done.is_set():
            for rid in list(fakes.hermes.started):
                if not report_turn(rid):
                    gates[rid].set()
            done.wait(0.1)

    threading.Thread(target=open_others, daemon=True).start()
    try:
        text, failed = call_in_session(bridge, "quotidien", "botchat-quotidien",
                                       {"target": "bip/coach", "start": True, "back": True, "message": PLAN + " (1)"})
        assert not failed, text
        handled, outcomes = set(), []
        for n in range(2, 7):
            assert wait_until(lambda: [r for r in fakes.hermes.started if report_turn(r) and r not in handled],
                              timeout=90), f"pas de tour de rapport chez Quotidien (relance {n})"
            [rid] = [r for r in fakes.hermes.started if report_turn(r) and r not in handled][:1]
            handled.add(rid)
            text, failed = call_in_session(bridge, "quotidien", "botchat-quotidien",
                                           {"target": "bip/coach", "start": True, "back": True,
                                            "message": f"{PLAN} ({n})"})
            outcomes.append((n, failed, text[:80]))
            gates[rid].set()
            if failed:
                break
        assert any(failed for _, failed, _ in outcomes), f"5 relances de Coach depuis des tours de rapport : {outcomes}"
    finally:
        done.set()
        for gate in gates.values():
            gate.set()


# -- 4. les cartes de la Boîte -----------------------------------------------------------------------------------------

def test_red_the_time_zone_card_of_the_familys_agent_shows_somewhere(bridges, fakes):
    """La question du fuseau va chez l'agent de la première routine (dates/mod.rs `pending_items`). Si c'est l'agent
    de la famille, card_place.rs ne la place jamais (conversation commune, à raison) et ne la montre nulle part
    ailleurs : sans Boîte, la personne ne peut plus répondre."""
    bridge = two_agents(bridges, fakes)
    (bridge.state_dir / "family-agent.json").write_text(json.dumps({"agent": "coach", "created": 1.0, "lang": "fr"}))
    made = bridge.post("/v1/agents/coach/routines", headers=AUTH,
                       json={"name": "Point du matin", "schedule": "every day at 7:30", "prompt": "Le programme du jour."})
    assert made.status_code in (200, 201), made.text
    assert bridge.put("/v1/time/device", headers=AUTH, json={"time_zone": "Europe/Paris"}).status_code == 200
    moved = bridge.put("/v1/time/device", headers=AUTH, json={"time_zone": "Asia/Tokyo"}).json()
    assert moved["question"] is not None, moved

    def shown():
        out = []
        for agent in ("quotidien", "coach"):
            got = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": agent})
            if got.status_code != 200:
                continue
            page = bridge.get(f"/v1/threads/{got.json()['id']}/timeline", headers=AUTH, params={"agent": agent}).json()
            out += [(agent, a["run_id"]) for a in page["pending"]["approvals"] or [] if a["run_id"].startswith("bip-time-")]
        return out

    assert wait_until(shown, timeout=15), "la question du fuseau n'est dans aucune conversation"
    assert all(agent != "coach" for agent, _ in shown()), "jamais dans la conversation commune de la famille"


# -- 7. le nettoyage ---------------------------------------------------------------------------------------------------

def test_red_a_running_archive_pass_can_still_be_stopped(bridges, fakes):
    """Une extraction d'archive (plafond choisi par la personne, jusqu'à 500 €) ne s'arrêtait que par
    `POST /v1/jobs/{id}/pause`, retiré. Aucune autre route ne l'arrête (records_fill.rs `pause` n'a plus d'appelant).
    Le nom de la route ci-dessous est une proposition."""
    from test_archive_records import AGENT, started
    bridge, _ = started(bridges, fakes)
    run = bridge.post(f"/v1/agents/{AGENT}/archives/mails/records/run", json={"budget_eur": 2}, headers=AUTH)
    assert run.status_code == 200, run.text
    stop = bridge.post(f"/v1/agents/{AGENT}/archives/mails/records/stop", headers=AUTH)
    assert stop.status_code in (200, 409), f"aucune façon d'arrêter une extraction en cours ({stop.status_code})"
