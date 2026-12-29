"""Browsing is a background task from its first step (Alex 23/12: « soit on commence direct par une tâche de fond, soit
on n'en fait pas », « visible »), on our own engine: the real bridge, a local model, and a browser of paper that says
which conversation asked for which page. The apps 1.3 and 1.3.1 are not touched: what they read is checked here."""
import json
import stat
import threading
import time
from pathlib import Path

import pytest

from bbkit.common import AUTH, last_message, tasks
from bbkit.servers import free_port, wait_until
from test_desktop_page import FakeChrome
from test_engine_restart import Place
from test_threads_send import page, send

HOME = "https://www.trains.fr/"
ASK = "Trouve-moi un train Paris–Lyon samedi"
BROWSER = '''#!/usr/bin/env python3
"""Each call written down with its conversation and the browser it is for, then answered; `hold` (a file): it waits."""
import json, os, pathlib, sys, time
settings = pathlib.Path(sys.argv[1])
root = settings.parent
for line in sys.stdin:
    call = json.loads(line)
    if "id" not in call:
        continue
    params = call.get("params") or {}
    if call.get("method") != "tools/call":
        print(json.dumps({"jsonrpc": "2.0", "id": call["id"], "result": {}}), flush=True)
        continue
    session = (params.get("_meta") or {}).get("hermes-agent/session_id")
    place = root
    try:
        place = pathlib.Path(json.loads((root / "sessions.json").read_text())[session]).parent
    except (OSError, KeyError, ValueError):
        pass
    (place / "busy").touch()
    args = params.get("arguments") or {}
    with (root / "calls.jsonl").open("a") as out:
        out.write(json.dumps({"session": session, "browser": place.name, "tool": params["name"], "args": args}) + "\\n")
    until = time.time() + 60
    while (root / "hold").exists() and time.time() < until:
        time.sleep(0.05)
        (place / "busy").touch()
    url = args.get("url", "https://www.trains.fr/resultats")
    text = f"Trains\\n{url}\\n\\nSamedi 27 décembre, Paris Gare de Lyon – Lyon Part-Dieu.\\n\\n8 h 41 : 35 €, 9 h 12 : 47 €. " + "Le train part à l'heure. " * 12
    says = root / "says.json"   # what a call with these words is answered
    for words, answer in (json.loads(says.read_text()) if says.exists() else {}).items():
        text = answer if words in json.dumps(args) else text
    print(json.dumps({"jsonrpc": "2.0", "id": call["id"], "result": {"content": [{"type": "text", "text": text}]}}), flush=True)
'''


def use(name, call="tc_1", server="bipagents", **arguments):
    return {"tool_calls": [{"index": 0, "id": call, "type": "function",
                            "function": {"name": f"mcp__{server}__{name}", "arguments": json.dumps(arguments)}}]}


def start(**more):
    return use("start_task", title="Trains Paris–Lyon", instructions=f"{ASK} : horaires et prix, n'achète rien.",
               browser=True, say="Je regarde les trains.", **more)


class Web(Place):
    """`Place` with the agent's browser: `script(turn, n, whole)` as there, `model(n)` what the model was sent."""

    def __init__(self, bridges, script):
        self.bodies, self.chrome = [], FakeChrome([{"id": "T", "url": HOME, "title": "Trains"}])

        def ready(bridge):
            self.folder = bridge.data / "browsers" / "wellness"
            self.folder.mkdir(parents=True)
            (self.folder / "ports.json").write_text(json.dumps({"cdp": self.chrome.port, "vnc": free_port()}))
            (self.folder / "profile").mkdir()
            settings = self.folder / "mcp.json"
            settings.write_text(json.dumps({"server": ["podman"], "busy": str(self.folder / "busy")}))
            program = self.folder / "paper-browser"
            program.write_text(BROWSER)
            program.chmod(program.stat().st_mode | stat.S_IXUSR)
            path = Path(bridge.config["hermes"]["home"]) / "profiles" / "wellness" / "config.yaml"
            with path.open("a") as out:
                out.write(f"  stealth:\n    command: '{program}'\n    args: ['{settings}']\n    call_context: true\n")
            bridge.config["agents"]["Wellness"]["desktop_vnc"] = f"tcp://127.0.0.1:{free_port()}"
            bridge.config.setdefault("jobs", {}).update(browser_free_mb=0, browser_floor_mb=0)

        super().__init__(bridges, script, prepare=ready)

    def answer(self, body):
        if body.get("stream"):
            self.bodies.append(body)
        elif "bip:task-rules" in json.dumps(body):
            return {"content": ""}   # the engine asks again after an empty answer: as empty
        return super().answer(body)

    def ask(self, client, words):
        sent = send(self.bridge, self.thread, f"browse-task-{client}", words)
        assert sent.status_code == 200, sent.text
        return sent.json()

    @property
    def pages(self):
        path = self.folder / "calls.jsonl"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def hold_page(self, on=True):
        (self.folder / "hold").touch() if on else (self.folder / "hold").unlink()

    def says(self, answers):
        """What the pages answer to the calls that hold these words."""
        (self.folder / "says.json").write_text(json.dumps(answers))

    def job(self, **changes):
        """The one task as kept, `changes` written on it."""
        job, = tasks(self.bridge)
        path = self.bridge.data / "jobs" / f"{job['id']}.json"
        kept = {**json.loads(path.read_text()), **changes}
        if changes:
            path.write_text(json.dumps(kept))
        return kept

    def over(self, runs=1):
        """The task ended its `runs`-th run and its end is told."""
        return wait_until(lambda: [t for t in tasks(self.bridge) if t.get("runs") == runs and t.get("handed_back")], timeout=40)

    def of(self, turn):
        return [body for (kind, _), body in zip(self.asked, self.bodies) if kind == turn]

    def watched(self):
        return self.bridge.get("/v1/agents/wellness/desktop/state", params={"follow": 1}, headers=AUTH).json()

    def why(self):
        """What the model's calls were answered, then the bridge's log: a red test's detail."""
        rows = [m["content"] for b in self.bodies for m in b["messages"] if m["role"] == "tool"]
        return "\n".join(str(r)[-260:] for r in rows) + self.bridge.log_tail(12)

    def close(self):
        super().close()
        self.chrome.close()


@pytest.fixture
def web(bridges):
    made = []

    def new(script):
        made.append(Web(bridges, script))
        return made[-1]

    yield new
    for place in made:
        place.close()


def names(body):
    return {t["function"]["name"] for t in body["tools"]}


def last_said(body):
    return next(m["content"] for m in reversed(body["messages"]) if m["role"] == "user" and "bip:now" in str(m["content"]))


def test_a_page_asked_for_is_a_task_from_its_first_step_and_is_watched(web):
    def script(turn, n, whole):
        if turn == "chat":
            return start(url=HOME) if n == 1 else {"content": "Le 8 h 41 est à 35 €."}
        return {"content": "8 h 41, 35 €. 9 h 12, 47 €."}

    place = web(script)
    place.hold_page()
    place.ask("m1", ASK)
    assert wait_until(lambda: place.pages, timeout=20), place.why()
    # the conversation: one model call, no way to a page, its sentence at once, free again
    chat, = place.of("chat")
    assert not [n for n in names(chat) if n.startswith(("mcp__stealth__", "mcp__bipagents_pay__"))]
    assert "mcp__bipagents__start_task" in names(chat) and "web_search" in names(chat) and "web_extract" in names(chat)
    assert wait_until(lambda: page(place.bridge, place.thread)["pending"]["run"] is None, timeout=10)
    assert place.told("Je regarde les trains.") == ["Je regarde les trains."]
    # the page is opened before the task's model is asked anything
    assert place.of("task") == [] and place.pages[0]["args"] == {"url": HOME} and place.pages[0]["browser"] == "wellness"
    # what the apps draw « Voir » and the working line from
    seen = place.watched()
    assert (seen["task"], seen["working"], seen["state"]) == (True, True, "active"), seen
    line = lambda: [b["line"] for b in page(place.bridge, place.thread)["pending"]["background"]]
    assert wait_until(lambda: line() == ["Sur trains.fr : j'ouvre une page"], timeout=10), line()
    place.hold_page(False)
    assert wait_until(lambda: place.told("Le 8 h 41 est à 35 €."), timeout=30), place.why()
    task, = place.of("task")
    assert "8 h 41 : 35 €" in last_message(task)["content"], "read with its first call"
    assert not {"mcp__stealth__navigate", "mcp__stealth__get_page_content"} - names(task)
    assert wait_until(lambda: page(place.bridge, place.thread)["pending"]["background"] == [], timeout=10)
    assert place.watched()["task"] is False


def test_a_conversation_sees_which_accesses_are_kept_and_nothing_more(web):
    """29/12: before asking for an access, the agent looks at the ones it has; it logs in nowhere from there."""
    calls = [("list", {"action": "list"}), ("code", {"action": "enter_code", "handle": "x"})]

    def script(turn, n, whole):
        if turn != "chat" or n > 1:
            return {"content": "Tu as déjà un accès enregistré."}
        return {"tool_calls": [{"index": i, "id": f"tc_{k}", "type": "function",
                                "function": {"name": "browser_vault", "arguments": json.dumps(a)}}
                               for i, (k, a) in enumerate(calls)]}

    place = web(script)
    kept = place.bridge.post("/v1/vault", headers=AUTH, json={
        "label": "Trains", "site": "www.trains.fr", "identifier": "lea@example.org", "password": "motdepasse-secret-1",
        "agents": ["wellness"]})
    assert kept.status_code == 201, kept.text
    place.ask("m1", "Quels accès as-tu déjà pour mes papiers ?")
    assert wait_until(lambda: place.told("Tu as déjà un accès enregistré."), timeout=30), place.why()
    answers = {m["tool_call_id"]: m["content"] for m in place.of("chat")[-1]["messages"] if m["role"] == "tool"}
    assert "https://www.trains.fr" in answers["tc_list"] and "Trains" in answers["tc_list"], answers
    assert "unsupported action" in answers["tc_code"], answers
    assert "motdepasse-secret-1" not in json.dumps(place.bodies)


def test_what_follows_goes_on_in_the_same_task_on_its_page(web):
    def script(turn, n, whole):
        if turn == "chat":
            if n == 1:
                return start(url=HOME)
            if n == 3:
                job, = tasks(place.bridge)
                assert "Browsing just over" in last_said(place.bodies[-1]) and job["id"] in last_said(place.bodies[-1])
                return use("tell_task", id=job["id"], text="Et le retour le 9 ?", say="Je regarde le retour.")
            return {"content": {2: "L'aller : 8 h 41.", 4: "Le retour : 18 h 04."}[n]}
        if n == 2:
            return use("click_element", server="stealth", text_match="Retour")
        return {"content": "Aller 8 h 41, 35 €." if n == 1 else "Retour 18 h 04, 29 €."}

    place = web(script)
    place.ask("m1", ASK)
    assert wait_until(lambda: place.told("L'aller : 8 h 41."), timeout=30), place.why()
    # it had asked for a payment: the person speaking again, it may ask for another, and the first one stays on it
    assert place.over()
    place.job(task_payment={"id": "pay_1", "block": None})
    place.ask("m2", "Et le retour le 9 ?")
    assert wait_until(lambda: place.told("Le retour : 18 h 04."), timeout=30), place.why()
    assert "task_payment" not in place.job() and [p["id"] for p in place.job()["payments"]] == ["pay_1"]
    assert place.told("Je regarde le retour."), place.why()
    assert len(tasks(place.bridge)) == 1 and len({p["session"] for p in place.pages}) == 1
    assert [p["tool"] for p in place.pages] == ["navigate", "click_element"], "the page left open, not opened again"
    second = json.dumps(place.of("task")[1]["messages"], ensure_ascii=False)
    assert "Aller 8 h 41, 35 €." in second and "Et le retour le 9 ?" in second


def test_words_that_come_while_the_result_is_told_are_not_lost(web):
    """The next message comes with the result's own turn still ending: the task goes on and its second result is told."""
    def script(turn, n, whole):
        if turn == "chat":
            return [start(url=HOME), {"content": "L'aller : 8 h 41."}, None, {"content": "Le retour : 18 h 04."}][n - 1] or use(
                "tell_task", id=tasks(place.bridge)[0]["id"], text="Et le retour le 9 ?", say="Je regarde le retour.")
        return {"content": "Aller 8 h 41, 35 €." if n == 1 else "Retour 18 h 04, 29 €."}

    place = web(script)
    place.ask("m1", ASK)
    assert wait_until(lambda: place.told("L'aller : 8 h 41."), timeout=30), place.why()
    place.ask("m2", "Et le retour le 9 ?")
    assert wait_until(lambda: place.told("Le retour : 18 h 04."), timeout=40), place.why()


def test_two_at_once_each_in_its_browser(web):
    def script(turn, n, whole):
        if turn == "task":
            return {"content": "Vu à Lyon." if "Lyon" in whole.split("bip:task-context")[0] else "Vu à Nice."}
        if "bip:task\\n" in whole.split("bip:now")[-1]:
            return {"content": "Fini."}
        city = "Nice" if "Nice" in whole.split("bip:now")[-1] else "Lyon"
        return use("start_task", title=f"Trains {city}", instructions=f"Cherche un train pour {city} demain matin.", browser=True,
                   url=HOME + city, say=f"Je regarde {city}.")

    place = web(script)
    place.hold_page()
    place.ask("m1", "Un train pour Lyon ?")
    assert wait_until(lambda: len(place.pages) == 1 and place.told("Je regarde Lyon."), timeout=20), place.why()
    place.ask("m2", "Et un pour Nice ?")
    assert wait_until(lambda: place.told("Je regarde Nice."), timeout=20), place.why()
    assert wait_until(lambda: len([t for t in tasks(place.bridge) if t["state"] == "running"]) == 2, timeout=20)
    first, second = tasks(place.bridge)
    routes = json.loads((place.folder / "sessions.json").read_text())
    assert len(routes) == 1 and second["id"] in next(iter(routes.values())), "the second has a browser of its own"
    assert len(page(place.bridge, place.thread)["pending"]["background"]) == 2
    place.hold_page(False)
    assert wait_until(lambda: all(t["state"] == "done" for t in tasks(place.bridge)), timeout=40), place.why()
    assert {(p["browser"].split("--")[-1], p["args"]["url"]) for p in place.pages} == {
        ("wellness", HOME + "Lyon"), (second["id"], HOME + "Nice")}


def test_the_stop_stops_the_browsing_and_nothing_starts_it_again(web):
    place = web(lambda turn, n, whole: start(url=HOME) if turn == "chat" else {"content": "Trop tard."})
    place.hold_page()
    place.ask("m1", ASK)
    assert wait_until(lambda: place.pages and place.told("Je regarde les trains."), timeout=20), place.why()
    stopped = place.bridge.post(f"/v1/threads/{place.thread}/stop", headers=AUTH, json={"agent": "wellness"})
    assert stopped.status_code == 200, stopped.text
    place.hold_page(False)
    assert wait_until(lambda: tasks(place.bridge)[0]["state"] == "done", timeout=30), place.why()
    time.sleep(1.5)
    assert tasks(place.bridge)[0]["reason"] == "stopped" and place.told("Trop tard.") == []
    assert len(place.pages) == 1 and place.watched()["task"] is False


@pytest.mark.parametrize("how", ["term", "kill"])
def test_a_restart_in_the_middle_goes_on_from_the_page(web, how):
    cut = threading.Event()

    def script(turn, n, whole):
        if turn == "chat":
            return start(url=HOME) if n == 1 else {"content": "Le 8 h 41 est à 35 €."}
        if not cut.is_set():
            return place.hold()
        return {"content": "8 h 41, 35 €."}

    place = web(script)
    place.ask("m1", ASK)
    assert place.held.wait(30), place.why()
    cut.set()
    place.cut(how)
    assert wait_until(lambda: place.told("Le 8 h 41 est à 35 €."), timeout=60), place.why()
    assert len(place.pages) == 1, "the address isn't opened again"
    assert "8 h 41 : 35 €" in json.dumps(place.of("task")[-1]["messages"], ensure_ascii=False)


@pytest.mark.parametrize("again", [False, True])
def test_a_task_that_ends_without_a_word_goes_on_once_then_tells_what_it_found(web, again):
    def script(turn, n, whole):
        if turn == "chat":
            return start(url=HOME) if n == 1 else {"content": "Voilà les trains."}
        return {"content": "" if "You ended without a word" not in whole or again else "8 h 41, 35 €."}

    place = web(script)
    place.ask("m1", ASK)
    assert wait_until(lambda: place.told("Voilà les trains."), timeout=60), place.why()
    asked = [json.dumps(b["messages"], ensure_ascii=False) for b in place.of("task")]
    assert len(asked) > 1, (tasks(place.bridge), place.why())
    assert sum("You ended without a word" in a for a in asked) >= 1 and "You ended without a word" not in asked[0]
    note = last_said(place.of("chat")[-1])
    assert ("8 h 41 : 35 €" in note and "without a report" in note) if again else "8 h 41, 35 €." in note, note
    assert len(place.pages) == 1 and tasks(place.bridge)[0]["state"] == "done"


def test_its_question_waits_in_the_conversation_and_the_person_takes_the_browser(web):
    def script(turn, n, whole):
        if turn == "chat":
            return start(url=HOME) if n == 1 else {"content": "Le 9 h 12 est à 47 €."}
        if n == 1:
            return {"tool_calls": [{"index": 0, "id": "q1", "type": "function", "function": {
                "name": "clarify", "arguments": json.dumps({"question": "Lequel ?", "choices": ["8 h 41", "9 h 12"]})}}]}
        return {"content": "9 h 12, 47 €."}

    place = web(script)
    place.ask("m1", ASK)
    asked = lambda: page(place.bridge, place.thread)["pending"]["questions"]
    assert wait_until(asked, timeout=30), place.why()
    # « Voir » then « Prendre la main » on the browser that task is in, as the apps ask for it
    view = place.bridge.post("/v1/agents/wellness/desktop", headers=AUTH, json={"follow": True}).json()
    ticket = view["path"].split("/")[1]
    taken = place.bridge.post("/v1/agents/wellness/desktop/control", headers=AUTH, json={"take": True, "ticket": ticket})
    assert taken.status_code == 200 and taken.json()["you_hold"] is True, taken.text
    place.bridge.post("/v1/agents/wellness/desktop/control", headers=AUTH, json={"take": False, "ticket": ticket})
    question, = asked()
    answered = place.bridge.post("/v1/approve", headers=AUTH, json={
        "agent": "wellness", "run_id": question["run_id"], "request_id": question["request_id"], "answer": "9 h 12"})
    assert answered.status_code == 200, (question, answered.text)
    assert wait_until(lambda: place.told("Le 9 h 12 est à 47 €."), timeout=30), place.why()


def test_a_forgotten_field_is_read_in_the_request(web):
    """No `browser`, no `say`: the task has the browser all the same, and the turn ends on the model's own sentence."""
    def script(turn, n, whole):
        if turn == "chat":
            return [use("start_task", title="Louvre", instructions="Regarde les horaires sur le site louvre.fr"),
                    {"content": "Je regarde."}, {"content": "9 h à 18 h."}][n - 1]
        return use("navigate", server="stealth", url="https://louvre.fr/") if n == 1 else {"content": "9 h à 18 h."}

    place = web(script)
    place.ask("m1", "Les horaires du Louvre ?")
    assert wait_until(lambda: place.told("9 h à 18 h."), timeout=30), place.why()
    assert place.told("Je regarde.") and [p["browser"] for p in place.pages] == ["wellness"]
