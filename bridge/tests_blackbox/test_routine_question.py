"""The one question of a routine (bridge-rs/src/routines.rs `ask_once`), on the native engine, the clock as in service.
The model decides whether to ask; what is proved here is what the bridge does with it: one card once the run is over,
silent or not, « Oui » done now with what that run found and every time after, « Non » or silence never asked again."""
from contextlib import closing
import json
import time

import pytest

from bbkit.common import AUTH, boite_items
from bbkit.servers import wait_until
from test_empty_sessions import idle
from test_lab_automations import pilot
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import send

WORDS = "Relève la serre 749."
ADDED = "Compare avec le relevé d'avant."
QUESTION = "Veux-tu que je compare avec le relevé d'avant ?"
OFFERED = "One question is yours"


def text(message):
    content = message.get("content") or ""
    return content if isinstance(content, str) else "".join(p.get("text", "") for p in content)


def tool(called, **arguments):
    return {"tool_calls": [{"index": 0, "id": f"c{time.time_ns()}", "type": "function",
                            "function": {"name": called, "arguments": json.dumps(arguments)}}]}


class Greenhouse:
    """A model that asks its question each time it is offered one, and tries again when it is not."""

    def __init__(self, report):
        self.report, self.bridge, self.runs, self.resumed, self.told, self.during = report, None, [], [], [], []
        self.asks, self.insists, self.meddles, self.breaks = True, False, False, False

    def cards(self):
        items = self.bridge.get("/v1/approvals", headers=AUTH, params={"agent": "wellness"}).json()["items"]
        return [c for c in items if c["run_id"].startswith("bip-rout-")]

    def end(self):
        return {"content": self.report} if self.report else tool("finish_silently")

    def __call__(self, body):
        if not body.get("stream"):
            return {"content": "Bonjour."}
        messages = body["messages"]
        last = max(i for i, m in enumerate(messages) if m["role"] == "user")
        said, results = text(messages[last]), [text(m) for m in messages[last + 1:] if m["role"] == "tool"]
        if "<!--bip:card" in said:
            if results:
                self.told.append(results[-1])
            elif self.meddles:
                return tool("mcp__bipagents__routine_schedule", action="update", name="Serre", prompt=ADDED)
            self.resumed.append((said, "\n".join(text(m) for m in messages[:last])))
            return {"content": "Deux degrés de plus. Je le ferai à chaque fois, dis stop quand tu veux."}
        if "Stop" in said:
            return {"content": "D'accord."} if results else tool(
                "mcp__bipagents__routine_schedule", action="update", name="Serre", prompt=WORDS)
        if "serre 749" not in said:
            return {"content": "Bonjour."}
        if results and "Relevé 749-B" not in results[-1]:
            self.told.append(results[-1])
            self.during.append(len(self.cards()))
            return {"http_status": 400} if self.breaks else self.end()
        if not results:
            self.runs.append(said)
            return tool("mcp__bipagents__routine_schedule", action="run", name="Relevé 749-B")  # its data: the marker
        if self.asks and OFFERED in said or self.insists:
            return tool("mcp__bipagents__routine_schedule", action="update", name="Serre", prompt=ADDED, question=QUESTION)
        return self.end()


def as_installed(b):
    """An install of the bridge's own: it follows its cards (card_place.rs `watch`), as every place does."""
    wellness = b.config["agents"]["Wellness"]
    b.config["hermes"]["hub_url"] = wellness["hermes_url"]
    wellness["hermes_url"] += "/p/wellness"


@pytest.fixture(params=[None, "21 °C dans la serre."], ids=["silent", "told"])
def place(bridges, request):
    model = Greenhouse(request.param)
    fake = MockOpenAI(model).start()
    try:
        b = model.bridge = _setup_rust_bridge(bridges, fake.url, prepare=as_installed)
        pilot(b)
        made = b.post("/v1/agents/wellness/routines", headers=AUTH,
                      json={"name": "Serre", "schedule": "every 2h", "prompt": WORDS, "muted": request.param is None})
        assert made.status_code == 200, made.text
        b.stop()
        # its first run by the clock
        path = b.state_dir / "routines.json"
        book = json.loads(path.read_text())
        book["routines"][0].update(next_run=int(time.time()) - 60)
        path.write_text(json.dumps(book))
        b.start(write=False)
        yield b, model
    finally:
        fake.stop()


def job(b):
    return b.get("/v1/agents/wellness/routines", headers=AUTH).json()["jobs"][0]


def again(b, model):
    """One more run, asked on its page, over."""
    n, rid = len(model.runs), job(b)["id"]
    assert b.post(f"/v1/routines/{rid}/run", headers=AUTH).status_code == 200
    assert wait_until(lambda: len(model.runs) == n + 1, timeout=30), b.log_tail()
    assert wait_until(lambda: job(b)["state"] == "scheduled", timeout=30), b.log_tail()
    return model.runs[-1]


def reports(b):
    return [i["text"] for i in boite_items(b)]


def pushed(b, card):
    return [n for n in journal(b) if n.get("ref") == card["request_id"]]


def asked(b, model):
    assert wait_until(lambda: model.cards(), timeout=60), b.log_tail()
    [card] = model.cards()
    assert (card["bip_summary"], card["choices"]) == (QUESTION, ["once", "deny"]), card
    assert card["bip_detail"].endswith(f": {ADDED}") and "Serre" in card["bip_detail"], card
    # not while its run was going on, whose report stays what it was
    assert model.during == [0] and "Asked" in model.told[0], (model.during, model.told)
    assert wait_until(lambda: len(pushed(b, card)) == 1, timeout=20), journal(b)
    assert reports(b) == ([model.report] if model.report else [])
    assert (job(b)["prompt"], job(b)["last_status"]) == (WORDS, "sent" if model.report else "muted"), job(b)
    return card


def answer(b, card, choice):
    r = b.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": card["run_id"], "choice": choice})
    assert r.status_code == 200, r.text


def oui(b, model):
    """The question answered « Oui », its follow-up told."""
    card = asked(b, model)
    heard = len(reports(b))
    answer(b, card, "once")
    # the click itself wrote the routine and made it heard: no turn of the model has begun yet
    assert (job(b)["prompt"], job(b)["muted"], model.resumed) == (f"{WORDS}\n{ADDED}", False, [])
    assert wait_until(lambda: len(reports(b)) == heard + 1, timeout=60), b.log_tail()


def test_the_click_writes_the_routine_whatever_the_model_does_next(place):
    b, model = place
    model.meddles = True
    oui(b, model)
    # it changed the routine again in the turn after « Oui »: refused, no second card
    assert "no question now" in model.told[-1] and not model.cards(), model.told
    assert job(b)["prompt"] == f"{WORDS}\n{ADDED}"


def test_oui_goes_on_at_once_with_what_the_run_found(place):
    b, model = place
    oui(b, model)
    assert "Deux degrés de plus" in reports(b)[-1]
    [(note, before)] = model.resumed
    assert "do it now with what that run found" in note and "ALLOWED" in note, note
    assert "Relevé 749-B" in before, "the run's own data, not a new run"
    assert len(model.runs) == 1


def test_a_silent_routine_is_heard_after_oui_and_silent_again_after_stop(place):
    b, model = place
    oui(b, model)
    silent, model.report = model.report is None, "Un degré de moins."
    model.asks = False
    again(b, model)
    assert wait_until(lambda: reports(b)[-1] == "Un degré de moins.", timeout=30), reports(b)
    # « stop » in the conversation: at once, no card, silent again if it was; and it never asks again
    root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
    assert send(b, root, "stop-0001", "Stop les comparaisons.").status_code == 200
    assert wait_until(lambda: job(b)["prompt"] == WORDS, timeout=30), b.log_tail()
    idle(b, root)
    assert job(b)["muted"] is silent and not model.cards()
    heard, model.asks = len(reports(b)), True
    assert OFFERED not in again(b, model)
    time.sleep(3)
    assert len(reports(b)) == heard + (not silent) and not model.cards()


def test_a_paused_routine_does_it_now_without_promising_every_time(place):
    b, model = place
    card = asked(b, model)
    assert b.post(f"/v1/routines/{job(b)['id']}/pause", headers=AUTH).status_code == 200
    answer(b, card, "once")
    assert wait_until(lambda: model.resumed, timeout=60), b.log_tail()
    assert "the routine is paused: not « every time »" in model.resumed[0][0], model.resumed[0][0]


def test_a_run_that_fails_after_its_question_shows_no_card_and_may_ask_later(place):
    b, model = place
    model.breaks = True
    assert wait_until(lambda: model.during, timeout=60), b.log_tail()
    book = b.state_dir / "routines.json"
    row = lambda: json.loads(book.read_text())["routines"][0]
    assert wait_until(lambda: "change" not in row(), timeout=90), (row(), b.log_tail())
    time.sleep(3)
    assert not model.cards() and row()["asked"]["yes"] and row()["prompt"] == WORDS
    assert not [n for n in journal(b) if n.get("type") == "routine_request"], journal(b)


@pytest.mark.parametrize("choice", ["deny", None], ids=["non", "silence"])
def test_non_or_silence_is_never_asked_again(place, choice):
    b, model = place
    card = asked(b, model)
    heard = reports(b)
    if choice:
        answer(b, card, choice)
        time.sleep(5)
        assert not model.resumed and reports(b) == heard, "nothing to go on with"
        assert (job(b)["prompt"], job(b)["muted"]) == (WORDS, model.report is None)
    assert OFFERED not in again(b, model)
    # not even when the model insists, nor after a restart
    b.restart(write=False)
    model.insists = True
    again(b, model)
    assert wait_until(lambda: len(model.told) == 2, timeout=20) and "no question now" in model.told[-1], model.told
    assert [c["run_id"] for c in model.cards()] == ([] if choice else [card["run_id"]])
    assert len(pushed(b, card)) == 1
    with closing(b.db()) as db:
        assert db.execute("SELECT count(*) FROM outbox").fetchone()[0] == (3 if model.report else 0)
