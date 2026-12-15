"""Per-place upgrade, independent of the lab environment and its migration script.

Exercise the old HTTP API on a native bridge before and after the switch. The
older Hermes executable and installer need a separate upgrade rehearsal.
"""

import json
import sqlite3
from contextlib import closing
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_empty_sessions import idle
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send

AGENT = "wellness"
PARAMS = {"agent": AGENT}
ANSWER = "Le dossier est prêt."


@pytest.fixture
def place(bridges, tmp_path):
    model = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        b = _setup_rust_bridge(bridges, model.url)
        b.stop()
        # A cloud bridge removes SSH keys in place_home on startup. Only allow
        # the test's own, newly made HOME, even if bbkit defaults change.
        assert b.root.resolve().parent == tmp_path.resolve()
        assert b.home.resolve() == b.root.resolve() / "home"
        assert Path(b.env()["HOME"]) == Path(b.config["place_home"]) == b.home
        assert not (b.home / ".ssh").is_symlink()
        assert "BIPAGENTS_LAB_REFONTE" not in b.env()
        for path in (b.config_path, b.db_path, Path(b.config["hermes"]["home"])):
            assert path.resolve(strict=True).is_relative_to(b.root.resolve())
        assert b.config["hermes"]["rust_agent"] is True
        b.config.update(cloud=True, place={"spare_agents": 0})
        b.write_config()
        yield b, model
    finally:
        model.stop()


def command(b, action, *, refuse=False):
    assert not b.running and "BIPAGENTS_LAB_REFONTE" not in b.env()
    result = b.cli("conversations", action, "--config", str(b.config_path))
    if refuse:
        assert result.returncode > 0, (action, result.returncode)
    else:
        assert result.returncode == 0, (action, result.returncode, result.stderr[-400:])
    return result


def status(b, expected):
    info = json.loads(command(b, "status").stdout)
    assert info["state"] == expected
    assert type(info["generation"]) is int and type(info["dirty"]) is bool
    return info


def read_db(path):
    uri = path.resolve(strict=True).as_uri() + "?mode=ro"
    return closing(sqlite3.connect(uri, uri=True))


def activate(b):
    command(b, "activate")
    info = status(b, "active")
    generation = info["generation"]
    assert generation > 0 and not info["dirty"]
    profile = Path(b.config["hermes"]["home"]) / "profiles" / AGENT / "state.db"
    for path in (b.db_path, profile):
        with read_db(path) as db:
            assert db.execute("SELECT phase, generation FROM lab_migration").fetchall() == [
                ("active", generation)
            ]
    command(b, "activate")
    assert status(b, "active") == info
    return generation


def main(b):
    response = b.get("/v1/threads/main", headers=AUTH, params=PARAMS)
    assert response.status_code == 200
    return response.json()["id"]


def changes(b, thread, **query):
    response = b.get(f"/v1/threads/{thread}/changes", headers=AUTH, params={**PARAMS, **query})
    assert response.status_code == 200, response.text
    result = response.json()
    assert result["read_only"] is False and result["sync_cursor"]
    return result


def legacy_only(b, thread):
    root = f"/v1/threads/{thread}"
    assert b.get(root + "/changes", headers=AUTH, params=PARAMS).status_code == 404
    assert b.post(root + "/lab-delivery", headers=AUTH, params=PARAMS).status_code == 404


def turn(b, thread, client, question):
    response = send(b, thread, client, question)
    assert response.status_code == 200, response.text
    sent = response.json()
    assert sent["run_id"] and sent["tip"]
    idle(b, thread)
    # The pending turn can clear just before its notification is committed.
    def delivered():
        with read_db(b.db_path) as db:
            return db.execute(
                "SELECT 1 FROM notifications WHERE ref_id=? "
                "AND NOT EXISTS (SELECT 1 FROM watched_runs WHERE run_id=?)",
                (sent["run_id"], sent["run_id"]),
            ).fetchone()

    assert wait_until(delivered, timeout=15)
    items = page(b, thread)["items"]
    assert items[-2]["client_id"] == client and items[-2]["text"] == question
    assert items[-1]["role"] == "agent" and items[-1]["text"] == ANSWER
    note, = [n for n in journal(b) if n.get("ref") == sent["run_id"]]
    assert (note["type"], note["c"], note["m"]) == ("reply", thread, items[-1]["id"])
    return sent


def identity(view):
    return [(item["id"], item["role"], item.get("client_id"), item["text"]) for item in view["items"]]


def old_thread(b):
    b.start(write=False)
    thread = main(b)
    legacy_only(b, thread)
    turn(b, thread, "before-switch", "Le premier dossier ?")
    history = identity(page(b, thread))
    assert len(history) == 2
    b.stop()
    assert status(b, "inactive")["dirty"] is False
    return thread, history


def test_a_new_place_can_send_its_first_turn_after_activation(place):
    b, _ = place
    assert status(b, "inactive")["generation"] == 0
    activate(b)
    b.start(write=False)
    thread = main(b)
    first = changes(b, thread)
    assert first["order"] == []
    turn(b, thread, "first-turn", "Mon dossier ?")
    assert len(changes(b, thread, since=first["sync_cursor"])["order"]) == 2
    assert identity(page(b, thread)) == identity(changes(b, thread))
    b.stop()
    # This first message alone must rule out a rollback, even without any files.
    assert status(b, "active")["dirty"]
    command(b, "rollback", refuse=True)
    assert status(b, "active")["dirty"]


def test_rollback_before_writing_keeps_the_old_conversation(place):
    b, _ = place
    thread, history = old_thread(b)
    activate(b)
    command(b, "rollback")
    status(b, "rolled_back")
    b.start(write=False)
    assert main(b) == thread
    legacy_only(b, thread)
    assert identity(page(b, thread)) == history
    b.stop()
    status(b, "rolled_back")


def test_existing_thread_sync_delivery_restart_and_refusal_after_write(place):
    b, model = place
    thread, history = old_thread(b)
    generation = activate(b)
    b.start(write=False)
    assert main(b) == thread
    # A phone on the previous protocol and another on /changes see the same rows.
    assert identity(page(b, thread)) == history
    first = changes(b, thread)
    assert identity(first) == history
    assert changes(b, thread, since=first["sync_cursor"])["items"] == []
    sent = turn(b, thread, "after-switch", "Le second dossier ?")
    before = changes(b, thread)
    assert len(before["order"]) == 4 and identity(before)[:2] == history
    reply = before["items"][-1]
    root = f"/v1/threads/{thread}"
    payload = b"synthetic attachment"
    upload = b.post(
        "/v1/files", headers=AUTH, data=PARAMS, files={"file": ("suite.txt", payload, "text/plain")}
    )
    assert upload.status_code == 200, upload.text
    params = dict(PARAMS, run=sent["run_id"], session=sent["tip"], path=upload.json()["path"])
    for _ in range(2):
        receipt = b.post(root + "/lab-delivery", headers=AUTH, params=params)
        assert receipt.status_code == 200 and receipt.json()["message_id"] == reply["id"]
    delta = changes(b, thread, since=before["sync_cursor"])
    assert delta["order"] == before["order"]
    assert [row["id"] for row in delta["items"]] == [reply["id"]]
    b.stop()
    dirty = status(b, "active")
    assert dirty["dirty"] and dirty["generation"] == generation
    command(b, "rollback", refuse=True)
    assert status(b, "active") == dirty
    b.start(write=False)
    assert main(b) == thread
    old = page(b, thread)
    assert identity(old) == identity(changes(b, thread)) == identity(before)
    file, = old["items"][-1]["attachments"]
    assert file["path"] == params["path"]
    redirect = b.get(root + "/attachments/" + file["id"], headers=AUTH, params=PARAMS)
    assert redirect.status_code == 307 and redirect.headers["location"].startswith("/v1/media?")
    download = b.get(redirect.headers["location"], headers=AUTH)
    assert download.status_code == 200 and download.content == payload
    assert sum(bool(request.get("stream")) for request in model.calls) == 2


@pytest.mark.parametrize("reason", ["home", "not-native", "coexist", "preexisting"])
def test_activation_refuses_unmanaged_or_personal_homes(place, reason):
    b, _ = place
    if reason == "home":
        b.config["cloud"] = False
    elif reason == "not-native":
        b.config["hermes"]["rust_agent"] = False
    elif reason == "coexist":
        b.config["hermes"]["coexist_hermes"] = True
    else:
        (b.config_path.parent / "existing-hermes.json").write_text('{"preexisting":true}')
    b.write_config()
    command(b, "activate", refuse=True)
    with read_db(b.db_path) as db:
        assert not db.execute("SELECT name FROM sqlite_master WHERE name='lab_migration'").fetchall()
