"""Public reactions, durable replies and the exact user-visible wire contract."""
import json
import os
import re

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
import test_lab_pilot as lab
from test_notebook_forget import carnet
import test_rooms as rooms
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import SESSION, agent, page, send, setup, user


def react(b, thread, target, emoji, **extra):
    return b.post(f"/v1/threads/{thread}/reactions", headers=AUTH,
                  json={"id": target, "emoji": emoji, **extra})


def test_set_replace_remove_and_restart(bridges, fakes):
    b, thread = setup(bridges, fakes)
    first = page(b, thread, reply_react=1)
    assert first["reply_react"] == 1
    target = first["items"][0]["id"]
    for bad in ["yes", "👍👍", "", "7", "❤️\n", "❤️" * 100, 1]:
        assert react(b, thread, target, bad).status_code == 422
    assert react(b, thread, target, "👍", author="agent:coach").status_code == 422
    assert react(b, thread, "s_notyet", "👍").status_code == 404
    assert react(b, thread, "m_other", "👍").status_code == 404
    sign = react(b, thread, target, "👍").json()
    assert sign == react(b, thread, target, "👍").json()
    assert sign["version"] > first["version"]
    assert react(b, thread, target, "❤️").json()["reactions"] == [
        {"author": "person", "name": "Moi", "emoji": "❤️"}]
    assert not fakes.hermes.started
    b.stop()
    b.start()
    current = page(b, thread, reply_react=1, around=target, before_count=0, after_count=0)
    assert current["anchor"] == target and current["items"][0]["reactions"][0]["emoji"] == "❤️"
    assert react(b, thread, target, None).json()["reactions"] == []
    assert "reactions" not in page(b, thread, reply_react=1)["items"][0]
    assert send(b, thread, "client123", "OK").is_success
    assert "bip:reactions" not in fakes.hermes.started["r1"]["input"]


def test_pending_reply_legacy_and_model(bridges, fakes):
    b, thread = setup(bridges, fakes)
    old = page(b, thread)
    assert "reply_react" not in old
    source = page(b, thread, reply_react=1)["items"][1]["id"]
    assert send(b, thread, "bad_target", "Encore", reply_to="m_other").status_code == 404
    assert react(b, thread, source, "😂").is_success
    for _ in range(2):
        assert send(b, thread, "myclient1", "Encore", reply_to=source).is_success
    assert len(fakes.hermes.started) == 1
    words = fakes.hermes.started["r1"]["input"]
    assert "Salut" in words and words.count("😂") == 1 and words.endswith("Encore")
    item = page(b, thread, reply_react=1)["items"][-1]
    assert item["id"] == "s_myclient1" and item["reply_to"]["id"] == source
    assert item["text"] == "Encore" and item["reply_to"]["text"] == "Salut"
    old = page(b, thread)["items"]
    assert "reactions" not in old[1] and "reply_to" not in old[-1]
    assert old[-1]["text"].startswith("↩ ") and "Salut\nEncore" in old[-1]["text"]


def test_forget_erases_the_preview_and_signs_even_after_rereading_the_source(bridges, fakes):
    fakes.hermes.v0225 = True
    fakes.hermes.rounds = 1000
    fakes.hermes.add_session(SESSION, [user("Léa Martin, pointure : 36"), agent("D’accord")],
                             title="Bot Chat", last_active=10, started_at=1)
    b = carnet(bridges)
    thread = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
    target = page(b, thread, reply_react=1)["items"][0]["id"]
    assert react(b, thread, target, "❤️").is_success
    assert send(b, thread, "forgetme1", "Merci", reply_to=target).is_success
    assert page(b, thread, reply_react=1)["items"][-1]["reply_to"]["state"] == "ok"
    view = b.post("/v1/notebook/forget/preview", headers=AUTH,
                  json={"texts": ["Pointure : 36"], "page": "Léa"}).json()
    assert b.post("/v1/notebook/forget/confirm", headers=AUTH, json={"token": view["token"]}).is_success
    for _ in range(2):
        items = page(b, thread, reply_react=1)["items"]
        assert items[0]["id"] == target and "reactions" not in items[0]
        assert items[-1]["reply_to"] == {"state": "deleted", "id": target}
    assert react(b, thread, target, "👍").status_code == 404


def test_room_reply_and_reaction(bridges, fakes):
    b = rooms.start(bridges, fakes)
    fakes.hermes.rounds = 1
    fakes.hermes.run_output = "Quatre places"
    room = rooms.room_of(b, "coach", "cuisine")["id"]
    assert rooms.send(b, room, "@coach combien ?").is_success
    assert wait_until(lambda: rooms.quiet(b, room), timeout=20)
    thread = f"room:{room}"
    assert react(b, thread, "rm_2", "👍").is_success
    assert b.post(f"/v1/threads/{thread}/messages", headers=AUTH,
                  json={"text": "@cuisine OK", "client_id": "roomtest1", "reply_to": "rm_2"}).is_success
    result = rooms.messages(b, room, reply_react=1)
    assert result["items"][1]["reactions"][0]["emoji"] == "👍"
    assert result["items"][2]["reply_to"]["author"] == "agent:coach"
    assert result["items"][2]["reply_to"]["text"] == "Quatre places"


def test_changes_echo_a_reaction_and_its_removal_without_a_new_message(bridges):
    model = MockOpenAI(lambda body: {"content": "Bonjour"}).start()
    try:
        b = lab.pilot(bridges, model)
        thread = lab.get(b, "/v1/threads/main")["id"]
        path = f"/v1/threads/{thread}"
        assert send(b, thread, "new_phone", "Salut", agent=lab.AGENT).is_success
        assert wait_until(lambda: lab.get(b, path + "/timeline")["pending"]["run"] is None, timeout=25)
        first = lab.get(b, path + "/changes")
        assert first["reply_react"] == 1
        target = first["items"][-1]["id"]
        assert react(b, thread, target, "❤️", agent=lab.AGENT).is_success
        delta = lab.get(b, path + "/changes", since=first["sync_cursor"])
        assert delta["order"] == first["order"]
        assert [i["id"] for i in delta["items"]] == [target]
        assert delta["items"][0]["reactions"][0]["emoji"] == "❤️"
        assert react(b, thread, target, None, agent=lab.AGENT).is_success
        removed = lab.get(b, path + "/changes", since=delta["sync_cursor"])
        assert [i["id"] for i in removed["items"]] == [target]
        assert "reactions" not in removed["items"][0]
    finally:
        model.stop()


def test_native_reaction_ends_turn_and_quote_is_separate(bridges, fakes):
    calls = []

    def reply(body):
        if not body.get("stream"):
            return {"content": "Title"}
        calls.append(body)
        first = re.search(r"\[(\d+)\] Merci !", json.dumps(body["messages"], ensure_ascii=False))
        args = {"emoji": "❤️"} if len(calls) == 1 else {"quote": int(first[1]), "emoji": "👍", "text": "D’accord"}
        return {"tool_calls": [{"index": 0, "id": "react1", "type": "function",
                                "function": {"name": "respond", "arguments": json.dumps(args)}}]}

    model = MockOpenAI(reply).start()
    try:
        b = _setup_rust_bridge(bridges, model.url)
        thread = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        assert b.post("/v1/devices", headers=AUTH, json={"token": rooms.TOKEN, "environment": "sandbox",
                                                         "agent_ids": ["wellness"]}).is_success

        def read():
            return page(b, thread, reply_react=1)

        assert send(b, thread, "reply_001", "Merci !", reply_react=1).is_success
        assert wait_until(lambda: any(i.get("reactions") for i in read()["items"]) and
                          not read()["pending"]["run"], timeout=25)
        first = read()["items"]
        assert len(first) == 1 and first[0]["reactions"][0]["emoji"] == "❤️"
        assert len(calls) == 1 and any(t["function"]["name"] == "respond" for t in calls[0]["tools"])
        target = first[0]["id"]
        assert wait_until(lambda: fakes.apns.pushes(), timeout=10)
        assert fakes.apns.payloads() == [{"aps": {"content-available": 1}, "agent": "wellness",
                                          "reason": "reaction", "thread": thread, "message": target}]
        assert react(b, thread, target, "😂").is_success
        assert send(b, thread, "reply_002", "Encore", reply_to=target).is_success
        assert wait_until(lambda: read()["items"][-1].get("text") == "D’accord", timeout=25)
        items = read()["items"]
        assert items[-1]["reply_to"]["id"] == target == items[-2]["reply_to"]["id"]
        assert items[-2]["reactions"][0]["emoji"] == "👍"
        assert len(calls) == 2
        prompt = json.dumps(calls[-1]["messages"], ensure_ascii=False)
        assert "bip:reply" in prompt and prompt.count("😂") == 1
        assert wait_until(lambda: any(p.get("t") == "reply" for p in fakes.apns.payloads()), timeout=10)
        assert len(fakes.apns.payloads()) == 2
    finally:
        model.stop()


def test_a_thumb_can_request_an_example_but_never_confirm_a_payment(bridges):
    calls = []

    def reply(body):
        if not body.get("stream"):
            return {"content": "Title"}
        calls.append(body)
        return {"content": ["Tu veux un exemple ? (oui/non)", "Un exemple.", "Payer ? (oui/non)",
                            "Bien reçu.", "La suite."][len(calls) - 1]}

    model = MockOpenAI(reply).start()
    try:
        b = _setup_rust_bridge(bridges, model.url)
        thread = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]

        def finished(text):
            view = page(b, thread, reply_react=1)
            return not view["pending"]["run"] and view["items"] and view["items"][-1].get("text") == text

        assert send(b, thread, "exemple_1", "Explique").is_success
        assert wait_until(lambda: finished("Tu veux un exemple ? (oui/non)"), timeout=25)
        source = page(b, thread, reply_react=1)["items"][-1]["id"]
        assert react(b, thread, source, "👍").json()["run_id"]
        assert wait_until(lambda: finished("Un exemple."), timeout=25)
        assert len(calls) == 2 and not calls[1].get("tools")
        assert "run_id" not in react(b, thread, source, "👍").json()
        assert send(b, thread, "exemple_2", "Autre chose").is_success
        assert wait_until(lambda: finished("Payer ? (oui/non)"), timeout=25)
        target = page(b, thread, reply_react=1)["items"][-1]["id"]
        assert "run_id" not in react(b, thread, target, "👍").json()
        assert send(b, thread, "exemple_3", "Plus tard").is_success
        assert wait_until(lambda: finished("Bien reçu."), timeout=25)
        assert "bip:reactions" in json.dumps(calls[3]["messages"])
        assert send(b, thread, "exemple_4", "Et après").is_success
        assert wait_until(lambda: finished("La suite."), timeout=25)
        assert "bip:reactions" not in json.dumps(calls[4]["messages"])
    finally:
        model.stop()


@pytest.mark.skipif(not os.getenv("BB_PREVIOUS_BRIDGE"), reason="requires the previous bridge binary")
def test_downgrade_and_restore_on_the_same_database(bridges, fakes):
    b, thread = setup(bridges, fakes)
    target = page(b, thread, reply_react=1)["items"][0]["id"]
    assert react(b, thread, target, "❤️").is_success
    b.stop()
    current = b.command
    b.command = [os.environ["BB_PREVIOUS_BRIDGE"], "serve"]
    b.start()
    old = page(b, thread, reply_react=1)
    assert "reply_react" not in old
    assert "reactions" not in old["items"][0]
    fallback = "↩ Moi · Bonjour\nEncore"
    assert send(b, thread, "downgrade1", fallback).is_success
    assert fakes.hermes.started["r1"]["input"].endswith(fallback)
    b.stop()
    b.command = current
    b.start()
    restored = page(b, thread, reply_react=1)
    assert restored["reply_react"] == 1
    assert restored["items"][0]["reactions"][0]["emoji"] == "❤️"
