"""The Carnet's nightly pass over several nights (review of 21/12, zone 9): what the agents missed is read once, on both
engines, whatever happened meanwhile: a summary, a long conversation, more than one night can hold, an answer cut
short or empty. Nothing leaves « À ranger » unless it was filed or set aside, and « Oublie ça » leaves no copy."""
import json
import sqlite3
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_notebook import in_french, nightly, notebook, tidy
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send

NAMES = ["Anselme", "Berthe", "Casimir", "Dorine", "Eusebe", "Fantine", "Gaspard", "Hermine", "Isidore", "Josiane",
         "Kleber", "Leonce", "Mahaut", "Norbert", "Odilon", "Perrine", "Quentin", "Roseline", "Sidonie", "Tancrede",
         "Ursule", "Valere", "Wandrille", "Xaviere", "Yolande", "Zephyrin", "Aldric", "Blandine", "Cyprien", "Delphine"]
GARDEN = "Il faudra aussi penser au jardin et aux volets de la maison. "


def meeting(n, pad=""):
    return f"Le rendez-vous avec {NAMES[n]} est le {n % 28 + 1} janvier. {pad}"


def named(text):
    return [n for n in NAMES if n in text]


def turns(first, last, start, pad=""):
    """One turn a minute from `start`, answered."""
    rows = []
    for n in range(first, last):
        rows += [{"role": "user", "content": meeting(n, pad), "timestamp": start + n * 60},
                 {"role": "assistant", "content": "Entendu, je le garde en tête. " * 12, "timestamp": start + n * 60 + 5}]
    return rows


def sent(fakes, since=0):
    """What each call of the pass held, from the `since`th on."""
    return [c["body"]["messages"][1]["content"] for c in fakes.model.chats[since:]]


def state_of(bridge):
    return json.loads((notebook(bridge) / "state.json").read_text())


def state_to_change(bridge):
    """The state, for a test that writes it from outside while the bridge runs: once the day's opening of the app is
    noted (ask.rs `app_seen`, apart from the first request that finds a Carnet), else that write takes the test's back
    (28/12: 4 runs in 400 on four cores, red on the public CI)."""
    bridge.get("/v1/notebook/settings", headers=AUTH)
    assert wait_until(lambda: "active_days" in state_of(bridge))
    return state_of(bridge)


# -- both engines ----------------------------------------------------------------------------------------------------

def test_what_one_night_cannot_hold_is_read_the_next_ones(engine, bridges, fakes):
    """30 long turns in a day: the oldest first, each sent once, until none is left."""
    bridge = nightly(bridges, fakes)
    in_french(bridge)
    now = time.time()
    fakes.hermes.add_session("s1", turns(0, 30, now - 7200, GARDEN * 11), last_active=now)
    nights = [tidy(bridge) for _ in range(4)]
    seen = [named(text) for text in sent(fakes)]
    print("nights", [len(s) for s in seen], "characters", [len(t) for t in sent(fakes)])
    assert [n for night in seen for n in night] == NAMES, seen
    assert len(seen) == 3 and [run["model_called"] for run in nights] == [True, True, True, False], nights


def test_the_first_night_reads_what_was_said_since_the_last_pass_that_read(engine, bridges, fakes):
    """An install of 1.3: every pass said « no conversation ». What was said since the last one that read something
    comes back; what that one read does not."""
    bridge = nightly(bridges, fakes)
    in_french(bridge)
    now = time.time()

    def at(days):
        return (datetime.now(timezone.utc) - timedelta(days=days)).strftime("%Y-%m-%dT%H:%M:%SZ")
    state = state_to_change(bridge)
    state["cursors"] = {"wellness": {"s1": 2}}
    state["tidy"] = {"since": now - 3600, "runs": [
        {"at": at(1), "reason": "no conversation", "turns_seen": 0}, {"at": at(5), "reason": "no conversation", "turns_seen": 0},
        {"at": at(6), "reason": "filed", "turns_seen": 4}, {"at": at(7), "reason": "nothing to file", "turns_seen": 2}]}
    (notebook(bridge) / "state.json").write_text(json.dumps(state))
    old, since = turns(0, 1, now - 8 * 86400), turns(1, 2, now - 4 * 86400)
    fakes.hermes.add_session("s1", old + since, last_active=now - 4 * 86400 + 65)
    fakes.hermes.add_session("s2", turns(2, 3, now - 3600), last_active=now - 3000)
    assert tidy(bridge)["model_called"] is True
    assert named(sent(fakes)[0]) == NAMES[1:3]
    assert tidy(bridge)["model_called"] is False


def test_each_turn_says_the_day_it_was_said(engine, bridges, fakes):
    """« demain » said 19 days ago is not tomorrow."""
    bridge = nightly(bridges, fakes)
    in_french(bridge)
    said = time.time() - 19 * 86400
    state = state_to_change(bridge)
    at = (datetime.now(timezone.utc) - timedelta(days=21)).strftime("%Y-%m-%dT%H:%M:%SZ")
    state["tidy"] = {"since": time.time() - 3600, "runs": [{"at": at, "reason": "filed", "turns_seen": 4}]}
    (notebook(bridge) / "state.json").write_text(json.dumps(state))
    fakes.hermes.add_session("s1", [
        {"role": "user", "content": "Rappelle-moi demain d'appeler Garcia.", "timestamp": said},
        {"role": "assistant", "content": "D'accord.", "timestamp": said + 5}], last_active=said + 5)
    run = tidy(bridge)
    assert run["model_called"] is True, (run, state_of(bridge)["tidy"]["runs"])
    assert f"said {datetime.fromtimestamp(said, timezone.utc):%A %Y-%m-%d}]" in sent(fakes)[0], sent(fakes)[0]


def with_to_sort(bridge, lines):
    folder = notebook(bridge) / "carnet"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "À ranger.md").write_text("# À ranger\n\n" + "".join(f"- {line} — *Wellness, 2026-12-01*\n" for line in lines))


def to_sort(bridge):
    return named((notebook(bridge) / "carnet" / "À ranger.md").read_text())


def test_an_answer_cut_short_files_nothing_and_comes_back_by_halves(engine, bridges, fakes):
    bridge = nightly(bridges, fakes)
    in_french(bridge)
    with_to_sort(bridge, [f"{n} habite au {i + 3} rue des Lilas" for i, n in enumerate(NAMES[:8])])
    fakes.hermes.add_session("s1", turns(8, 10, time.time() - 600), last_active=time.time())
    fakes.model.notebook_lines = [{"op": "note", "agent": "wellness", "kind": "person", "page": NAMES[0], "section": "who",
                                   "facts": ["Habite au 3 rue des Lilas"], "lines": [1]}]
    fakes.model.notebook_cut = '{"op": "note", "agent": "wellness", "kind": "per'
    run = tidy(bridge)
    assert (run["reason"], run["applied"]) == ("the answer was cut short", 0), run
    assert to_sort(bridge) == NAMES[:8]
    # half of the ten the next night: the two turns first, then the lines
    fakes.model.notebook_cut = None
    fakes.model.notebook_lines = [{"op": "skip", "lines": [1, 2, 3]}]
    run = tidy(bridge)
    assert run["reason"] == "filed", run
    assert [sorted(named(text)) for text in sent(fakes)] == [sorted(NAMES[:10]), sorted(NAMES[:3] + NAMES[8:10])]
    assert to_sort(bridge) == NAMES[3:8]
    assert tidy(bridge)["reason"] == "filed"
    assert named(sent(fakes)[2]) == NAMES[3:8]


def test_no_answer_is_asked_again_three_nights_at_most(engine, bridges, fakes):
    bridge = nightly(bridges, fakes)
    in_french(bridge)
    with_to_sort(bridge, [f"{NAMES[0]} habite au 3 rue des Lilas"])
    fakes.hermes.add_session("s1", turns(1, 2, time.time() - 600), last_active=time.time())
    fakes.model.notebook_silent = True
    for _ in range(3):
        assert tidy(bridge)["reason"] == "no answer"
        assert to_sort(bridge) == NAMES[:1]
    assert [named(text) for text in sent(fakes)] == [NAMES[:2]] * 3
    # the turn is left there; the line says nothing to two more passes, then stays in « À ranger » for the person
    fakes.model.notebook_silent = False
    for _ in range(3):
        tidy(bridge)
    assert [named(text) for text in sent(fakes, 3)] == [NAMES[:1]] * 2
    assert to_sort(bridge) == NAMES[:1]


def test_a_message_not_answered_yet_waits_for_its_answer(engine, bridges, fakes):
    bridge = nightly(bridges, fakes)
    in_french(bridge)
    now = time.time()
    rows = turns(0, 1, now - 600) + [{"role": "user", "content": meeting(1), "timestamp": now - 5}]
    fakes.hermes.add_session("s1", rows, last_active=now)
    tidy(bridge)
    assert named(sent(fakes)[0]) == NAMES[:1]
    # answered since: read with its answer, once, and nothing of before again
    rows.append({"role": "assistant", "content": "Berthe est notée.", "timestamp": time.time()})
    fakes.hermes.add_session("s1", rows, last_active=time.time())
    tidy(bridge)
    [_, second] = sent(fakes)
    assert named(second) == NAMES[1:2] and "Berthe est notée." in second
    assert tidy(bridge)["model_called"] is False


# -- the Rust engine's own turns -------------------------------------------------------------------------------------

def is_tidy(body):
    return "You tidy a person's notebook" in json.dumps(body["messages"][0])


def rust(bridges, model, compression=None, memory=None):
    def prepare(b):
        folder = profile_of(b)
        if compression:
            with (folder / "config.yaml").open("a") as out:
                out.write(f"compression:\n  threshold_tokens: {compression}\n")
        if memory:
            (folder / "memories" / "MEMORY.md").write_text("\n§\n".join(memory))
    bridge = _setup_rust_bridge(bridges, model.url, prepare=prepare)
    in_french(bridge)
    return bridge


def profile_of(bridge):
    return Path(bridge.config["hermes"]["home"]) / "profiles" / "wellness"


def rows_of(bridge, query="SELECT session_id, COUNT(*), SUM(compacted) FROM messages GROUP BY session_id"):
    with sqlite3.connect(f"file:{profile_of(bridge) / 'state.db'}?mode=ro", uri=True) as db:
        return db.execute(query).fetchall()


def talk(bridge, thread, key, text):
    answer = send(bridge, thread, f"nights-{key}-000", text)
    assert answer.status_code == 200, answer.text
    thread = answer.json()["thread"]
    assert wait_until(lambda: page(bridge, thread)["pending"]["run"] is None, timeout=30)
    return thread


def main_thread(bridge):
    return bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]


def a_night(bridge, model):
    before = len(model.calls)
    run = tidy(bridge)
    return run, " ".join(c["messages"][1]["content"] for c in model.calls[before:] if is_tidy(c))


def test_a_summary_made_meanwhile_hides_nothing_from_the_night(bridges):
    model = MockOpenAI(lambda b: {"content": '{"op": "end"}' if is_tidy(b) else "Entendu."}).start()
    bridge = rust(bridges, model, compression=3000)
    thread = main_thread(bridge)
    for n in range(10):
        thread = talk(bridge, thread, f"a{n}", meeting(n, GARDEN * 12 if n > 4 else ""))
    run, text = a_night(bridge, model)
    assert (run["turns_seen"], named(text)) == (10, NAMES[:10]), run
    before = rows_of(bridge)[0][2]
    for n in range(10, 20):
        thread = talk(bridge, thread, f"a{n}", meeting(n, GARDEN * 12))
    assert rows_of(bridge)[0][2] > before   # summed up since
    run, text = a_night(bridge, model)
    assert run["turns_seen"] == 10, run
    read = named(text)
    while run.get("waiting"):
        run, text = a_night(bridge, model)
        read += named(text)
    assert read == NAMES[10:20]
    assert "Résumé automatique" not in text
    assert a_night(bridge, model)[0]["reason"] == "no conversation"


def test_past_500_rows_the_last_ones_are_read(bridges):
    model = MockOpenAI(lambda b: {"content": '{"op": "end"}' if is_tidy(b) else "Entendu pour la piscine."
                                  if "piscine" in json.dumps(b["messages"][-2:]) else "Entendu."}).start()
    bridge = rust(bridges, model)
    thread = talk(bridge, main_thread(bridge), "b0", "Bonjour, on commence.")
    session = rows_of(bridge)[0][0]
    old = time.time() - 86400
    with sqlite3.connect(profile_of(bridge) / "state.db", timeout=20) as db:
        for n in range(260):
            for role, text in (("user", f"Vieux sujet {n}"), ("assistant", f"Vieille reponse {n}")):
                db.execute("INSERT INTO messages (session_id, role, content, timestamp, message_uid) VALUES (?, ?, ?, ?, ?)",
                           (session, role, text, old + n, f"old_{role}_{n}"))
    talk(bridge, thread, "b1", "Mets la piscine le 3 janvier avec Anselme dans mon agenda.")
    brief = bridge.get("/v1/live/brief", headers=AUTH, params={"agent": "wellness"}).json()["text"]
    assert "Mets la piscine" in brief, brief[-600:]
    run, text = a_night(bridge, model)
    assert named(text) == ["Anselme"], run


def test_forgetting_leaves_no_copy_from_before_a_translation(bridges):
    model = MockOpenAI(lambda b: {"content": "OK"}).start()
    bridge = rust(bridges, model, memory=["Léa Martin chausse du 36", "Aime le jazz"])
    copy = profile_of(bridge) / "memories" / "MEMORY.md.before-translation"
    copy.write_text("Léa Martin wears size 36\n§\nLikes jazz")
    asked = bridge.post("/v1/notebook/forget/preview", json={"texts": ["Léa Martin chausse du 36"]}, headers=AUTH,
                        params={"lang": "fr"})
    assert asked.status_code == 200 and copy.exists(), asked.text   # a preview erases nothing
    done = bridge.post("/v1/notebook/forget/confirm", json={"token": asked.json()["token"]}, headers=AUTH)
    assert done.status_code == 200, done.text
    assert not copy.exists() and "Aime le jazz" in (profile_of(bridge) / "memories" / "MEMORY.md").read_text()
    assert "36" not in (profile_of(bridge) / "memories" / "MEMORY.md").read_text()
