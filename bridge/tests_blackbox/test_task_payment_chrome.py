"""Card lab with the native engine, a real task and a scripted local model."""
import json
import threading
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
from test_watcher_urgent_pay import ARGS, urgent_pushes, with_device


def tool(name, args, index):
    return {"tool_calls": [{"index": 0, "id": f"tc_{index}", "type": "function",
                            "function": {"name": "mcp__bipagents_pay__" + name, "arguments": json.dumps(args)}}]}


@pytest.mark.parametrize("scenario", [
    "purchase", "separate", "declined", "expired", "no-card", "no-call", "wrong-total", "no-place",
    "sold-out", "higher-price", "restart",
])
def test_native_task_payment(bridges, fakes, tmp_path, scenario):
    separate = scenario == "separate"
    shop = LabShop(tmp_path)
    if scenario == "sold-out":
        (shop.dir / "stock.txt").write_text("rupture\n")
    limit = 40 if scenario == "higher-price" else 45
    findings = {
        "sold-out": "Le concert de Stromae du 12 mars à Paris est complet.",
        "higher-price": "Le billet coûte 45 €, au-dessus de ta limite de 40 €.",
    }
    browser = Browser(shop.base + "/produit.html")
    other = Browser(shop.base + "/paiement.html") if separate else None
    ready = threading.Event()
    typed = threading.Event()
    checked = threading.Event()
    calls = []
    retry = threading.Event()
    claim = "Je t’ai envoyé la validation du paiement."

    def prepare(b):
        with_device(b)
        if scenario == "expired":
            b.env_extra["BIP_TEST_URGENT_WINDOW_SECONDS"] = "5"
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
        # A long wait on the card can append a clock-only note after the tool result.
        def relevant(message):
            if message["role"] == "tool":
                return True
            content = str(message.get("content", "")).strip()
            if content.startswith("<!--bip:now "):
                content = content.partition("-->")[2].strip()
            # (nor the brake's note on the same call made twice: a purchase has a turn's limits)
            return message["role"] == "user" and content and not content.startswith("[System:") and "[bipagents:brake]" not in content

        last = next(m for m in reversed(body["messages"]) if relevant(m))
        calls.append((last["role"], str(last["content"])[-500:] if last["role"] == "tool" else str(last["content"])[:240]))
        if len(calls) == 1:
            return {"tool_calls": [{"index": 0, "id": "tc_start", "type": "function",
                                    "function": {"name": "mcp__bipagents__start_task",
                                                 "arguments": json.dumps({"title": "Billet", "instructions": f"Achète le billet à {limit} € maximum.", "purchase": not separate})}}]}
        if last.get("tool_call_id") == "tc_start":
            return {"content": "La recherche a commencé."}
        if "bip:task-rules" in str(last):
            ready.wait(20)
            if scenario == "no-call":
                return {"content": claim}
            if scenario in findings:
                return {"content": findings[scenario]}
            return tool("pay_with_card", dict(ARGS, amount="40") if scenario == "wrong-total" else ARGS, 1)
        if scenario == "restart" and not retry.is_set():
            # the card was waiting when the program stopped: its call is told as one that may have acted
            assert "Do not retry automatically" in json.dumps(body["messages"])
            retry.set()
            return tool("pay_with_card", ARGS, 3)
        if last["role"] == "tool" and "Now call confirm_payment" in last["content"]:
            typed.set()
            checked.wait(20)
            return tool("confirm_payment", {"button": "Valider le paiement"}, 2)
        if last.get("tool_call_id") == "tc_2" or (scenario in ("declined", "expired") and last.get("tool_call_id") == "tc_1"):
            retry.set()
            return tool("pay_with_card", ARGS, 3)
        if scenario == "purchase" and (last.get("tool_call_id") == "tc_3" or "bip:task\n" in str(last)):
            return {"content": "Le billet est payé."}
        return {"content": claim}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url, prepare=prepare)
        turn_on(b)
        card = {**CARD, "name": "Test Shop", "agents": ["wellness"], "sites": ["127.0.0.1"]}
        if scenario != "no-card":
            assert b.post("/v1/vault", headers=AUTH, json=card).status_code == 201
        root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        if separate:
            # another task has the agent's own browser: this one gets a second one, which never pays
            (b.data / "jobs").mkdir(exist_ok=True)
            (b.data / "jobs" / "tfeedfeed0001.json").write_text(json.dumps({
                "id": "tfeedfeed0001", "kind": "task", "agent": "wellness", "title": "Autre", "prompt": "Autre", "state": "running",
                "browser": "agent", "created": 1.0}))
        first = send(b, root, "purchase", f"Bonjour, achète pour moi le billet Stromae à {limit} € maximum avec ma carte Petits achats.")
        assert first.status_code == 200
        mine = lambda: [t for t in tasks(b) if t["title"] != "Autre"]
        assert wait_until(lambda: mine() and mine()[0].get("run_id"), timeout=15), calls
        job, = mine()
        if separate:
            folder = b.data / "browsers" / ("wellness--" + job["id"])
            assert folder.exists()
            (folder / "ports.json").write_text(json.dumps({"cdp": other.port, "vnc": other.port + 1}))
        elif scenario in findings:
            product = browser.run("document.body.innerText", "/produit.html")
            assert ("Rupture de stock" if scenario == "sold-out" else "En stock") in product
            assert "45,00 €" in product
        else:
            assert job["browser"] == "agent"
            browser.open(shop.base + "/paiement.html")
        if scenario == "no-place":
            # Fail only the atomic write that would put the card in the conversation.
            (b.data / "card-places.tmp").mkdir()
        ready.set()

        def cards():
            return page(b, root)["pending"]["approvals"]

        def texts():
            return [i.get("text") for i in page(b, root)["items"]]

        def delivered():
            return mine()[0].get("handed_back")

        def journal():
            return [e["outcome"] for e in b.get("/v1/vault/payments", headers=AUTH).json()["journal"]]

        if scenario in findings or scenario in ("separate", "no-card", "no-call", "wrong-total", "no-place"):
            assert wait_until(delivered, timeout=40), str(calls)
            # a total that can't be checked leaves the person the cart to pay themselves (since 23/12 a conversation's
            # request is a task: what its turn left them, the task does)
            assert [c["run_id"][:9] for c in cards()] == ["bip-cart-"] * (scenario == "wrong-total") and not urgent_pushes(fakes)
            assert journal().count("asked") == int(scenario == "no-place")
            assert not any("navigateur principal" in (t or "") for t in texts()), texts()
            assert scenario == "no-call" or not any(claim in (t or "") for t in texts()), texts()
            assert not any("bip:handover" in call[1] for call in calls), str(calls)
            report = mine()[0]["report"]
            if scenario in findings or scenario == "no-call":
                expected = "Je n’ai rien payé, aucune demande de paiement n’est partie."
                # what the task said follows the one certain line, a false claim included
                expected += "\n\n" + findings.get(scenario, claim)
                assert report == expected
                assert texts().count(expected) == 1, texts()
                assert "task_payment" not in mine()[0]
            else:
                need = {"no-card": "carte utilisable", "wrong-total": "total vérifiable",
                        "no-place": "validation n’a pas pu aboutir", "separate": "page de paiement"}[scenario]
                assert need in report and report in texts(), texts()
            assert not any(line.startswith("POST") for line in shop.log())
            return

        assert wait_until(lambda: urgent_pushes(fakes) or delivered(), timeout=40), str(calls)
        assert urgent_pushes(fakes), str(calls)
        push, = urgent_pushes(fakes)
        assert push["c"] == root
        waiting, = cards()
        assert waiting["session_id"] == page(b, root)["thread"]["tip"] != job["session_id"]
        payment = waiting["request_id"]
        assert waiting["run_id"] == push["run_id"] == "bip-pay-" + payment
        assert waiting["command"].startswith(f"Card payment {payment}: 45.00 EUR on 127.0.0.1")
        assert waiting["after"] in [item["id"] for item in page(b, root)["items"]]
        assert claim not in texts() and not delivered()
        assert not any(browser.values()["paiement.html"].values())
        assert not any(line.startswith("POST") for line in shop.log())
        if scenario == "purchase":
            busy = b.data / "browsers" / "wellness" / "busy"
            previous = busy.stat().st_mtime_ns
            assert wait_until(lambda: busy.stat().st_mtime_ns > previous, timeout=20)
            assert cards()[0]["request_id"] == payment
            assert b.post(f"/v1/vault/payments/{payment}/approve", headers=AUTH, json={"code": CODE}).status_code == 204
        if scenario == "restart":
            b.process.kill()
            b.process.wait(timeout=10)
            b.restart()
            assert not cards()
            late = b.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": waiting["run_id"],
                          "request_id": payment, "choice": "once"})
            assert late.status_code in (404, 409), late.text
        elif scenario != "expired":
            choice = "once" if scenario == "purchase" else "deny"
            assert b.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": waiting["run_id"],
                          "request_id": payment, "choice": choice}).status_code == 200
        if scenario == "purchase":
            assert typed.wait(20), journal()
            assert browser.values()["paiement.html"]["titulaire"] == "Test Shop"
            assert not any(line.startswith("POST") for line in shop.log())
            checked.set()
        assert wait_until(delivered, timeout=45), str(calls) + str(journal())
        assert retry.is_set() and any("already requested a payment" in c[1] for c in calls), str(calls)
        assert [c["run_id"][:9] for c in cards()] == ["bip-cart-"] * (scenario == "expired")
        assert len(urgent_pushes(fakes)) == journal().count("asked") == 1
        if scenario == "expired":
            assert "too_late" in journal()
        assert claim not in texts(), texts()
        # the answered line, on both phones: what, where, which card, in their language; never an id nor the question's words
        lines = [i["approval"] for i in page(b, root)["items"] if i["kind"] == "approval"]
        assert "pay_" not in json.dumps([{**line, "run_id": "", "request_id": ""} for line in lines]), lines
        if scenario == "purchase":
            assert [(line["bip_summary"], line["command"], line["description"]) for line in lines] == [
                ("45 € sur 127.0.0.1, carte Petits achats", None, None)]
        expected = int(scenario == "purchase")
        assert journal().count("typed") == journal().count("clicked") == expected, str(calls) + str(journal())
        assert [line for line in shop.log() if line.startswith("POST")] == ["POST /payer card=ok"] * expected
    finally:
        ready.set()
        checked.set()
        fake.stop()
        if other:
            other.stop()
        browser.stop()
        shop.stop()
