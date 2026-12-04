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
def test_opening_the_agent_reads_what_a_sub_agent_left_in_its_task_conversation(bridges, fakes):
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
        return [r for r in rows if r["type"] == "reply" and r["session_id"] == "api_task"]

    assert wait_until(told, timeout=20)
    row = told()[0]
    assert row["c"] and row["c"] != main["id"] and row["read_at"] is None
    before = unread(bridge)
    assert before["agents"].get("wellness") == 1 and before["total"] == 1
    assert before.get("messages", {}).get("wellness", 1) == 1   # the 1.2 home's dot (a bridge before it: none said)

    # a 1.1 app opens Vie's main conversation (its side conversations listed, each read when opened): nothing else read
    done = bridge.post("/v1/notifications/read", headers=AUTH, json={"agent": "wellness", "thread": main["id"]}).json()
    assert row["id"] not in done["read"] and row["id"] not in done.get("read_elsewhere", []), done
    assert unread(bridge)["agents"].get("wellness") == 1

    # a 1.2 app opens Vie from the home (`others`: one conversation per agent): the task's reply is read, its dot and the
    # badge go, but its notification stays (review B1: on a 1.2 phone it is the only way to that reply)
    pushes = len(fakes.apns.payloads())
    done = bridge.post("/v1/notifications/read", headers=AUTH,
                       json={"agent": "wellness", "thread": main["id"], "others": True}).json()
    assert done["read_elsewhere"] == [row["id"]] and row["id"] not in done["read"], done
    after = unread(bridge)
    assert after["agents"].get("wellness", 0) == 0, after
    assert after["total"] == 0 and after["threads"] == {} and not after.get("messages"), after
    # its other devices are told the badge, never to take that notification away
    assert wait_until(lambda: [p for p in fakes.apns.payloads()[pushes:] if p.get("reason") == "read"])
    silent = [p for p in fakes.apns.payloads()[pushes:] if p.get("reason") == "read"]
    assert all(row["id"] not in p.get("n", "") for p in silent) and silent[-1]["unread"] == 0, silent
