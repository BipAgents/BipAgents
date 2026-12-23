"""Paying again in what follows a browsing task (second review of 23/12): the way back at the same price, a try again after
the bank said no. The real approval card, a stand-in shop. « Pressed » is not « the bank accepted »: the person's card
decides each time, never the bridge from an amount."""
import json
import re
from pathlib import Path

import pytest

from bbkit.common import AUTH, tasks
from bbkit.mcp import TOKEN
from bbkit.servers import wait_until
from test_card_payments import CARD, CODE, turn_on
from test_card_payments_chrome import Browser
from test_cards_lab_shop_chrome import LabShop, pytestmark  # noqa: F401
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send
from test_watcher_urgent_pay import ARGS, with_device


def call(name, server="bipagents_pay", index=[0], **args):
    index[0] += 1
    return {"tool_calls": [{"index": 0, "id": f"tc_{index[0]}", "type": "function",
                            "function": {"name": f"mcp__{server}__{name}", "arguments": json.dumps(args)}}]}


@pytest.mark.parametrize("case", ["the way back, same price", "the bank refused"])
def test_a_second_payment_the_person_asks_for_reaches_them(bridges, fakes, tmp_path, case):
    shop = LabShop(tmp_path)
    browser = Browser(shop.base + "/paiement.html")
    seen, again = [], "Prends aussi le retour, il est au même prix" if "way back" in case else "La banque a refusé, réessaie"

    def prepare(b):
        with_device(b)
        profile = Path(b.config["hermes"]["home"]) / "profiles" / "wellness"
        with (profile / "config.yaml").open("a") as out:
            out.write(f"  bipagents_pay:\n    url: http://127.0.0.1:{b.port}/v1/agent-tools/pay\n"
                      f"    headers:\n      Authorization: Bearer {TOKEN}\n    call_context: true\n")
        b.config["hermes"]["isolated"] = True
        b.config["agents"]["Wellness"].update(isolated=True, python=f"{b.fakebin}/podman exec -i hermes-wellness python",
                                              hermes_home="/home/hermes/.hermes")
        b.config["jobs"] = {"browser_free_mb": 0, "browser_floor_mb": 0}
        folder = b.data / "browsers" / "wellness"
        (folder / "profile").mkdir(parents=True)
        (folder / "ports.json").write_text(json.dumps({"cdp": browser.port, "vnc": browser.port + 1}))
        (folder / "mcp.json").write_text(json.dumps({"server": [str(b.fakebin / "podman")]}))

    def model(body):
        if not body.get("stream"):
            return {"content": "Billet"}
        messages = [m for m in body["messages"] if m["role"] == "tool" or m["role"] == "user"
                    and "[bipagents:brake]" not in str(m["content"]) and not str(m["content"]).startswith("[System:")
                    and not re.fullmatch(r"<!--bip:now [^\n]*-->", str(m["content"]))]   # (the minute changed during the turn)
        last, text = messages[-1], str(messages[-1]["content"])
        task = "bip:task-rules" in json.dumps(body["messages"])
        seen.append(("task" if task else "chat", last["role"], text[-420:]))
        if "Its report (information" in text and again not in text:   # the task's end, told by the conversation: its own words
            return {"content": re.search(r"---\n(.*?)\n---", text, re.S).group(1)}
        if last["role"] == "user":
            if task:
                return call("pay_with_card", **{**ARGS, "merchant": "Billet retour" if again in text else "Billet aller"})
            if again in text:
                return call("tell_task", "bipagents", id=tasks(b)[0]["id"], text=again, say="Je m'en occupe.")
            return call("start_task", "bipagents", title="Billet", instructions="Achète le billet à 45 €.", browser=True,
                        purchase=True, say="Je m'en occupe.")
        if "Now call confirm_payment" in text:
            return call("confirm_payment", button="Valider le paiement", total="45,00 €")
        return {"content": "C'est fait." if task else "Je m'en occupe."}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url, prepare=prepare)
        turn_on(b)
        assert b.post("/v1/vault", headers=AUTH, json={**CARD, "agents": ["wellness"], "sites": ["127.0.0.1"]}).status_code == 201
        root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]

        def posts():
            return [line for line in shop.log() if line.startswith("POST")]

        def buy(client, words, code, paid):
            browser.open(shop.base + "/paiement.html")
            assert send(b, root, client, words).status_code == 200
            cards = lambda: page(b, root)["pending"]["approvals"]
            assert wait_until(cards, timeout=40), ("no payment card; the person reads", [i.get("text") for i in page(b, root)["items"]],
                                                   "the task was told", [s[2][-330:] for s in seen if s[1] == "tool"][-1])
            waiting, = cards()
            payment = re.search(r"Card payment (pay_[0-9a-f]{12}):", waiting["command"]).group(1)
            assert b.post(f"/v1/vault/payments/{payment}/approve", headers=AUTH, json={"code": code}).status_code == 204
            assert b.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": waiting["run_id"],
                          "request_id": waiting["request_id"], "choice": "once"}).status_code == 200
            assert wait_until(lambda: len(posts()) == paid, timeout=40), str(seen)
            idle = lambda: all(t.get("handed_back") for t in tasks(b)) and not page(b, root)["pending"]["run"]
            assert wait_until(idle, timeout=40), str(seen)

        buy("second-paiement-1", "Achète le billet aller à 45 €", CODE if "way back" in case else "111", 1)
        assert posts() == ["POST /payer card=" + ("ok" if "way back" in case else "bad")]
        buy("second-paiement-2", again, CODE, 2)
        assert posts()[1] == "POST /payer card=ok"
    finally:
        fake.stop()
        browser.stop()
        shop.stop()
