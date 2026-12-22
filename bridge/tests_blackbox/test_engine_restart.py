"""What the program's stop cuts in our own engine (it lives in the bridge): the real program stopped, by SIGTERM or by
SIGKILL, and started again on the same files. A message says so once, a task goes on by itself and never does an action
twice, an event of a routine comes back. The model and the connector (`send_email`, `buy`, `save_file`) are local."""
import http.server
import json
import threading
import time
from pathlib import Path

import pytest

from bbkit.common import AUTH, tasks
from bbkit.mcp import call
from bbkit.servers import wait_until
from test_jobs import french_place
from test_lab_automations import pilot
from test_mailbox import add_mailbox, mails, PASSWORD
from test_notifications_journal import journal
from test_rust_agent_122_parity import MCP_TOKEN, MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send
from test_triggers import FAST, mail, make

LINE = "J’ai été interrompu. Renvoie ton message."
UNKNOWN = "Do not retry automatically"
ASK = "Peux-tu regarder la météo de demain pour moi ?"
PAGE = "Un passage de la page lue. " * 700


class Connector:
    """A connector of the person's: its tools act at once (`acted`), then answer when `answers` is set. `read_page` only
    reads: a long page, at once."""

    def __init__(self):
        self.acted, self.started, self.answers = [], threading.Event(), threading.Event()
        self.answers.set()
        parent = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)))
                method, result = body.get("method"), {}
                if method == "initialize":
                    result = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                              "serverInfo": {"name": "outside", "version": "1"}}
                elif method == "tools/list":
                    result = {"tools": [{"name": n, "description": n, "inputSchema": {"type": "object", "properties": {}}}
                                        for n in ("send_email", "buy", "save_file", "read_page")]}
                elif method == "tools/call" and body["params"]["name"] == "read_page":
                    result = {"content": [{"type": "text", "text": PAGE}]}
                elif method == "tools/call":
                    parent.acted.append(body["params"]["name"])
                    parent.started.set()
                    parent.answers.wait(90)
                    result = {"content": [{"type": "text", "text": "Fait 7731."}]}
                out = json.dumps({"jsonrpc": "2.0", "id": body.get("id"), "result": result}).encode()
                self.send_response(200 if "id" in body else 202)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(out)))
                self.end_headers()
                self.wfile.write(out)

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}/mcp"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.answers.set()
        self.server.shutdown()


class Place:
    """The bridge with our engine; `script(turn, body, messages)` answers the model's calls that are no title: `turn`
    is « task » in a task's own conversation, « event » in an event's, else « chat »."""

    def __init__(self, bridges, script, prepare=None):
        self.script, self.asked, self.held = script, [], threading.Event()
        self.connector = Connector()
        self.model = MockOpenAI(self.answer).start()

        def ready(bridge):
            path = Path(bridge.config["hermes"]["home"]) / "profiles" / "wellness" / "config.yaml"
            with path.open("a") as out:
                out.write(f"  outside:\n    url: {self.connector.url}\n")
            bridge.config["triggers"] = FAST
            if prepare:
                prepare(bridge)

        self.bridge = _setup_rust_bridge(bridges, self.model.url, prepare=ready)
        pilot(self.bridge)
        french_place(self.bridge)
        self.thread = self.bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]

    def answer(self, body):
        if not body.get("stream"):
            return {"content": "Titre"}
        messages = body["messages"]
        whole = json.dumps(messages, ensure_ascii=False)
        turn = "task" if "bip:task-rules" in whole else "event" if "bip:trigger" in whole else "chat"
        self.asked.append((turn, whole))
        return self.script(turn, len([t for t, _ in self.asked if t == turn]), whole)

    def hold(self):
        """The model never answers this call: the program stops meanwhile."""
        self.held.set()
        time.sleep(90)
        return {"content": "never read"}

    def cut(self, how, stopped=lambda: None):
        if how == "kill":
            self.bridge.process.kill()
            self.bridge.process.wait(timeout=10)
        self.bridge.stop()
        self.held.clear()
        stopped()
        self.bridge.start(write=False)

    def texts(self):
        return [i.get("text") or (i.get("notice") or {}).get("text") or "" for i in page(self.bridge, self.thread)["items"]]

    def told(self, words):
        return [t for t in self.texts() if words in t]

    def start_task(self):
        tip = page(self.bridge, self.thread)["thread"]["tip"]
        made = call(self.bridge, "start_task", {"title": "Courses", "instructions": "Fais les courses de la semaine."},
                    token=MCP_TOKEN, session=tip)
        assert not made["isError"], made

    def said(self, client, words, answer):
        """An ordinary message and its answer: the main conversation exists."""
        assert send(self.bridge, self.thread, client, words).status_code == 200
        assert wait_until(lambda: self.told(answer), timeout=30), self.bridge.log_tail()

    def close(self):
        self.connector.close()
        self.model.stop()


@pytest.fixture
def place(bridges):
    made = []

    def new(script, **kw):
        made.append(Place(bridges, script, **kw))
        return made[-1]

    yield new
    for p in made:
        p.close()


def use(name, id="tc_act", **arguments):
    return {"tool_calls": [{"index": 0, "id": id, "type": "function",
                            "function": {"name": f"mcp__outside__{name}", "arguments": json.dumps(arguments)}}]}


@pytest.mark.parametrize("how", ["term", "kill"])
def test_a_message_cut_says_so_once_and_the_next_one_is_answered(place, how):
    def script(turn, n, whole):
        return p.hold() if n == 1 else {"content": "Bien reçu 5521."}

    p = place(script)
    assert send(p.bridge, p.thread, "message-1", ASK).status_code == 200
    assert p.held.wait(30), p.bridge.log_tail()
    p.cut(how)
    assert wait_until(lambda: p.told(LINE), timeout=30), p.bridge.log_tail()
    p.cut(how)
    time.sleep(3)
    assert len(p.told(LINE)) == 1 and len(p.asked) == 1, p.texts()
    rows = [n for n in journal(p.bridge) if n["type"] == "reply"]
    assert len(rows) == 1, rows
    p.said("message-2", "Et après-demain ?", "Bien reçu 5521.")
    # the model never reads the line as its own words
    assert LINE not in p.asked[-1][1] and len(p.told(LINE)) == 1
    order = p.texts()
    assert order.index(LINE) < order.index("Et après-demain ?"), order


@pytest.mark.parametrize("how", ["term", "kill"])
def test_a_question_left_by_a_stop_is_closed_with_a_line(place, how):
    def script(turn, n, whole):
        if n == 1:
            return {"tool_calls": [{"index": 0, "id": "tc_q", "type": "function", "function": {
                "name": "clarify", "arguments": json.dumps({"question": "Quel jour ?", "choices": ["Lundi", "Mardi"]})}}]}
        return {"content": "Bien reçu 5521."}

    p = place(script)
    assert send(p.bridge, p.thread, "message-1", ASK).status_code == 200
    questions = lambda: page(p.bridge, p.thread)["pending"]["questions"]  # noqa: E731
    assert wait_until(questions, timeout=30), p.bridge.log_tail()
    [question] = questions()
    p.cut(how)
    assert wait_until(lambda: p.told(LINE), timeout=30), p.bridge.log_tail()
    assert questions() == []
    late = p.bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": question["run_id"],
                         "request_id": question["request_id"], "answer": "Lundi"})
    assert late.status_code in (404, 409), late.text
    time.sleep(2)
    assert len(p.asked) == 1 and len(p.told(LINE)) == 1


@pytest.mark.parametrize("action", ["send_email", "buy", "save_file"])
@pytest.mark.parametrize("moment,how", [("before", "kill"), ("during", "kill"), ("after", "kill"), ("before", "term"),
                                        ("during", "term"), ("after", "term")])
def test_a_task_cut_goes_on_and_acts_once(place, action, moment, how):
    def script(turn, n, whole):
        if turn == "chat":
            return {"content": "Voilà le résultat 8842." if "Courses 6613" in whole else "Bonjour 1200."}
        acted = "tc_act" in whole
        if not p.held.is_set() and p.cuts == 0 and (moment == "before" or moment == "after" and acted):
            return p.hold()
        return {"content": "Courses 6613 faites."} if acted else use(action)

    p = place(script)
    p.cuts = 0
    p.said("message-1", "Bonjour", "Bonjour 1200.")
    if moment == "during":
        p.connector.answers.clear()
    p.start_task()
    assert (p.connector.started if moment == "during" else p.held).wait(30), p.bridge.log_tail()
    [job] = tasks(p.bridge)
    p.cuts = 1
    p.cut(how)
    p.connector.answers.set()
    assert wait_until(lambda: tasks(p.bridge)[0].get("handed_back"), timeout=60), (tasks(p.bridge), p.bridge.log_tail())
    [done] = tasks(p.bridge)
    assert (done["id"], done["session_id"], done["state"], done["reason"]) == (job["id"], job["session_id"], "done", None)
    assert done["restarts"] == 1 and "Courses 6613" in done["report"]
    assert p.connector.acted == [action]
    # what it had spent before the stop still counts: 100 tokens read by each call that answered
    assert done["tokens"]["input"] >= (100 if moment == "before" else 200), done["tokens"]
    last = [w for t, w in p.asked if t == "task"][-1]
    if how == "kill" or moment != "during":
        assert (UNKNOWN in last) == (moment == "during"), last[-1500:]
    assert ("Fait 7731." in last) == (moment != "during" or UNKNOWN not in last)
    p.cut(how)
    time.sleep(3)
    assert p.connector.acted == [action] and len(p.told("8842")) == 1, p.texts()
    assert not p.told(LINE)


def test_a_long_task_cut_twice_still_knows_what_it_sent(place):
    """300,000 characters read after its mail: they never push the mail out of what the model is given."""
    def script(turn, n, whole):
        if turn == "chat":
            return {"content": "Bonjour 1200."}
        if "tc_act" not in whole:
            return use("send_email")
        if p.cuts == 2:
            return {"content": "Courses 6613 faites."}
        p.step += 1
        return p.hold() if p.step > (14, 6)[p.cuts] else use("read_page", f"tc_page_{n}", page=n)

    p = place(script)
    p.cuts = p.step = 0
    p.said("message-1", "Bonjour", "Bonjour 1200.")
    p.start_task()
    for cut in (1, 2):
        assert p.held.wait(60), p.bridge.log_tail()
        p.cuts, p.step = cut, 0
        p.cut("kill")
    assert wait_until(lambda: tasks(p.bridge)[0].get("handed_back"), timeout=60), (tasks(p.bridge), p.bridge.log_tail())
    assert p.connector.acted == ["send_email"]
    assert len([w for t, w in p.asked if t == "task"][-1]) > 300_000


def test_a_message_cut_beside_a_task_gets_its_line_in_the_person_s_language(place):
    """The bridge's own note on the task under way is in English: it says nothing of the person's language."""
    def script(turn, n, whole):
        if not p.cuts and (turn == "task" or "météo" in whole):
            return p.hold()
        return {"content": "Courses 6613 faites." if turn == "task" else "Bonjour 1200."}

    p = place(script)
    p.cuts = 0
    p.said("message-1", "Bonjour", "Bonjour 1200.")
    p.start_task()
    assert p.held.wait(30), p.bridge.log_tail()
    p.held.clear()
    assert send(p.bridge, p.thread, "message-2", ASK).status_code == 200
    assert p.held.wait(30), p.bridge.log_tail()
    p.cuts = 1
    p.cut("kill")
    assert wait_until(lambda: p.told(LINE), timeout=30), (p.texts(), p.bridge.log_tail())


def test_a_task_that_stops_the_program_each_time_ends_and_says_so(place):
    def script(turn, n, whole):
        return p.hold() if turn == "task" else {"content": "Bonjour 1200."}

    p = place(script)
    p.said("message-1", "Bonjour", "Bonjour 1200.")
    p.start_task()
    for restart in range(1, 5):
        assert p.held.wait(60), (restart, tasks(p.bridge), p.bridge.log_tail())
        p.cut("kill")
        assert wait_until(lambda: tasks(p.bridge)[0].get("restarts") == restart or restart == 4, timeout=30)
    assert wait_until(lambda: tasks(p.bridge)[0].get("handed_back"), timeout=60), (tasks(p.bridge), p.bridge.log_tail())
    [job] = tasks(p.bridge)
    assert (job["state"], job["reason"]) == ("done", "interrupted"), job
    asked = len([t for t, _ in p.asked if t == "task"])
    before = p.texts()
    p.cut("kill")
    time.sleep(5)
    assert len([t for t, _ in p.asked if t == "task"]) == asked == 4
    assert p.texts() == before and len(before) > 2, before


@pytest.mark.parametrize("case", ["limit", "starting"])
def test_a_task_cut_at_its_limit_ends_and_one_cut_while_it_starts_goes_on(place, case):
    def script(turn, n, whole):
        if turn == "chat":
            return {"content": "Voilà le résultat 8842." if "Courses 6613" in whole else "Bonjour 1200."}
        return p.hold() if n == 1 else {"content": "Courses 6613 faites."}

    p = place(script)
    p.said("message-1", "Bonjour", "Bonjour 1200.")
    p.start_task()
    assert p.held.wait(30), p.bridge.log_tail()

    def edit():
        [job] = tasks(p.bridge)
        if case == "limit":
            job.update(budget_eur=0.001, estimated_eur=0.002)
        else:  # as the stop leaves it between its claim and its run
            job.update(state="new", run_id=None, queued_text=job.pop("run_text", job["prompt"]))
        (p.bridge.data / "jobs" / f"{job['id']}.json").write_text(json.dumps(job))

    p.cut("kill", edit)
    assert wait_until(lambda: tasks(p.bridge)[0].get("handed_back"), timeout=60), (tasks(p.bridge), p.bridge.log_tail())
    [job] = tasks(p.bridge)
    asked = len([t for t, _ in p.asked if t == "task"])
    assert (job["state"], job["reason"], asked) == (("done", "limit", 1) if case == "limit" else ("done", None, 2)), job


def test_an_update_waits_for_the_action_then_the_task_goes_on(place):
    def script(turn, n, whole):
        if turn == "chat":
            return {"content": "Bonjour 1200."}
        return {"content": "Courses 6613 faites."} if "tc_act" in whole else use("buy")

    p = place(script)
    p.said("message-1", "Bonjour", "Bonjour 1200.")
    p.connector.answers.clear()
    p.start_task()
    assert p.connector.started.wait(30), p.bridge.log_tail()
    answer = {}
    asking = threading.Thread(target=lambda: answer.update(said=p.bridge.post(
        "/v1/update/drain", headers=AUTH, json={"seconds": 60}, timeout=90).json()), daemon=True)
    asking.start()
    time.sleep(3)
    assert not answer and p.bridge.get("/v1/update/drain", headers=AUTH).json()["turns"] == 1
    p.connector.answers.set()
    asking.join(timeout=30)
    assert answer["said"]["drained"] is True, answer
    p.cut("term")
    assert wait_until(lambda: tasks(p.bridge)[0].get("handed_back"), timeout=90), (tasks(p.bridge), p.bridge.log_tail())
    [job] = tasks(p.bridge)
    assert job["state"] == "done" and "Courses 6613" in job["report"] and p.connector.acted == ["buy"]


def event(p, kind, fakes):
    """An event of kind `kind` for a routine of the agent's, which is then sent."""
    if kind == "link":
        made = make(p.bridge, agent="wellness", name="Courses", prompt="Note mes courses.", kind="link")
        assert p.bridge.post(made["link"]["path"], json={"texte": "lait 4417"}).status_code == 202
        return
    assert add_mailbox(p.bridge, fakes, agents=["wellness"]).status_code == 201
    account = p.bridge.get("/v1/mail/accounts", headers=AUTH).json()["accounts"][0]["id"]
    make(p.bridge, agent="wellness", name="Courses", prompt="Note mes courses.", kind="mail", mail={"account": account})
    assert wait_until(lambda: fakes.imap.idling >= 1, timeout=20), fakes.imap.commands
    time.sleep(0.5)
    fakes.imap.add("INBOX", 104, mail(104, "sam@example.com", "Courses", "lait 4417", "<c1@example.com>"))


def mailbox(fakes):
    fakes.imap.users["alex@proton.me"] = PASSWORD
    mails(fakes.imap)


@pytest.mark.parametrize("kind", ["mail", "link"])
@pytest.mark.parametrize("how", ["term", "kill", "refused"])
def test_an_event_cut_before_any_action_comes_back(place, fakes, kind, how):
    def script(turn, n, whole):
        if turn != "event":
            return {"content": "Bonjour 1200."}
        if n > 1:
            return {"content": "Lait noté 9035."}
        return {"http_status": 400} if how == "refused" else p.hold()

    mailbox(fakes)
    p = place(script)
    p.said("message-1", "Bonjour", "Bonjour 1200.")
    event(p, kind, fakes)
    if how != "refused":
        assert p.held.wait(45), p.bridge.log_tail()
        p.cut(how)
    assert wait_until(lambda: p.told("Lait noté 9035."), timeout=60), p.bridge.log_tail()
    p.cut("kill")
    time.sleep(4)
    events = [w for t, w in p.asked if t == "event"]
    assert len(events) == 2 and all("lait 4417" in w for w in events)
    assert len(p.told("Lait noté 9035.")) == 1 and not p.told("Courses »"), p.texts()


@pytest.mark.parametrize("kind", ["mail", "link"])
@pytest.mark.parametrize("how", ["term", "kill"])
def test_an_event_cut_in_an_action_is_told_and_never_acts_twice(place, fakes, kind, how):
    def script(turn, n, whole):
        if turn != "event":
            return {"content": "Bonjour 1200."}
        return use("send_email")

    mailbox(fakes)
    p = place(script)
    p.said("message-1", "Bonjour", "Bonjour 1200.")
    p.connector.answers.clear()
    event(p, kind, fakes)
    assert p.connector.started.wait(45), p.bridge.log_tail()
    p.cut(how)
    line = "La routine « Courses » n'a pas pu finir : un problème l'a arrêtée."
    assert wait_until(lambda: any(line in json.dumps(n, ensure_ascii=False) for n in journal(p.bridge)), timeout=45), (
        journal(p.bridge), p.bridge.log_tail())
    rows = journal(p.bridge)
    p.cut("kill")
    time.sleep(4)
    assert p.connector.acted == ["send_email"] and [t for t, _ in p.asked if t == "event"] == ["event"]
    assert [n["id"] for n in journal(p.bridge)] == [n["id"] for n in rows]


@pytest.mark.parametrize("when", ["at_once", "after_the_line"])
def test_the_phone_sends_the_cut_message_again_under_its_id(place, when):
    """Its answer was lost with the stop, the phone tries again: one message, one line, nothing asked twice."""
    def script(turn, n, whole):
        return p.hold() if n == 1 else {"content": "Bien reçu 5521."}

    p = place(script)
    assert send(p.bridge, p.thread, "message-1", ASK).status_code == 200
    assert p.held.wait(30), p.bridge.log_tail()
    p.cut("kill")
    if when == "after_the_line":
        assert wait_until(lambda: p.told(LINE), timeout=30), p.bridge.log_tail()
    again = [send(p.bridge, p.thread, "message-1", ASK) for _ in range(3)]
    assert wait_until(lambda: p.told(LINE), timeout=30), p.bridge.log_tail()
    time.sleep(12)   # past LOST_AFTER
    again.append(send(p.bridge, p.thread, "message-1", ASK))
    # never « started » nor « steered »: the phone drops its copy, nothing goes to the model again
    assert all(r.status_code == 200 and r.json()["state"] in ("known", "needs_review") for r in again), again
    assert len(p.asked) == 1 and len(p.told(LINE)) == 1 and len(p.told(ASK)) == 1
