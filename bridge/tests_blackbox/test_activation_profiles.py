"""A new shared agent or one damaged profile cannot take a managed place offline."""

import sqlite3
import time
from contextlib import closing

import pytest

from bbkit.common import AUTH
from conftest import managed_install, profile
from test_conversation_activation import (
    AGENT, activate, changes, identity, main, old_thread, place, read_db, status, turn,
)
from test_threads_send import page, send


def managed(b, model, fakes, extra=()):
    # Keep the existing private agent and local model. Enable real agent creation
    # without a running Hermes gateway. The commands come from the test kit.
    hub = "http://127.0.0.1:1"
    home = managed_install(b, fakes, agents=extra, rust_agent=True, hub_url=hub, public_hub_url=hub)
    assert home.resolve() == b.root.resolve() / ".hermes"
    b.config["place"]["agents_max"] = 6
    for name, cfg in b.config["agents"].items():
        cfg["hermes_url"] = f"{hub}/p/{name.lower()}"
    for folder in (home, *(profile(home, name) for name in extra)):
        (folder / "config.yaml").write_text(
            f"model:\n  provider: custom\n  default: test-model\n  base_url: {model.url}\n"
            "  key_env: CUSTOM_MODEL_API_KEY\n"
        )
        (folder / ".env").write_text("CUSTOM_MODEL_API_KEY=synthetic-key\nAPI_SERVER_KEY=old-key\n")
    b.write_config()
    return home


def listed(b):
    response = b.get("/v1/agents", headers=AUTH)
    assert response.status_code == 200
    return {row["id"]: row for row in response.json()["agents"]}


def still_available(b, thread, history):
    assert listed(b)[AGENT]["conversation_changes"] is True
    assert main(b) == thread
    assert identity(page(b, thread)) == identity(changes(b, thread)) == history
    turn(b, thread, "healthy-restart", "Le dossier suivant ?")
    rows = identity(changes(b, thread))
    assert rows[:len(history)] == history and len(rows) == len(history) + 2


def test_family_and_project_created_after_activation_survive_restart(place, fakes):
    b, model = place
    managed(b, model, fakes)
    thread, history = old_thread(b)
    generation = activate(b)
    b.start(write=False)
    family = b.post("/v1/family-agent", headers=AUTH, json={"name": "Jardin", "lang": "fr"})
    assert family.status_code == 201, family.text
    project = b.post("/v1/project-agents", headers=AUTH, json={
        "name": "Escapade", "ends": time.time() + 10 * 86400, "lang": "fr",
    })
    assert project.status_code == 201, project.text
    common, trip = family.json()["id"], project.json()["agent"]
    assert len({AGENT, common, trip}) == 3
    assert {common, trip} <= listed(b).keys()
    # Creation edits bridge.toml. Never regenerate it from the old fixture.
    b.restart(write=False)
    rows = listed(b)
    assert rows[common]["family"] is True and rows[trip]["project"] is not None
    for name in (common, trip):
        assert rows[name]["conversation_changes"] is False
        response = b.get("/v1/threads/main/changes", headers=AUTH, params={"agent": name})
        assert response.status_code == 404, response.text
    still_available(b, thread, history)
    b.stop()
    assert status(b, "active")["generation"] == generation


@pytest.mark.parametrize("damage", ["wrong-owner", "missing"])
def test_an_enrolled_broken_profile_cannot_write_or_block_its_neighbour(place, fakes, damage):
    b, model = place
    sibling = "lilas"
    home = managed(b, model, fakes, (sibling,))
    thread, history = old_thread(b)
    generation = activate(b)
    db_path = home / "profiles" / sibling / "state.db"
    with read_db(db_path) as db:
        assert db.execute("SELECT agent FROM conversation_profile").fetchall() == [(sibling,)]
        assert db.execute("SELECT phase,generation FROM lab_migration").fetchall() == [("active", generation)]
    b.start(write=False)
    assert listed(b)[sibling]["conversation_changes"] is True
    b.stop()
    if damage == "wrong-owner":
        with closing(sqlite3.connect(db_path)) as db:
            with db:
                assert db.execute("UPDATE conversation_profile SET agent='other' WHERE id=1").rowcount == 1
            count = db.execute("SELECT COUNT(*) FROM messages").fetchone()
    else:
        for suffix in ("", "-wal", "-shm", "-journal"):
            path = db_path.with_name(db_path.name + suffix)
            if path.exists():
                path.rename(path.with_name("withheld-" + path.name))
        assert not db_path.exists()

    b.start(write=False)
    row = listed(b)[sibling]
    assert row["conversation_changes"] is False and row["conversation_read_only"] is True
    calls = len(model.calls)
    refused = send(b, "main", "blocked-agent", "Ce message doit être refusé.", agent=sibling)
    assert refused.status_code == 423, refused.text
    assert len(model.calls) == calls
    still_available(b, thread, history)
    b.stop()
    if damage == "wrong-owner":
        with read_db(db_path) as db:
            assert db.execute("SELECT agent FROM conversation_profile").fetchall() == [("other",)]
            assert db.execute("SELECT COUNT(*) FROM messages").fetchone() == count
    else:
        assert not db_path.exists()


@pytest.mark.parametrize("kind", ["family", "project", "private"])
def test_deleted_enrolment_does_not_follow_the_display_name(place, fakes, kind):
    b, model = place
    home = managed(b, model, fakes, ("jardin",))
    thread, history = old_thread(b)
    generation = activate(b)
    b.start(write=False)
    assert listed(b)["jardin"]["name"] == "Jardin"
    assert b.delete("/v1/agents/jardin", headers=AUTH).status_code == 204
    assert "jardin" not in listed(b)
    assert not (home / "profiles/jardin").exists()

    route, extra = {
        "family": ("family-agent", {}),
        "project": ("project-agents", {"ends": time.time() + 10 * 86400}),
        "private": ("agents", {"kind": "daily"}),
    }[kind]
    body = {"name": "Jardin", "lang": "fr", **extra}
    made = b.post("/v1/" + route, headers=AUTH, json=body)
    assert made.status_code == 201, made.text

    def replacement():
        rows = listed(b)
        assert "jardin" not in rows
        assert [key for key, row in rows.items() if row["name"] == "Jardin"] == ["jardin-2"]
        row = rows["jardin-2"]
        assert not row.get("conversation_read_only")
        assert row["conversation_changes"] is (kind == "private")
        assert row["family"] is (kind == "family")
        assert (row["project"] is not None) is (kind == "project")

    replacement()
    b.restart(write=False)
    replacement()
    if kind == "private":
        room = b.post("/v1/rooms", headers=AUTH, json={"participants": [AGENT, "jardin-2"]})
        assert room.status_code == 200, room.text
        participant = room.json()["participants"][1]
        assert participant["id"] == "jardin-2" and participant["name"] == "Jardin"
        assert "Jardin" in room.json()["title"] and "-2" not in room.json()["title"]
        # A later native birth has an immutable receipt even after another deletion.
        assert b.delete("/v1/agents/jardin-2", headers=AUTH).status_code == 204
        assert b.post("/v1/agents", headers=AUTH, json=body).status_code == 201
        b.restart(write=False)
        rows = listed(b)
        assert "jardin" not in rows and "jardin-2" not in rows
        assert rows["jardin-3"]["name"] == "Jardin" and rows["jardin-3"]["conversation_changes"] is True
        previous = b.get("/v1/threads?kind=room", headers=AUTH).json()["threads"]
        saved, = [t["room"] for t in previous if t["room"]["id"] == room.json()["id"]]
        departed = saved["participants"][1]
        assert departed["id"] == "jardin-2" and departed["name"] == "Jardin" and departed["gone"] is True
        assert b.get("/v1/agents/jardin-2/routines", headers=AUTH).status_code == 404
        assert b.get("/v1/agents/jardin-3/routines", headers=AUTH).status_code == 200
    still_available(b, thread, history)
    b.stop()
    assert status(b, "active")["generation"] == generation
