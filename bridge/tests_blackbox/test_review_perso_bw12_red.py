"""Relecture indépendante (compte perso, 30/11) de bridge-work-1-2 à 67a22ac40 : un test rouge par défaut trouvé.
Chaque test dit ce que la 1.2 promet ; rouge sur 67a22ac40."""
import time

from bbkit.common import AUTH, tasks
from test_read_shares import FakeGuichet
from test_review_bw12_red import PLAN, two_agents
from test_agent_messages import ask


def test_red_a_start_never_reaches_an_agent_whose_main_conversation_is_read_shared(bridges, fakes):
    """« Jamais vers un agent dont d'autres lisent les conversations » (agent_messages.rs, doc du module et
    `never_started`) : la famille, un agent de projet, un agent partagé avec un proche sont refusés, mais pas un agent
    dont la conversation principale est « Partagée en lecture » (read_shares.rs : jusqu'à 20 personnes invitées lisent
    les réponses de l'agent). Avec `start`, la tâche de Coach travaille et rend son résultat dans cette conversation
    (`from_session` = sa pointe), donc la demande privée de Quotidien et son résultat partent chez les invités."""
    bridge = two_agents(bridges, fakes)
    guichet = FakeGuichet().start()
    try:
        made = bridge.post("/v1/read-shares", headers=AUTH, json={
            "agent": "coach", "session": "botchat-coach", "title": "Coach", "from": "Alex",
            "share": "share0123456789abcdef", "writer": "writer-token-0123456789", "guichet": guichet.url,
            "ends": time.time() + 30 * 86400})
        assert made.status_code == 200, made.text
        fakes.hermes.rounds = 1000
        fakes.hermes.runs["r1"] = []
        text, failed = ask(bridge, "quotidien", target="bip/coach", start=True, back=True, message=PLAN)
        started = tasks(bridge, "coach")
        where = [t.get("from_session") for t in started]
        assert started == [], f"une tâche lancée chez un agent dont la conversation est lue par d'autres ({where}) : {text}"
    finally:
        guichet.stop()


def test_red_a_report_never_comes_back_as_a_turn_in_a_conversation_others_read(bridges, fakes):
    """Le point « à trancher » de la relecture, tranché (correction perso 30/11) : jamais de tour automatique qui
    écrit dans une conversation lue par d'autres. Quotidien lance Coach avec `back` depuis sa conversation principale,
    « Partagée en lecture » : le rapport de Coach reste dans le fil de la paire, aucun tour de rapport chez Quotidien
    (jobs.rs `report_back`) ne l'écrit sous les yeux des invités."""
    from bbkit.servers import wait_until
    bridge = two_agents(bridges, fakes)
    guichet = FakeGuichet().start()
    try:
        made = bridge.post("/v1/read-shares", headers=AUTH, json={
            "agent": "quotidien", "session": "botchat-quotidien", "title": "Quotidien", "from": "Alex",
            "share": "share0123456789abcdee", "writer": "writer-token-0123456789", "guichet": guichet.url,
            "ends": time.time() + 30 * 86400})
        assert made.status_code == 200, made.text
        fakes.hermes.rounds = 1
        fakes.hermes.run_output = "Plan prêt : trois séances par semaine."
        body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "message_agent",
                           "arguments": {"target": "bip/coach", "start": True, "back": True, "message": PLAN},
                           "_meta": {"hermes-agent/session_id": "botchat-quotidien"}}}
        from bbkit.mcp import text_of
        from test_agent_messages import MCP, TOKENS
        result = bridge.post(MCP, json=body, headers={"Authorization": f"Bearer {TOKENS['quotidien']}"}).json()["result"]
        assert result.get("isError") is not True, text_of(result)

        def ended():
            return [t for t in tasks(bridge, "coach") if t.get("state") in ("done", "failed")]

        assert wait_until(ended, timeout=60), tasks(bridge, "coach")
        assert ended()[0]["state"] == "done", ended()

        def report_turns():
            return [r for r, run in list(fakes.hermes.started.items())
                    if run.get("agent") == "quotidien" and "The task you gave" in str(run.get("input"))]

        told = "a started task's report told to the agent that asked"
        kept = "a started task's report not told: others read the asker's conversation"
        assert wait_until(lambda: bridge.logged(told) or bridge.logged(kept), timeout=60), bridge.log_tail()
        assert not bridge.logged(told) and report_turns() == [], \
            f"un tour de rapport écrit dans une conversation lue par d'autres : {report_turns()}"
    finally:
        guichet.stop()
