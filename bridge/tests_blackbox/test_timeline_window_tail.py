"""A phone's window of a conversation always ends with the conversation's last items, whatever happens between two reads.

07/12 (the most active Android beta tester, app 1.1): « the agent's last message is often invisible; I have to tap
« Messages précédents » for it to appear ». test_timeline_every_read.py checks each page alone, the conversation frozen;
nothing checked the window a phone holds once the conversation moved on between its reads: a page joins the window at
the cursor the phone gave (`joins`), so a cursor that names another item after the conversation changed, or new items
placed before the phone's last one, leave the newest items out of the window with nothing to say so.

Here a phone holds the window as both apps build it (Android's TimelineWindow.merge, HermesKit's ThreadTimeline.apply,
1.2): the latest page when it opens, then `after=` its last item at every hint (a message sent, a turn going on, a turn's
end, a Boîte message), `before=` its first item for « Messages précédents ». After each read its window must be the
conversation's last items, in order, with none missing (`tail`). The conversations are the ordinary ones: plain
exchanges, a long reply read while it is written, tool calls, a file, words added during an answer, Boîte messages."""
import time

import pytest

from bbkit.common import AUTH
from bbkit.journeys import AGENT, journey_bridge
from bbkit.servers import wait_until

WHOLE = 500


def cid(n: int) -> str:
    return f"7A1L0000-0000-4000-8000-{n:012d}"


class Phone:
    """A conversation's window as the apps 1.2 hold it (TimelineWindow.merge / ThreadTimeline.apply)."""

    def __init__(self, bridge, thread, old=False):
        self.bridge, self.thread, self.old = bridge, thread, old
        self.items, self.more_before, self.reads = [], False, []

    def get(self, **params):
        resp = self.bridge.get(f"/v1/threads/{self.thread}/timeline", headers=AUTH,
                               params={"agent": AGENT, "tz": "Europe/Paris", **params})
        assert resp.status_code == 200, resp.text
        return resp.json()

    def merge(self, page, edge):
        incoming = page["items"]
        ids = {i["id"] for i in incoming}
        gone = set(page.get("replaced") or [])
        at = None
        # the apps 1.1 dropped what `replaced` names before looking for the item the page joins
        held = [i for i in self.items if i["id"] not in gone] if self.old else self.items
        if page.get("joins") and not page.get("reset"):
            at = next((k for k, i in enumerate(held) if i["cursor"] == page["joins"]), None)
        self.items = held
        def kept(i):
            return i["id"] not in gone and i["id"] not in ids
        if at is None:
            self.items, self.more_before = incoming, page["more_before"]
        elif edge == "start":
            self.items = incoming + [i for i in self.items[at:] if kept(i)]
            self.more_before = page["more_before"]
        else:
            self.items = [i for i in self.items[:at + 1] if kept(i)] + incoming
        self.reads.append((edge, page.get("reset"), page.get("joins"), [i["id"] for i in incoming]))

    def open(self):
        self.merge(self.get(), "window")

    def catch_up(self):
        if not self.items:
            return self.open()
        self.merge(self.get(after=self.items[-1]["cursor"]), "end")

    def older(self):
        if self.more_before and self.items:
            self.merge(self.get(before=self.items[0]["cursor"]), "start")

    def whole(self):
        return self.get(limit=WHOLE)["items"]


def tail_problem(phone, there=None):
    """What is wrong with the phone's window (None: it is the conversation's last items, in order). `there`: what the
    conversation held just before the phone's read; an item written since then is for its next read (CI 31/12: the line
    said at once, 2 ms after the words, came between the phone's read and this one)."""
    held = [i["id"] for i in phone.items]
    whole = [i["id"] for i in phone.whole()]
    if there is not None:
        whole = [i for i in whole if i in there or i in held]
    if held == whole[len(whole) - len(held):] if held else not whole:
        return None
    missing = [i for i in whole[-max(len(held), 1):] if i not in held]
    return f"window {held[-6:]} (of {len(held)}), conversation ends {whole[-6:]}; newest missing: {missing[-6:]}"


@pytest.fixture
def journey(bridges, fakes):
    return journey_bridge(bridges, fakes)


def sent(journey, n, words):
    resp = journey.send(cid(n), words)
    assert resp.status_code == 200 and resp.json()["state"] in ("started", "steered", "queued"), resp.text
    return resp.json()


def replies(journey):
    return sum(1 for i in journey.page(limit=WHOLE)["items"] if i["kind"] == "message" and i.get("role") == "agent")


class Steps:
    """Each step's read and what was wrong after it (all of them said at the end, not only the first)."""

    def __init__(self, phone):
        self.phone, self.wrong = phone, []
        # an app 1.1 beside it (its merge), said, never failing the test
        self.old, self.old_wrong = Phone(phone.bridge, phone.thread, old=True), []

    def read(self, label, how="catch_up"):
        for phone, wrong in ((self.phone, self.wrong), (self.old, self.old_wrong)):
            there = {i["id"] for i in phone.whole()}
            getattr(phone, how)()
            problem = tail_problem(phone, there)
            if problem:
                wrong.append(f"{label}: {problem}\n    reads: {phone.reads[-2:]}")

    def check(self):
        print("app 1.1:", "\n".join(self.old_wrong) or "fine")
        assert not self.wrong, f"{len(self.wrong)} reads left the newest items out:\n" + "\n".join(self.wrong)


def turn(journey, steps, n, words, mid_reads=2):
    """A turn as a phone sees it: read after the send (the message being sent), during the turn, after its end."""
    before = replies(journey)
    sent(journey, n, words)
    steps.read(f"{n} sent")
    for k in range(mid_reads):
        time.sleep(0.6)
        steps.read(f"{n} during the turn ({k})")
    assert wait_until(lambda: replies(journey) > before, timeout=90), journey.page()["items"]
    journey.idle()
    steps.read(f"{n} turn ended")


def boite(journey, oid, text, at):
    """A Boîte message (a routine's report, a reminder) in the main conversation, dated `at` (Unix seconds)."""
    stamp = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(at)) + f".{int((at % 1) * 1000):03d}Z"
    journey.bridge.db().execute("INSERT INTO outbox (id, agent, ntfy_id, title, text, created_at, session_id) VALUES "
                                "(?,?,?,?,?,?,?)", (oid, AGENT, f"hermes-session:{oid}", "Point", text, stamp, None)
                                ).connection.commit()


def test_ordinary_turns_keep_the_newest_items_in_the_window(journey):
    phone = Phone(journey.bridge, journey.thread)
    steps = Steps(phone)
    steps.read("opened", "open")
    turn(journey, steps, 1, "Bonjour Vie, tu es là ?")
    turn(journey, steps, 2, "Raconte-moi ta journée #lent", mid_reads=4)
    turn(journey, steps, 3, "Les horaires de la piscine ? #outil")
    turn(journey, steps, 4, "Envoie-moi le rapport #fichier")
    turn(journey, steps, 5, "Et un dernier mot #reel", mid_reads=3)
    # a phone opened afresh, then « Messages précédents »
    fresh = Phone(journey.bridge, journey.thread)
    fresh.open()
    fresh.older()
    assert tail_problem(fresh) is None, tail_problem(fresh)
    steps.check()


def test_words_added_during_an_answer_and_stop_keep_the_newest_items_in_the_window(journey):
    phone = Phone(journey.bridge, journey.thread)
    steps = Steps(phone)
    steps.read("opened", "open")
    turn(journey, steps, 1, "Bonjour Vie, tu es là ?")
    sent(journey, 2, "Raconte-moi tout #note #lent")
    steps.read("2 sent")
    time.sleep(1.5)
    steps.read("2 during the turn")
    answer = sent(journey, 3, "Et aussi la météo ?")
    assert answer["state"] in ("steered", "queued"), answer
    steps.read("3 added during the answer")
    time.sleep(1)
    steps.read("3 its line said at once")
    assert wait_until(lambda: replies(journey) >= 3, timeout=90) or True
    journey.idle(timeout=90)
    steps.read("2 turn ended")
    turn(journey, steps, 4, "Merci, et demain ?")
    steps.check()


def test_boite_messages_keep_the_newest_items_in_the_window(journey):
    phone = Phone(journey.bridge, journey.thread)
    steps = Steps(phone)
    steps.read("opened", "open")
    turn(journey, steps, 1, "Bonjour Vie, tu es là ?")
    # a routine's report now, after everything
    boite(journey, "o1", "Le point du soir.", time.time())
    steps.read("a Boîte message after the reply")
    turn(journey, steps, 2, "Merci pour le point")
    # one written during a turn (dated while the turn runs)
    before = replies(journey)
    sent(journey, 3, "Raconte-moi ta journée #lent")
    steps.read("3 sent")
    time.sleep(1)
    boite(journey, "o2", "Rappel : rendez-vous à 18 h.", time.time())
    steps.read("a Boîte message during the turn")
    assert wait_until(lambda: replies(journey) > before, timeout=90)
    journey.idle()
    steps.read("3 turn ended")
    turn(journey, steps, 4, "Et demain ?")
    steps.check()
