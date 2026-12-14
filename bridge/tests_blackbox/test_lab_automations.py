"""HTTP neighbours of the native RV13 probes. Real clocks and isolated local fakes."""
from contextlib import closing
import json
import time

import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, not_done, text_of
from bbkit.servers import wait_until
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge


def phase(bridge, value):
    with closing(bridge.db()) as db, db:
        assert db.execute("UPDATE lab_migration SET phase=? WHERE singleton=1", (value,)).rowcount == 1


def pilot(bridge):
    bridge.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
    bridge.restart()


@pytest.fixture(params=["checking", "maintenance"])
def paused(request):
    return request.param


def test_link_batch_untouched_until_activation(bridges, fakes, paused):
    from test_triggers import make, setup, turns, with_main

    with_main(fakes)
    b = setup(bridges, fakes, batch_seconds=3)
    b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
    b.start()
    event = make(b, agent="wellness", name="Courses", prompt="Note mes courses.", kind="link")
    link = event["link"]["path"]
    assert b.post(link, json={"text": "pommes"}).status_code == 202
    phase(b, paused)
    queue = b.state_dir / "triggers.json"
    before = queue.read_bytes()
    refused = b.post(link, json={"text": "NE_JAMAIS_728"})
    assert refused.status_code == 423
    manual = b.post(f"/v1/triggers/{event['id']}/run", headers=AUTH, json={"text": "test"})
    assert manual.status_code == 423 and "Retry-After" not in manual.headers
    assert manual.json() == {"detail": "This account is read-only while it is being repaired."}
    if paused == "checking":
        assert "Retry-After" not in refused.headers and refused.json() == manual.json()
    else:
        assert refused.headers["Retry-After"] == "60"
    assert b.post("/v1/proactive/passes", headers=AUTH).status_code == 423
    time.sleep(5)
    assert not turns(fakes) and queue.read_bytes() == before
    phase(b, "active")
    assert wait_until(lambda: turns(fakes), timeout=20)
    time.sleep(2)
    turn, = turns(fakes)
    assert "pommes" in turn["input"] and "NE_JAMAIS_728" not in turn["input"]
    row, = json.loads(queue.read_text())["triggers"]
    assert not row["pending"] and len(row["fired"]) == 1 and row["events_total"] == 1


def test_link_maintenance_requires_an_explicit_retry(bridges, fakes):
    from test_triggers import make, setup, turns, with_main

    with_main(fakes)
    b = setup(bridges, fakes, hook_per_minute=1)
    b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
    b.start()
    event = make(b, agent="wellness", name="Courses", prompt="Note mes courses.", kind="link")
    link = event["link"]["path"]
    disabled = make(b, agent="wellness", name="Arrêt", prompt="Note.", kind="link")
    assert b.patch(f"/v1/triggers/{disabled['id']}", headers=AUTH, json={"enabled": False}).status_code == 200
    phase(b, "maintenance")
    queue = b.state_dir / "triggers.json"

    def queue_state():
        stat = queue.stat()
        return stat.st_ino, stat.st_mtime_ns, queue.read_bytes()

    def marker():
        with closing(b.db()) as db, db:
            return db.execute("SELECT phase,generation,dirty FROM lab_migration").fetchone()

    before, frozen = queue_state(), marker()

    for path, status in [("/hook/" + "x" * 43, 404), (disabled["link"]["path"], 409)]:
        denied = b.post(path, content=b"test")
        assert denied.status_code == status and "Retry-After" not in denied.headers
    data = {"text": "P5_UNIQUE_728"}
    refused = b.post(link, json=data)
    assert refused.status_code == 423 and refused.headers["Retry-After"] == "60"
    assert refused.json() == {"detail": "Temporary maintenance. This event was not queued. Please retry later."}
    assert queue_state() == before and marker() == frozen and not turns(fakes)

    phase(b, "active")
    time.sleep(1)  # several scheduler ticks without a sender
    assert queue_state() == before and not turns(fakes)
    sent = b.post(link, json=data)  # only this POST may consume the one-call limit
    assert sent.status_code == 202 and sent.json() == {"ok": True} and "Retry-After" not in sent.headers

    def row():
        return next(t for t in json.loads(queue.read_text())["triggers"] if t["id"] == event["id"])

    assert wait_until(lambda: row()["runs"], timeout=20)
    turn, = turns(fakes)
    assert turn["input"].count(data["text"]) == 1
    saved = row()
    assert not saved["pending"] and saved["events_total"] == len(saved["fired"]) == len(saved["runs"]) == 1
    assert saved["runs"][0]["events"] == 1


def test_imap_idle_keeps_uid_and_reads_once(bridges, fakes, paused):
    from test_triggers import add_mailbox, mail, mail_setup, make, turns, with_main

    with_main(fakes)
    b, _ = mail_setup(bridges, fakes)
    pilot(b)
    assert add_mailbox(b, fakes).status_code == 201
    account = b.get("/v1/mail/accounts", headers=AUTH).json()["accounts"][0]["id"]
    make(b, name="Factures", prompt="Vérifie le montant.", kind="mail",
         mail={"account": account, "from": "banque.example", "words": "facture"})
    assert wait_until(lambda: fakes.imap.idling >= 1, timeout=20)
    cursor = b.state_dir / "triggers-mail.json"
    before = cursor.read_bytes()
    phase(b, paused)
    fakes.imap.add("INBOX", 104, mail(104, "Banque <info@banque.example>", "Facture",
                                      "Montant 42", "<unique@banque.example>"))
    time.sleep(4)
    assert not turns(fakes) and cursor.read_bytes() == before
    phase(b, "active")
    assert wait_until(lambda: turns(fakes), timeout=30)
    time.sleep(3)
    turn, = turns(fakes)
    assert "Montant 42" in turn["input"]
    assert json.loads(cursor.read_text())[account]["last_uid"] == 104


def test_offer_card_is_still_waiting(bridges, fakes, paused):
    from test_offers import answer, luggage, make, offer_cards, place

    b = place(bridges, fakes)
    make(b, luggage())
    card, = offer_cards(b)
    pilot(b)
    phase(b, paused)
    assert answer(b, card, "once").status_code == 423
    time.sleep(6)
    assert not fakes.hermes.started
    assert [c["run_id"] for c in offer_cards(b)] == [card["run_id"]]
    phase(b, "active")
    assert answer(b, card, "once").status_code == 200
    assert wait_until(lambda: fakes.hermes.started, timeout=20)
    assert answer(b, card, "once").status_code == 404
    time.sleep(3)
    turn, = fakes.hermes.started.values()
    assert "Your person said yes to your offer" in turn["input"]


def test_watcher_person_and_schedule_share_the_pause(bridges, fakes, paused):
    from test_watchers import podman_runs, setup, turns

    b, _, conn, _ = setup(bridges, fakes)
    pilot(b)
    phase(b, paused)
    b.config["watchers"]["tick_seconds"] = 0.3
    b.restart()
    for wait in ("true", "false"):
        assert b.post(f"/v1/agents/vie/connectors/{conn['id']}/run", headers=AUTH,
                      params={"wait": wait}).status_code == 423
    time.sleep(3)
    assert not podman_runs(b) and not turns(fakes)
    phase(b, "active")
    assert wait_until(lambda: podman_runs(b), timeout=20)
    time.sleep(3)
    assert len(podman_runs(b)) == 1 and not turns(fakes)


@pytest.mark.parametrize("retry", [False, True])
def test_long_pause_keeps_explicit_silence(bridges, paused, retry):
    requests = []

    def model(body):
        if body.get("stream"):
            requests.append(body)
        return {"tool_calls": [{"index": 0, "id": "quiet", "type": "function",
                                "function": {"name": "finish_silently", "arguments": "{}"}}]}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        pilot(b)
        made = b.post("/v1/agents/wellness/routines", headers=AUTH,
                      json={"name": "Silence", "schedule": "every 24h", "prompt": "Ne dis rien."})
        assert made.status_code == 200, made.text
        rid = made.json()["job"]["id"]
        phase(b, paused)
        # On the MCP wire a policy refusal is a plain reply (tool_answers::settle).
        # Three consecutive refusals must not trip the Hermes circuit breaker.
        for _ in range(3):
            refusal = call(b, "routine_schedule", {"action": "run", "name": "Silence"})
            assert not_done(refusal), refusal
            assert text_of(refusal) == "Not started: this account is read-only (423)."
        path = b.state_dir / "routines.json"
        book = json.loads(path.read_text())
        r = next(x for x in book["routines"] if x["id"] == rid)
        due = time.time() - 3 * 3600
        if retry:
            r.setdefault("frame", {})["retry_at"] = due
        else:
            r["next_run"] = due
        path.write_text(json.dumps(book))
        time.sleep(22)
        assert not requests and json.loads(path.read_text()) == book
        phase(b, "active")

        def finished():
            item = next(x for x in json.loads(path.read_text())["routines"] if x["id"] == rid)
            return item.get("last_status") == "silent" and item["next_run"] > time.time()

        assert wait_until(finished, timeout=35), b.log_tail()
        b.restart()
        time.sleep(22)
        request, = requests
        assert any(t["function"]["name"] == "finish_silently" for t in request["tools"])
        with closing(b.db()) as db, db:
            assert not db.execute("SELECT * FROM outbox").fetchall()
            assert not db.execute("SELECT * FROM lab_deliveries").fetchall()
        assert not journal(b)
    finally:
        fake.stop()
