"""Private native lab only. Repeat reads with no notification, then compare with a cold process."""
import json
import sqlite3
from contextlib import closing
from pathlib import Path
from types import SimpleNamespace

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, get, journal, pilot, send, uploaded


@pytest.fixture
def model():
    fake = MockOpenAI(lambda _: {"content": ANSWER}).start()
    try:
        yield fake
    finally:
        fake.stop()


def account(bridges, model, name):
    bridge = pilot(SimpleNamespace(new=lambda **kw: bridges.new(name=name, **kw)), model)
    bridge.stop()
    bridge.config["agents"]["Vie"].update(
        upload_dir_host=str(bridge.root / "uploads" / "vie"),
        upload_dir_container="/home/hermes/.hermes/profiles/vie/uploads",
    )
    bridge.start()
    thread = get(bridge, "/v1/threads/main")["id"]
    root = "/v1/threads/" + thread
    assert send(bridge, thread, "initial-same-key", name, agent=AGENT).status_code == 200
    assert wait_until(lambda: get(bridge, root + "/timeline")["pending"]["run"] is None)
    assert wait_until(lambda: len(journal(bridge)) == 1)
    profile = Path(bridge.config["hermes"]["home"]) / "profiles" / AGENT / "state.db"
    return bridge, root, profile


def test_external_edits_and_slide_at_81(bridges, model):
    b, root, profile = account(bridges, model, "one")
    path = root + "/changes"
    with closing(sqlite3.connect(profile)) as db, db:
        sid, t = db.execute("SELECT session_id,MAX(timestamp) FROM messages").fetchone()
        assert db.execute("SELECT count(*) FROM messages").fetchone()[0] == 2

        def append(n):
            db.execute("INSERT INTO messages(id,display_order,session_id,role,content,timestamp,message_uid)"
                       " VALUES(?,?,?,?,?,?,?)", (n, n, sid, "assistant" if n % 2 == 0 else "user",
                                                   f"Message {n}", t + n / 1000, f"msg_{n:032x}"))
            db.execute("UPDATE sessions SET message_count=? WHERE id=?", (n, sid))
        for n in range(3, 81):
            append(n)
        db.commit()
        first = get(b, path)
        assert len(first["order"]) == 80 and get(b, path) == first
        append(81)
        db.commit()
        delta = get(b, path, since=first["sync_cursor"], compact=1)
        assert delta["removed"] == first["order"][:1] and delta["deleted"] == [] and not delta["reset"]
        assert [i["text"] for i in delta["items"]] == ["Message 81"]
        assert delta["order"] == first["order"][1:] + [delta["items"][0]["id"]]
        assert get(b, path, since=first["sync_cursor"]) == delta
        old_id = first["order"][0]
        assert get(b, root + "/timeline", around=old_id)["items"][0]["id"] == old_id
        db.execute("UPDATE messages SET content='edited out of band' WHERE id=80")
        db.commit()
        new = get(b, path, since=delta["sync_cursor"], compact=1)
        assert [i["text"] for i in new["items"]] == ["edited out of band"]
        assert new["order"] == delta["order"] and not new["removed"] and not new["deleted"]
        assert new["version"] > delta["version"] and get(b, path, since=delta["sync_cursor"]) == new
        db.execute("UPDATE messages SET content='older edit' WHERE id=1")
        db.commit()
    latest = get(b, path, since=new["sync_cursor"], compact=1)
    assert latest["history_cursor"] != new["history_cursor"] and not latest["items"]
    assert latest["order"] == new["order"] and not latest.get("unchanged")
    older = get(b, root + "/timeline", around=old_id)
    assert older["items"][0]["text"] == "older edit"
    full = get(b, path)
    assert full["items"] == first["items"][1:-1] + new["items"] + delta["items"]
    b.restart()
    assert get(b, path) == full
    assert get(b, root + "/timeline", around=old_id) == older
    assert get(b, path, since=delta["sync_cursor"])["items"] == new["items"]


def test_cursor_does_not_authorize_another_account_or_survive_expiry(bridges, model):
    a, left, _ = account(bridges, model, "left")
    b, right, _ = account(bridges, model, "right")
    first = get(a, left + "/changes")
    second = get(b, right + "/changes")
    for bridge, own, other, current, foreign in ((a, left, right, first, second), (b, right, left, second, first)):
        path = own + "/changes"
        cursor = current["sync_cursor"]
        assert current["items"][0]["text"] != foreign["items"][0]["text"]
        assert get(bridge, path, since=foreign["sync_cursor"], compact=1) == current
        params = dict(agent=AGENT, since=cursor, compact=1)
        assert bridge.get(path, params=params).status_code in (401, 403, 404)
        assert bridge.get(other + "/changes", params=params, headers=AUTH).status_code == 404
        assert get(bridge, path, **params)["unchanged"]
        with closing(bridge.db()) as db, db:
            assert db.execute("DELETE FROM lab_windows WHERE sync_cursor=?", (cursor,)).rowcount == 1
        expired = get(bridge, path, **params)
        assert expired["reset"] and expired["items"] == current["items"] and expired["sync_cursor"] != cursor
        assert not expired.get("unchanged")


def test_late_file_changed_and_detached_while_hot(bridges, model):
    b, root, _ = account(bridges, model, "files")
    path = root + "/changes"
    first = get(b, path)
    target = first["order"][-1]
    thread = first["thread"]["id"]
    assert not get(b, root + "/timeline", around=target)["items"][-1].get("attachments")
    doc = uploaded(b, "train.txt", b"platform 1")
    with closing(b.db()) as db, db:
        owner, = db.execute("SELECT agent FROM threads WHERE id=?", (thread,)).fetchone()
        db.execute("INSERT INTO thread_files VALUES(?,?,?,?,?)",
                   (owner, target, thread, json.dumps([doc]), "2026-12-12T10:00:00Z"))
    added = get(b, path, since=first["sync_cursor"], compact=1)
    row, = added["items"]
    assert row["id"] == target
    att, = row["attachments"]
    assert att["size"] == len(b"platform 1")
    url = root + "/attachments/" + att["id"]
    params = {"agent": AGENT}
    assert b.get(url, params=params).status_code in (401, 403, 404)
    file = b.root / "uploads" / "vie" / Path(doc["path"]).relative_to("/home/hermes/.hermes/profiles/vie/uploads")
    assert file.read_bytes() == b"platform 1"
    file.write_bytes(b"platform 123")
    changed = get(b, path, since=added["sync_cursor"], compact=1)
    updated, = changed["items"]
    assert updated["attachments"][0]["size"] == len(b"platform 123")
    # The first download keeps a copy. Later edits must not change its bytes or its advertised size.
    assert b.get(url, params=params, headers=AUTH, follow_redirects=True).content == b"platform 123"
    file.write_bytes(b"platform 4")
    assert get(b, path, since=changed["sync_cursor"], compact=1)["unchanged"]
    b.restart()
    assert get(b, path)["items"][-1]["attachments"][0]["size"] == len(b"platform 123")
    assert b.get(url, params=params, headers=AUTH, follow_redirects=True).content == b"platform 123"
    with closing(b.db()) as db, db:
        assert db.execute("DELETE FROM thread_files WHERE message_id=?", (target,)).rowcount == 1
    assert b.get(url, params=params, headers=AUTH).status_code == 404
    detached = get(b, path, since=changed["sync_cursor"], compact=1)
    assert detached["items"] == first["items"][-1:] and not detached["deleted"]
    assert get(b, path, since=changed["sync_cursor"]) == detached
    full = get(b, path)
    b.restart()
    assert get(b, path) == full
    assert b.get(url, params=params, headers=AUTH).status_code == 404
