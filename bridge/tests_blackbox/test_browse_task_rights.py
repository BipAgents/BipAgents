"""A browsing task has the rights the person's own turn had when it browsed itself (review of 23/12): never held back nor
paused for room, a conversation's limits, their written answers, their files, what it paid kept. Same place as
test_browse_task.py: the real bridge and engine, a browser of paper."""
import base64
import json
import os
import time

import pytest

from bbkit.common import AUTH, last_message, tasks
from bbkit.servers import wait_until
from test_browse_task import ASK, HOME, last_said, page, start, use, web  # noqa: F401
from test_long_work import offer_place

FOUND = "8 h 41, 35 €."
QUESTION = {"tool_calls": [{"index": 0, "id": "q1", "type": "function", "function": {
    "name": "clarify", "arguments": json.dumps({"question": "Lequel ?", "choices": ["8 h 41", "9 h 12"]})}}]}


def states(place):
    return [(t["state"], t["reason"], t.get("stopping")) for t in tasks(place.bridge)]


def turns(n, script, otherwise="Voilà."):
    """The conversation's model at its `n`-th call: what `script` says there, else plain words."""
    return script[n]() if n in script else {"content": otherwise}


def questions(place):
    return page(place.bridge, place.thread)["pending"]["questions"]


def follow_up(place, say="Je regarde.", **more):
    return use("tell_task", id=tasks(place.bridge)[0]["id"], say=say, **more)


def full_place(place):
    """What the place's own watch writes when its disk is full (heavy_work.rs `room_now`)."""
    seat = place.bridge.home / ".local/state/bipagents/disk.json"
    seat.parent.mkdir(parents=True, exist_ok=True)
    seat.write_text(json.dumps({"at": time.time(), "state": "full", "pause": True}))


@pytest.mark.parametrize("why", ["another agent installs", "the place is full"])
def test_a_page_asked_for_opens_whatever_the_places_room(web, why):
    """Alex 14/12: only heavy work waits, never the browser a person asked for. Its follow-up neither."""
    def script(turn, n, whole):
        if turn == "chat":
            return turns(n, {1: lambda: start(url=HOME), 3: lambda: follow_up(place, text="Et le retour ?")})
        return {"content": FOUND}

    place = web(script)
    offer_place(place.bridge)
    if why == "the place is full":
        full_place(place)
    else:
        (place.bridge.data / "heavy_work.json").write_text(json.dumps({"lease": {
            "id": "hw-1", "agent": "coach", "kind": "install", "what": "flutter", "until": time.time() + 1800}}))
    place.ask("m1", ASK)
    assert wait_until(lambda: place.pages, timeout=20), (states(place), place.why())
    assert place.over(), states(place)
    place.ask("m2", "Et le retour ?")
    assert place.over(runs=2), (states(place), place.why())


def test_the_places_pause_leaves_what_the_person_asked_to_look_up(web):
    place = web(lambda turn, n, whole: start(url=HOME) if (turn, n) == ("chat", 1) else {"content": FOUND})
    offer_place(place.bridge)
    place.hold_page()
    place.ask("m1", ASK)
    assert wait_until(lambda: place.pages, timeout=20), place.why()
    full_place(place)
    assert wait_until(lambda: "background tasks paused" in place.bridge.log_tail(400), timeout=100)
    place.hold_page(False)
    assert wait_until(lambda: place.told(FOUND), timeout=25), states(place)


@pytest.mark.parametrize("block", [None, "Unconfirmed", "Declined"], ids=["paid", "unknown", "refused"])
def test_what_follows_a_purchase_never_says_nothing_was_paid(web, block):
    def script(turn, n, whole):
        if turn == "chat":
            # (its end is told as it is after a request to pay: no call of the conversation's model)
            return turns(n, {1: lambda: start(url=HOME, purchase=True), 2: lambda: follow_up(place, text="À quelle heure ?")},
                         "Il part à 8 h 41.")
        if n == 1:
            # what card_pay.rs keeps once the button is pressed (payment.rs `reserve`, `finish`, `pressed`)
            place.job(task_payment={"id": "pay_1", "block": block, "cents": 3500, "site": "trains.fr"})
            return {"content": "Le billet est acheté, 35 €."}
        return {"content": "Le train part à 8 h 41."}

    place = web(script)
    place.ask("m1", "Achète-moi le train de 8 h 41 sur trains.fr")
    assert place.over(), place.why()
    before = len(place.told("rien payé"))
    assert before == (block == "Declined"), place.texts()
    place.ask("m2", "À quelle heure il part déjà ?")
    assert place.over(runs=2), place.why()
    assert wait_until(lambda: place.told("part à 8 h 41"), timeout=10), place.texts()
    assert len(place.told("rien payé")) == before and not place.told("pas pu confirmer")[1:], place.texts()
    told, kept = last_words(place.of("task")[-1]), place.job()
    if block == "Unconfirmed":
        assert "never pay again in this task" in told and kept["task_payment"]["id"] == "pay_1" and "payments" not in kept
    else:
        assert ("never pay for it again" in told) == (block is None)
        assert kept["payments"][0]["id"] == "pay_1" and "task_payment" not in kept


def last_words(body):
    return next(json.dumps(m["content"], ensure_ascii=False) for m in reversed(body["messages"]) if m["role"] == "user")


@pytest.mark.parametrize("words", ["Celui de 9 h 12", "En fait plutôt dimanche"], ids=["an answer", "something else"])
def test_what_they_write_reaches_a_task_that_waits_for_their_answer(web, words):
    def script(turn, n, whole):
        if turn == "chat":
            return turns(n, {1: lambda: start(url=HOME), 2: lambda: follow_up(place, "C'est noté.", text=words)})
        return QUESTION if n == 1 else {"content": FOUND}

    place = web(script)
    place.ask("m1", ASK)
    assert wait_until(lambda: questions(place), timeout=30), place.why()
    place.ask("m2", words)
    assert wait_until(lambda: place.told("Voilà."), timeout=30), (questions(place), place.why())
    assert questions(place) == [] and tasks(place.bridge)[0]["runs"] == 1
    assert "it waits for their answer to: « Lequel ? 8 h 41 / 9 h 12 »" in last_said(place.of("chat")[1])
    answer = last_message(place.of("task")[-1])
    assert answer["role"] == "tool" and words in answer["content"], answer


def test_the_page_stays_offered_while_the_task_waits(web):
    """« Voir »: the apps read `working`, which followed the browser's last gesture for a minute only."""
    place = web(lambda turn, n, whole: start(url=HOME) if turn == "chat" else QUESTION if n == 1 else {"content": FOUND})
    place.ask("m1", ASK)
    assert wait_until(lambda: questions(place), timeout=30), place.why()
    long_ago = time.time() - 600
    os.utime(place.folder / "busy", (long_ago, long_ago))
    seen = place.watched()
    assert (seen["task"], seen["working"], seen["state"]) == (True, True, "active"), seen


def test_two_requests_with_the_same_instructions_are_two_tasks(web):
    def ask(title, **more):
        return use("start_task", title=title, instructions="Donne les horaires demandés.", browser=True, **more)

    def script(turn, n, whole):
        if turn == "task":
            place.held.wait(30)
            return {"content": "9 h à 18 h."}
        # the model asks twice for the same message: one task all the same
        return turns(n, {1: lambda: ask("Louvre"), 2: lambda: ask("Louvre"), 4: lambda: ask("Orsay", say="Et Orsay.")},
                     "Je regarde.")

    place = web(script)
    place.ask("m1", "Les horaires du Louvre ?")
    assert wait_until(lambda: place.told("Je regarde."), timeout=20), place.why()[-900:]
    assert [t["title"] for t in tasks(place.bridge)] == ["Louvre"]
    place.ask("m2", "Et ceux du musée d'Orsay ?")
    ok = wait_until(lambda: len(tasks(place.bridge)) == 2, timeout=15)
    place.held.set()
    assert ok, [t["title"] for t in tasks(place.bridge)] + [place.why()[-600:]]


@pytest.mark.parametrize("said", [False, None], ids=["said so", "nothing said"])
def test_an_e_mail_address_is_not_a_page_to_open(web, said):
    more = {} if said is None else {"browser": said}
    words = "Range tous les mails de factures@edf.fr dans le dossier EDF." + (" Ouvre edf.fr." if said is False else "")

    def script(turn, n, whole):
        if (turn, n) == ("chat", 1):
            return use("start_task", title="Tri des mails", say="Je trie tes mails.", instructions=words, **more)
        return {"content": "C'est rangé."}

    place = web(script)
    place.ask("m1", "Range mes mails d'EDF dans un dossier")
    assert wait_until(lambda: tasks(place.bridge) and tasks(place.bridge)[0].get("runs"), timeout=20), place.why()
    job = place.job()
    assert not job.get("browse") and not job.get("used_browser") and job.get("browser") != "agent", job


def test_slow_pages_and_unchanged_ones_do_not_end_the_search(web):
    """A background task alone stops at three failed gestures in a row, or two reads of an unchanged page; what the
    person asked to look up goes on, as their turn did."""
    slow = "Not done in time: the page is still loading."

    def script(turn, n, whole):
        if turn == "chat":
            return start(url=HOME) if n == 1 else {"content": "Le 8 h 41 est à 35 €."}
        if n <= 4:
            return use("click_element", call=f"tc_c{n}", server="stealth", text_match=f"slow-{n}")
        if n <= 7:
            return use("get_page_content", call=f"tc_r{n}", server="stealth", start=0)
        return {"content": FOUND}

    place = web(script)
    place.says({"slow-": slow})
    place.ask("m1", ASK)
    assert wait_until(lambda: place.told("Le 8 h 41 est à 35 €."), timeout=60), (states(place), place.texts())
    assert states(place) == [("done", None, None)] and len(place.pages) == 8


def test_a_search_going_round_in_circles_still_ends(web):
    """The conversation's brake holds (`tool_calls`): a page that never answers is not tried for ever."""
    place = web(lambda turn, n, whole: start(url=HOME) if (turn, n) == ("chat", 1) else {"content": "Le site ne répond pas."}
                if turn == "chat" else use("click_element", call=f"tc_{n}", server="stealth", text_match="slow"))
    place.says({"slow": "Not done in time: the page is still loading."})
    place.ask("m1", ASK)
    assert wait_until(lambda: tasks(place.bridge) and tasks(place.bridge)[0]["state"] == "done", timeout=90), states(place)
    assert states(place)[0][1] == "loop" and len(place.pages) < 100, (states(place), len(place.pages))


@pytest.mark.parametrize("again", [False, True])
def test_the_way_to_take_over_stays_after_a_bot_check(web, again):
    """Nobody came within the wait, the task is over: the released apps still find « Prendre la main » where they read it
    (BrowserCards `asksHand`: the last page step since the person's last message), until they write again. `again`: the
    task tried the site once more, refused (Alex 26/12: told to take over, no button)."""
    stop = ("Stopped: a bot check (DataDome) on trains.fr still blocks your browser. Your person was told and can take over "
            "your browser to pass it. Tell them in one short sentence, then stop.")

    def script(turn, n, whole):
        if turn == "chat":
            return start(url=HOME) if n == 1 else {"content": "Un contrôle bloque le site." if n == 2 else "D'accord."}
        if again and n == 1:
            return use("navigate", server="stealth", url=HOME + "billets")
        return {"content": "Un contrôle anti-robot bloque trains.fr."}

    def hand():
        steps = []
        for item in page(place.bridge, place.thread)["items"]:
            if item["kind"] == "message" and item["role"] == "person":
                steps = []
            if item["kind"] == "tool" and item["tool"]["name"].startswith("mcp__stealth__"):
                steps.append(item["tool"]["result"])
        return bool(steps) and "Stopped: a bot check" in steps[-1]

    place = web(script)
    place.says({HOME: stop, "billets": "Refused: a bot check on trains.fr stopped your browser in this turn."})
    place.ask("m1", ASK)
    assert wait_until(lambda: place.told("Un contrôle bloque le site."), timeout=30), place.why()
    assert hand(), page(place.bridge, place.thread)["items"]
    # in the turn it answers, before the agent's words
    kinds = [i["kind"] for i in page(place.bridge, place.thread)["items"]]
    assert kinds[-1] == "message" and "tool" in kinds, kinds
    place.ask("m2", "Laisse tomber")
    assert wait_until(lambda: place.told("D'accord."), timeout=20) and not hand()


def test_their_photo_and_file_go_to_the_task_with_their_words(web):
    jpeg = b"\xff\xd8\xff\xe0" + b"lamp" * 40 + b"\xff\xd9"

    def script(turn, n, whole):
        if turn == "chat":
            return turns(n, {1: lambda: start(url=HOME), 3: lambda: follow_up(place, text="Et celle-là ?")})
        return {"content": FOUND}

    place = web(script)
    kept = place.bridge.post("/v1/files", headers=AUTH, data={"agent": "wellness"},
                             files={"file": ("mesures.txt", b"80 cm", "text/plain")}).json()
    photo = {"kind": "image", "name": "lampe.jpg", "mime": "image/jpeg", "data": base64.b64encode(jpeg).decode()}
    paper = {"kind": "document", "name": "mesures.txt", "mime": "text/plain", "size": 5, "path": kept["path"]}

    def sent(n, *files):
        answer = place.bridge.post(f"/v1/threads/{place.thread}/messages", headers=AUTH, json={
            "agent": "wellness", "client_id": f"browse-task-f{n}", "text": "Trouve cette lampe sur ikea.com", "attachments": files})
        assert answer.status_code == 200, answer.text

    sent(1, photo, paper)
    assert place.over(), place.why()
    first = place.of("task")[0]["messages"]
    asked = next(m["content"] for m in first if m["role"] == "user")
    assert kept["path"] in json.dumps(asked) and "Photo jointe → /" in json.dumps(asked, ensure_ascii=False), asked
    sent(2, photo)
    assert place.over(runs=2), place.why()
    again = [m["content"] for m in place.of("task")[-1]["messages"] if m["role"] == "user"][-1]
    assert "Photo jointe → /" in json.dumps(again, ensure_ascii=False), again


def test_what_the_agent_starts_or_adds_by_itself_is_not_the_persons_word(web):
    """Telling a result, it goes on with the task then starts another: no new limit, no « their last message is the
    request itself »; the person's own next words give the limit back."""
    def script(turn, n, whole):
        if turn == "chat":
            trains = lambda text: use("tell_task", id=kept("Trains")["id"], text=text, say="Je regarde.")
            return turns(n, {1: lambda: start(url=HOME), 2: lambda: trains("Vérifie aussi dimanche."),
                             3: lambda: use("start_task", title="Hôtels", instructions="Regarde les hôtels sur hotels.fr",
                                            browser=True, say="Je regarde."),
                             5: lambda: trains("Et lundi ?")})
        return {"content": FOUND}

    def kept(title):
        job = next(t for t in tasks(place.bridge) if t["title"].startswith(title))
        return json.loads((place.bridge.data / "jobs" / f"{job['id']}.json").read_text())

    place = web(script)
    place.ask("m1", ASK)
    assert wait_until(lambda: len(tasks(place.bridge)) == 2, timeout=40), (states(place), place.why()[-900:])
    assert wait_until(lambda: kept("Hôtels").get("handed_back"), timeout=40), states(place)
    assert kept("Trains")["runs"] == 2 and "earlier_eur" not in kept("Trains")
    firsts = [json.dumps(b["messages"], ensure_ascii=False) for b in place.of("task")]
    assert "bip:task-request" in firsts[0]
    assert "bip:task-request" not in next(f for f in firsts if "Regarde les hôtels sur hotels.fr" in f)
    place.ask("m2", "Et lundi ?")
    assert wait_until(lambda: kept("Trains")["runs"] == 3, timeout=30), place.why()[-900:]
    assert "earlier_eur" in kept("Trains")
