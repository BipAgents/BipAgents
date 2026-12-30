"""The one question of a routine (bridge-rs/src/routines.rs `ask_once`), on the native engine, the clock as in service.
Its first report told, the model is asked one thing more in that very run; what is proved here is what the bridge does with
the answer: one card once the run is over, muted or not, « Oui » done now with what that run found and every time after,
« Non », silence or nothing to ask never looked at again."""
from contextlib import closing
import json
import threading
import time

import pytest

from bbkit.common import AUTH, boite_items
from bbkit.servers import wait_until
from test_empty_sessions import idle
from test_lab_automations import phase, pilot
from test_lab_dispatch import crash
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import send

WORDS = "Relève la serre 749."
ADDED = "Compare avec le relevé d'avant."
QUESTION = "Veux-tu que je compare avec le relevé d'avant ?"
ASKED = "<!--bip:ask"
ANSWER = f"asked: relève\nkind: B\nquestion: {QUESTION}\nadd: {ADDED}"


def text(message):
    content = message.get("content") or ""
    return content if isinstance(content, str) else "".join(p.get("text", "") for p in content)


def tool(called, **arguments):
    return {"tool_calls": [{"index": 0, "id": f"c{time.time_ns()}", "type": "function",
                            "function": {"name": called, "arguments": json.dumps(arguments)}}]}


class Greenhouse:
    """A model that reads its data, tells it, then answers what it is asked about the routine."""

    def __init__(self):
        self.report, self.answer, self.bridge = "21 °C dans la serre.", ANSWER, None
        self.runs, self.resumed, self.offers, self.during = [], [], [], []
        self.slow = None        # the question answered only once this is set

    def cards(self):
        items = self.bridge.get("/v1/approvals", headers=AUTH, params={"agent": "wellness"}).json()["items"]
        return [c for c in items if c["run_id"].startswith("bip-rout-")]

    def __call__(self, body):
        if not body.get("stream"):
            return {"content": "Bonjour."}
        messages = body["messages"]
        last = max(i for i, m in enumerate(messages) if m["role"] == "user")
        said, results = text(messages[last]), [text(m) for m in messages[last + 1:] if m["role"] == "tool"]
        if ASKED in said:
            self.offers.append((said, "\n".join(text(m) for m in messages[:last]), body.get("tools")))
            if self.slow:
                self.slow.wait(60)
                return {"content": self.answer}
            self.during.append(len(self.cards()))
            return self.answer if isinstance(self.answer, dict) else {"content": self.answer} if self.answer else {"http_status": 400}
        if "<!--bip:card" in said:
            self.resumed.append((said, "\n".join(text(m) for m in messages[:last])))
            return {"content": "Deux degrés de plus. Je le ferai à chaque fois, dis stop quand tu veux."}
        if "Stop" in said:
            return {"content": "D'accord."} if results else tool(
                "mcp__bipagents__routine_schedule", action="update", name="Serre", prompt=WORDS)
        if "serre 749" not in said:
            return {"content": "Bonjour."}
        if results:
            return {"content": self.report or "[SILENT]"} if self.report or not self.offer else tool("finish_silently")
        self.runs.append((said, body.get("tools")))
        return tool("mcp__bipagents__routine_schedule", action="run", name="Relevé 749-B")  # its data: the marker


def as_installed(b):
    """An install of the bridge's own: it follows its cards (card_place.rs `watch`), as every place does."""
    wellness = b.config["agents"]["Wellness"]
    b.config["hermes"]["hub_url"] = wellness["hermes_url"]
    wellness["hermes_url"] += "/p/wellness"


@pytest.fixture
def first():
    """What the model does otherwise from its very first run."""
    return {}


@pytest.fixture(params=[(True, True), (False, True), (False, False)], ids=["muted", "told", "told-at-home"])
def place(bridges, request, first):
    model = Greenhouse()
    vars(model).update(first)
    model.slow = model.slow and threading.Event()
    model.muted, model.offer = request.param
    fake = MockOpenAI(model, question=model).start()
    try:
        b = model.bridge = _setup_rust_bridge(bridges, fake.url, prepare=as_installed)
        if model.offer:
            pilot(b)
        made = b.post("/v1/agents/wellness/routines", headers=AUTH,
                      json={"name": "Serre", "schedule": "every 2h", "prompt": WORDS, "muted": model.muted})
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
        if model.slow:
            model.slow.set()
        fake.stop()


def job(b):
    return b.get("/v1/agents/wellness/routines", headers=AUTH).json()["jobs"][0]


def row(b):
    return json.loads((b.state_dir / "routines.json").read_text())["routines"][0]


def again(b, model):
    """One more run, asked on its page, over."""
    n, rid = len(model.runs), job(b)["id"]
    assert b.post(f"/v1/routines/{rid}/run", headers=AUTH).status_code == 200
    assert wait_until(lambda: len(model.runs) == n + 1, timeout=30), b.log_tail()
    assert wait_until(lambda: job(b)["state"] == "scheduled", timeout=30), b.log_tail()
    time.sleep(3)


def reports(b):
    return [i["text"] for i in boite_items(b)]


def pushed(b, card):
    return [n for n in journal(b) if n.get("ref") == card["request_id"]]


def asked(b, model):
    assert wait_until(lambda: model.cards(), timeout=60), b.log_tail()
    [card] = model.cards()
    assert (card["bip_summary"], card["choices"]) == (QUESTION, ["once", "deny"]), card
    assert card["bip_detail"].endswith(f": {ADDED}") and "Serre" in card["bip_detail"], card
    # asked in its run, of its own words and what it found, with the same tools (the prompt cache), no card meanwhile
    [(ask, before, tools)] = model.offers
    assert WORDS in ask and "Relevé 749-B" in before and before.endswith(model.report) and tools == model.runs[0][1], ask
    assert model.during == [0] and ASKED not in model.runs[0][0], model.runs
    assert wait_until(lambda: len(pushed(b, card)) == 1, timeout=20), journal(b)
    assert reports(b) == ([] if model.muted else [model.report])
    assert (job(b)["prompt"], job(b)["last_status"]) == (WORDS, "muted" if model.muted else "sent"), job(b)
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


def test_oui_goes_on_at_once_with_what_the_run_found(place):
    b, model = place
    oui(b, model)
    assert "Deux degrés de plus" in reports(b)[-1]
    [(note, before)] = model.resumed
    assert QUESTION in note and "do it now with what that run found" in note and "ALLOWED" in note, note
    # the run's own data, not a new run; the question itself was never part of the conversation
    assert "Relevé 749-B" in before and ASKED not in before and "kind: B" not in before
    assert len(model.runs) == 1


def test_a_muted_routine_is_heard_after_oui_and_muted_again_after_stop(place):
    b, model = place
    oui(b, model)
    model.report = "Un degré de moins."
    again(b, model)
    assert wait_until(lambda: reports(b)[-1] == "Un degré de moins.", timeout=30), reports(b)
    # « stop » in the conversation: at once, no card, muted again if it was; and it never asks again
    root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
    assert send(b, root, "stop-0001", "Stop les comparaisons.").status_code == 200
    assert wait_until(lambda: job(b)["prompt"] == WORDS, timeout=30), b.log_tail()
    idle(b, root)
    assert job(b)["muted"] is model.muted and not model.cards()
    heard = len(reports(b))
    again(b, model)
    assert len(reports(b)) == heard + (not model.muted) and not model.cards() and len(model.offers) == 1


def test_a_paused_routine_does_it_now_without_promising_every_time(place):
    b, model = place
    card = asked(b, model)
    assert b.post(f"/v1/routines/{job(b)['id']}/pause", headers=AUTH).status_code == 200
    answer(b, card, "once")
    assert wait_until(lambda: model.resumed, timeout=60), b.log_tail()
    assert "the routine is paused: not « every time »" in model.resumed[0][0], model.resumed[0][0]


@pytest.mark.parametrize("first", [{"report": None}], ids=[""])
def test_a_run_with_nothing_to_tell_asks_nothing_the_first_told_does(place):
    b, model = place
    assert wait_until(lambda: model.runs, timeout=60) and wait_until(lambda: job(b)["state"] == "scheduled", timeout=30)
    time.sleep(3)
    assert not model.offers and "asked" not in row(b)
    model.report = "21 °C dans la serre."
    again(b, model)
    assert wait_until(lambda: model.cards(), timeout=20) and len(model.offers) == 1


@pytest.mark.parametrize("first", [{"answer": "asked: préviens\nkind: A"}], ids=[""])
def test_nothing_to_ask_is_asked_once(place):
    b, model = place
    assert wait_until(lambda: row(b).get("asked") == {"at": 0.0}, timeout=60), (row(b), b.log_tail())
    again(b, model)
    assert len(model.offers) == 1 and not model.cards()
    assert not [n for n in journal(b) if n.get("type") == "routine_request"], journal(b)


@pytest.mark.parametrize("first", [{"answer": None}], ids=[""])
def test_a_model_that_fails_there_costs_the_report_nothing_and_is_asked_another_time(place):
    b, model = place
    assert wait_until(lambda: model.offers, timeout=60), b.log_tail()
    assert wait_until(lambda: job(b)["last_status"] == ("muted" if model.muted else "sent"), timeout=30), job(b)
    assert "asked" not in row(b)
    model.answer = ANSWER
    again(b, model)
    assert wait_until(lambda: model.cards(), timeout=20), b.log_tail()


@pytest.mark.parametrize("first", [{"answer": tool("mcp__bipagents__routine_schedule", action="pause", name="Serre")}], ids=[""])
def test_a_tool_called_there_never_runs(place):
    b, model = place
    assert wait_until(lambda: row(b).get("asked") == {"at": 0.0}, timeout=60), (row(b), b.log_tail())
    assert job(b)["enabled"] and len(model.offers) == 1 and not model.cards()


def slow(b, model):
    """Its first run over and told, the question still at the model."""
    assert wait_until(lambda: model.offers, timeout=60), b.log_tail()
    assert wait_until(lambda: job(b)["state"] == "scheduled", timeout=10), "over for its person at its report"
    assert job(b)["last_status"] == ("muted" if model.muted else "sent") and "asked" not in row(b)
    assert reports(b) == ([] if model.muted else [model.report])


@pytest.mark.parametrize("first", [{"slow": True}], ids=[""])
def test_a_slow_question_holds_nothing_and_a_crash_loses_only_it(place):
    b, model = place
    slow(b, model)
    # the run's own conversation is free (a card it asked, answered now, goes on there)
    with closing(b.db()) as db:
        thread, = db.execute("SELECT id FROM threads WHERE kind='routine'").fetchone()
    assert send(b, thread, "word-0001", "Bonjour ?").status_code == 200
    page = lambda: b.get(f"/v1/threads/{thread}/timeline", headers=AUTH, params={"agent": "wellness"}).json()
    assert wait_until(lambda: any(i.get("text") == "Bonjour." for i in page()["items"]), timeout=20), page()
    crash(b)
    b.start(write=False)
    model.slow.set()
    time.sleep(8)
    assert reports(b) == ([] if model.muted else [model.report]) and len(model.runs) == 1, "nothing done again"
    assert not model.cards() and "asked" not in row(b)
    again(b, model)
    assert wait_until(lambda: model.cards(), timeout=20) and len(model.offers) == 2


@pytest.mark.parametrize("first", [{"slow": True}], ids=[""])
def test_no_card_while_the_place_moves_or_is_in_maintenance(place):
    b, model = place
    slow(b, model)
    moves = not model.offer or model.muted
    if moves:
        assert b.post("/v1/place/move/drain", headers=AUTH, json={}).json()["quiet"]
    else:
        phase(b, "maintenance")
    model.slow.set()
    time.sleep(6)
    assert not model.cards() and "asked" not in row(b)
    if moves:
        assert b.post("/v1/place/move/resume", headers=AUTH, json={}).status_code == 200
        again(b, model)
    else:
        phase(b, "active")
    assert wait_until(lambda: model.cards(), timeout=20), b.log_tail()


@pytest.mark.parametrize("first", [{"slow": True}], ids=[""])
def test_no_card_before_a_report_its_person_has_not_got(place):
    b, model = place
    if model.muted or not model.offer:
        return
    with closing(b.db()) as db, db:
        db.execute("CREATE TRIGGER refuse BEFORE INSERT ON notifications WHEN NEW.type='boite' "
                   "BEGIN SELECT RAISE(ABORT,'journal offline'); END")
    assert wait_until(lambda: model.offers, timeout=60) and wait_until(lambda: b.logged("delivery pending"), timeout=20), b.log_tail()
    model.slow.set()
    time.sleep(6)
    assert not reports(b) and not model.cards() and "asked" not in row(b)


@pytest.mark.parametrize("choice", ["deny", None], ids=["non", "silence"])
def test_non_or_silence_is_never_asked_again(place, choice):
    b, model = place
    card = asked(b, model)
    heard = reports(b)
    if choice:
        answer(b, card, choice)
        time.sleep(5)
        assert not model.resumed and reports(b) == heard, "nothing to go on with"
        assert (job(b)["prompt"], job(b)["muted"]) == (WORDS, model.muted)
    again(b, model)
    # nor after a restart
    b.restart(write=False)
    again(b, model)
    assert len(model.offers) == 1
    assert [c["run_id"] for c in model.cards()] == ([] if choice else [card["run_id"]])
    assert len(pushed(b, card)) == 1
    with closing(b.db()) as db:
        assert db.execute("SELECT count(*) FROM outbox").fetchone()[0] == (0 if model.muted else 3)
