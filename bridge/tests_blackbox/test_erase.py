"""An agent deleted (or a conversation) leaves none of its words, on the disk and in the bridge's answers, even when the
bridge is killed in the middle; what the agents deleted before had left goes at the next start (bridge-rs/src/erase.rs)."""
import os
import shutil
import signal
import sqlite3
import threading
import time
from contextlib import closing
from pathlib import Path

import httpx
import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_activation_profiles import listed, managed, still_available
from test_conversation_activation import AGENT, activate, old_thread, place  # noqa: F401 (a fixture)
from test_threads_more import NOW, get, main_session

GONE, KEPT = "mot-azalee", "mot-verveine"
ROWS = 3000     # enough for the erasure to have a middle


def on_disk(b, word):
    """The files (and names) of the place that hold `word`; not the bridge's own log, the test's requests are in it."""
    needle, found = word.encode(), []
    for path in Path(b.root).rglob("*"):
        if path == b.log_path or path.is_symlink():
            continue
        try:
            if word in path.name or (path.is_file() and needle in path.read_bytes()):
                found.append(str(path.relative_to(b.root)))
        except OSError:
            continue
    return found


def seed(b, agent, word):
    """What an agent's life leaves in the bridge's own stores, beside its conversations (nothing its main one shows)."""
    assert not b.running
    now = time.time()
    with closing(sqlite3.connect(str(b.db_path))) as db, db:
        db.executemany("INSERT INTO turn_times (agent,run_id,session_id,started,ended,took) VALUES (?,?,?,?,?,?)",
                       [(agent, f"r-{n}", "autre", now, now, f"{word} site {n}") for n in range(ROWS)])
        db.execute("INSERT INTO notifications (id,agent,type,preview,state,created_at) VALUES (?,?,?,?,?,?)",
                   (f"n-{agent}", agent, "boite", word, "open", NOW))
    for folder in ("live-calls", "briefs", "call-recaps", "posted"):
        (b.state_dir / folder / agent).mkdir(parents=True, exist_ok=True)
        (b.state_dir / folder / agent / "s.json").write_text(f'{{"records": [], "text": "{word}"}}')


def rows_of(b, agent):
    uri = f"file:{b.db_path}?mode=ro"
    try:
        with closing(sqlite3.connect(uri, uri=True, timeout=0.2)) as db:
            return db.execute("SELECT count(*) FROM turn_times WHERE agent=?", (agent,)).fetchone()[0]
    except sqlite3.OperationalError:
        return None


def full_place(b, model, fakes):
    home = managed(b, model, fakes, ("rose",))
    thread, history = old_thread(b)
    activate(b)
    b.start(write=False)
    said = b.post("/v1/threads/main/messages", headers=AUTH,
                  json={"agent": "rose", "client_id": "rose-first-1", "text": f"{GONE} : mon rendez-vous"})
    assert said.status_code == 200, said.text
    assert wait_until(lambda: any(i.get("role") == "agent" for i in b.get(
        "/v1/threads/main/timeline", headers=AUTH, params={"agent": "rose"}).json()["items"]), timeout=20)
    b.stop()
    seed(b, "rose", GONE)
    seed(b, AGENT, KEPT)
    assert on_disk(b, GONE) and on_disk(b, KEPT)
    return home, thread, history


def erased(b, home, thread, history):
    left = lambda: on_disk(b, GONE)   # noqa: E731
    assert wait_until(lambda: not left(), timeout=30), left()
    assert not (home / "profiles" / "rose").exists() and "rose" not in listed(b)
    assert "[agents.rose]" not in b.toml_text()
    # the other agent keeps all of its own, and answers
    assert rows_of(b, AGENT) == ROWS
    assert len([p for p in on_disk(b, KEPT) if p.endswith("s.json")]) == 4
    still_available(b, thread, history)
    # the old name is never given again
    made = b.post("/v1/agents", headers=AUTH, json={"name": "Rose", "lang": "fr", "kind": "daily"})
    assert made.status_code == 201, made.text
    names = [key for key, row in listed(b).items() if row["name"] == "Rose"]
    assert names == ["rose-2"]


@pytest.mark.parametrize("moment", ["never", "its folder is gone", "half its rows are gone"])
def test_a_deleted_agent_leaves_no_word_even_killed_in_the_middle(place, fakes, moment):   # noqa: F811
    b, model = place
    home, thread, history = full_place(b, model, fakes)
    b.start(write=False)
    if moment == "never":
        assert b.delete("/v1/agents/rose", headers=AUTH).status_code == 204
        assert not on_disk(b, GONE)     # at once, not at the next round
        erased(b, home, thread, history)
        return

    def ask():
        try:
            httpx.delete(f"{b.url}/v1/agents/rose", headers=AUTH, timeout=60)
        except httpx.HTTPError:
            pass     # killed under it

    asking = threading.Thread(target=ask, daemon=True)
    asking.start()
    folder = home / "profiles" / "rose"
    reached = (lambda: not folder.exists()) if moment == "its folder is gone" else (
        lambda: (rows_of(b, "rose") or ROWS) < ROWS)
    deadline = time.monotonic() + 20
    while not reached() and time.monotonic() < deadline:
        time.sleep(0.0005)
    os.killpg(b.process.pid, signal.SIGKILL)
    b.process.wait(timeout=5)
    asking.join(timeout=10)
    b.stop()
    assert not folder.exists() and on_disk(b, GONE), "not killed in the middle"
    b.start(write=False)
    erased(b, home, thread, history)


def test_what_an_agent_deleted_before_had_left_goes_at_the_next_start(place, fakes):   # noqa: F811
    b, model = place
    home, thread, history = full_place(b, model, fakes)
    # as a bridge before 1.3.1 left it: its folder and its section gone, every word of it in the bridge's own stores
    shutil.rmtree(home / "profiles" / "rose")
    text = b.toml_text()
    start = text.index("[agents.rose]")
    end = text.find("\n[", start)
    b.config_path.write_text(text[:start] + ("" if end < 0 else text[end + 1:]))
    b.start(write=False)
    erased(b, home, thread, history)
    line, = b.logged("what the agents deleted before had left behind: erased")
    assert line["erased"] == 1 and line["left"] == 0
    assert "rose" not in str(line)


def test_an_agent_out_of_sight_loses_nothing(place, fakes):   # noqa: F811
    """Its folder can't be seen at that start (a disk not there yet): it is not a deleted agent."""
    b, model = place
    home, _, _ = full_place(b, model, fakes)
    folder, aside = home / "profiles" / "rose", home / "rose-aside"
    folder.rename(aside)
    kept = {p for p in on_disk(b, GONE) if p.startswith("data/")}
    assert kept
    b.start(write=False)
    time.sleep(3)
    assert kept <= set(on_disk(b, GONE)) and rows_of(b, "rose") == ROWS
    b.stop()
    shutil.rmtree(folder, ignore_errors=True)
    aside.rename(folder)
    b.start(write=False)
    time.sleep(3)
    assert "rose" in listed(b) and rows_of(b, "rose") == ROWS and kept <= set(on_disk(b, GONE))


def test_a_deleted_conversation_does_not_come_back_from_the_boite(bridges, fakes):
    """21/12: the messages the Boîte had for a deleted conversation came back in the main one. A routine's report, filed
    there on purpose, stays."""
    main_session(fakes)
    fakes.hermes.add_session("api_side", [{"role": "user", "content": "Vacances ?"}], title="Vacances",
                             last_active=5, started_at=0.5)
    bridge = bridges.new()
    message = "INSERT INTO outbox (id,agent,text,created_at,session_id) VALUES (?,?,?,?,?)"
    bridge.seed_db([(message, ("a" * 32, "wellness", f"{GONE} : le devis est là", NOW, "api_side")),
                    (message, ("b" * 32, "wellness", f"{KEPT} : la météo de lundi", NOW, None))])
    bridge.start()

    def main():
        return str(get(bridge, "/v1/threads/main/timeline", agent="wellness")["items"])

    side, = [t for t in get(bridge, "/v1/threads", agent="wellness")["threads"] if t["kind"] == "side"]
    assert GONE in str(get(bridge, f"/v1/threads/{side['id']}/timeline", agent="wellness")["items"])
    assert GONE not in main() and KEPT in main()
    assert bridge.delete(f"/v1/threads/{side['id']}", headers=AUTH).status_code == 204
    assert GONE not in main() and KEPT in main()
    assert not on_disk(bridge, GONE) and on_disk(bridge, KEPT)
    bridge.restart()
    assert GONE not in main() and KEPT in main()
