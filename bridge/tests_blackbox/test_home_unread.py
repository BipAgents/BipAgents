"""04/12 (Alex, iPhone, 1.2 pre-test): « une notif que j'arrive pas à faire partir sur Vie ». Since 1.2 an agent is one
conversation on the phone (no list, no Boîte): what lands in another of its conversations (a background task's own
« 🧩 … », where a sub-agent it launched reports back; a routine's run; an older side conversation) is a journal row the
person can never open from the home, so its dot stayed for good. Opening the agent (its main conversation) from a 1.2
app (`others`) now reads the agent's message rows of its other conversations too, their notifications kept
(`read_elsewhere`: review B1); a room's own rows and a card still waiting stay; a 1.1 app reads as before."""
import time

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until

TOKEN = "d" * 64
NOW = "2026-12-04T13:00:00.000Z"
REPORT = "[ASYNC DELEGATION RESULT] Done: three wool jackets compared, Uniqlo 79 EUR is the best."
TOLD = "Le sous-agent a fini : la veste Uniqlo à 79 € est la meilleure des trois."


def unread(bridge):
    return bridge.get("/v1/notifications/unread", headers=AUTH).json()


@pytest.mark.slow
def test_what_a_sub_agent_left_in_a_task_conversation_opens_and_is_read_in_the_main_one(bridges, fakes):
    """A background task's conversation (« 🧩 … ») launched a sub-agent; its report came back there once the task was
    over, the watcher had the agent tell it (handback.rs): a reply row in that conversation, pushed. The person opens the
    agent from the home (its main conversation): the dot goes, and the badge with it."""
    bridge = bridges.new(change=lambda c: c.update(cron={"watch": True, "interval_seconds": 0.3, "window_hours": 12}))
    bridge.seed_db([("INSERT INTO devices (token, environment, agent_ids, created_at, updated_at) VALUES (?,?,?,?,?)",
                     (TOKEN, "sandbox", '["wellness"]', NOW, NOW))])
    hermes = fakes.hermes
    hermes.v0225 = True
    hermes.rounds = 1
    hermes.run_output = TOLD
    hermes.add_session("api_main", [{"role": "user", "content": "Trouve-moi une veste en laine"},
                                    {"role": "assistant", "content": "Je m'en occupe en arrière-plan."}],
                       title="Bot Chat", last_active=time.time() - 120, started_at=1)
    hermes.add_session("api_task", [{"role": "user", "content": "Compare des vestes en laine."},
                                    {"role": "assistant", "content": "J'ai lancé un sous-agent pour comparer."}],
                       title="🧩 Veste en laine", last_active=time.time() - 60, started_at=2)
    bridge.start()
    main = bridge.get("/v1/threads/main", params={"agent": "wellness"}, headers=AUTH).json()
    assert any(s["session_id"] == "api_main" for s in main["segments"]), main
    # two rounds of the watcher over the agent's conversations from here (the watcher starts 10 s after the bridge):
    # the task's conversation is seen before its report comes (a bridge before 04/12's « fresh conversation » takes a
    # report there at first sight for old)
    listed = lambda: len([r for r in hermes.seen("/api/sessions", "GET") if r.path == "/api/sessions"])   # noqa: E731
    base = listed()
    assert wait_until(lambda: listed() >= base + 2, timeout=40)
    hermes.messages[("", "api_task")].append({"role": "user", "content": REPORT})
    hermes.sessions[""]["api_task"]["message_count"] = 3
    assert wait_until(lambda: "r1" in hermes.started, timeout=20)
    assert hermes.started["r1"]["session_id"] == "api_task"
    hermes.messages[("", "api_task")].append({"role": "assistant", "content": TOLD})   # what Hermes keeps of the turn

    def told():
        rows = bridge.get("/v1/notifications", headers=AUTH).json()["notifications"]
        return [r for r in rows if r["type"] in ("reply", "boite") and r["c"] == main["id"]]

    # 09/12 (« Plus de sous-conversations »): the task's conversation is hidden: what was said there comes to the main
    # conversation as the agent's message (background_turn.rs `shown_delivery`), its push opening the main one
    assert wait_until(told, timeout=20)
    row = told()[0]
    assert row["read_at"] is None, row
    page = bridge.get("/v1/threads/main/timeline", headers=AUTH, params={"agent": "wellness"}).json()
    assert TOLD in [i.get("text") for i in page["items"]], page["items"]
    pushed = [p for p in fakes.apns.payloads() if p.get("t") in ("reply", "boite")]
    assert pushed and all(p.get("c") == main["id"] for p in pushed), pushed
    before = unread(bridge)
    assert before["agents"].get("wellness") == 1 and before["total"] == 1

    # the person opens the agent (its main conversation): the dot and the badge go
    done = bridge.post("/v1/notifications/read", headers=AUTH,
                       json={"agent": "wellness", "thread": main["id"], "others": True}).json()
    assert row["id"] in done["read"] + done.get("read_elsewhere", []), done
    after = unread(bridge)
    assert after["agents"].get("wellness", 0) == 0 and after["total"] == 0, after
