"""Only outage recovery suspends the family agents' memberships."""
import json
import re

import pytest

from bipinstall import backup
from test_restore_family_pool_documents import Snapshot, make_home, T
from test_space_roots import layout, restore_from


def check_state(path):
    state = json.loads(path.read_text())
    assert state["members"] == {"famille": [], "budget": [], "alone": []}
    reviews = state["members_review"]
    assert set(reviews) == {"famille", "budget"}
    assert set(state["members_version"]) == {"alone"}
    assert re.fullmatch("[0-9a-f]{32}", state["members_version"]["alone"])
    assert len(set(reviews.values())) == 2
    assert all(re.fullmatch("[0-9a-f]{32}", value) for value in reviews.values())
    assert state["common"] == {"famille": 10, "budget": 42}
    assert path.stat().st_mode & 0o777 == 0o600
    return reviews


def sample(data):
    state = {"agent": "famille", "agents": ["famille", "budget", "alone"],
             "members": {"budget": ["guest"], "alone": []}, "common": {"famille": 10, "budget": 42}}
    (data / "family-agent.json").write_text(json.dumps(state))
    (data / "family-notebook.json").write_text('{"pages":["demo"]}')
    return state


def test_private_before_the_first_copy_and_after_settle(tmp_path, monkeypatch):
    monkeypatch.setattr(backup, "restic", Snapshot(tmp_path / "snapshot"))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    old = make_home(tmp_path, "old", 8673, 445, "203.0.113.5", 9620)
    original = sample(old / "data")
    monkeypatch.setenv("HOME", str(old))
    key = backup.configure(str(tmp_path / "repo"), "synthetic-old-seat-token")["password"]
    backup.run(old, now=T)
    new = make_home(tmp_path, "new", 8643, 443, "198.51.100.7", 9600)
    (new / ".config" / "bipagents" / "setup.json").write_text('{"pair": "demo"}')
    monkeypatch.setenv("HOME", str(new))
    backup.configure(str(tmp_path / "repo"), "synthetic-new-seat-token")
    fetched = backup.fetch(new, key)
    seen = []
    copy = backup._copy

    def observe(src, dst, *args, **kwargs):
        if dst == new / "data/family-agent.json":
            seen.append(check_state(src))
        return copy(src, dst, *args, **kwargs)

    monkeypatch.setattr(backup, "_copy", observe)
    backup.put_back(fetched, new, tmp_path / "checkout", "198.51.100.7")
    assert seen == [check_state(new / "data/family-agent.json")]
    assert (new / "data/family-notebook.json").read_bytes() == (old / "data/family-notebook.json").read_bytes()
    assert json.loads((old / "data/family-agent.json").read_text()) == original


def test_the_encrypted_layout_uses_the_same_private_restore(tmp_path, monkeypatch):
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    base = tmp_path / "target"
    monkeypatch.setenv("HOME", str(base))
    target = layout(base, None)
    source = layout(tmp_path / "source", None)
    original = sample(source.data_dir)
    restore_from(source, base)
    check_state(target.data_dir / "family-agent.json")
    assert json.loads((source.data_dir / "family-agent.json").read_text()) == original


def test_legacy_and_repeated_restores_never_reuse_the_confirmation(tmp_path):
    path = tmp_path / "family-agent.json"
    path.write_text('{"agent":"famille"}')
    backup._private_family_restore(tmp_path, tmp_path)
    one = json.loads(path.read_text())
    assert one["members"] == {"famille": []}
    backup._private_family_restore(tmp_path, tmp_path)
    two = json.loads(path.read_text())
    assert one["members_review"]["famille"] != two["members_review"]["famille"]


def test_no_owned_agent_is_untouched(tmp_path):
    path = tmp_path / "family-agent.json"
    backup._private_family_restore(tmp_path, tmp_path)
    assert not path.exists()
    path.write_text('{"checked":1.0}')
    backup._private_family_restore(tmp_path, tmp_path)
    assert path.read_text() == '{"checked":1.0}'


@pytest.mark.parametrize("bad", ['{', '[]', '{"agent":9}', '{"agents":"a"}', '{"agent":"a","members":1}'])
def test_unreadable_membership_aborts_before_release(tmp_path, bad):
    path = tmp_path / "family-agent.json"
    path.write_text(bad)
    with pytest.raises(backup.BackupError):
        backup._private_family_restore(tmp_path, tmp_path)
    assert path.read_text() == bad


def test_restore_never_follows_a_membership_link(tmp_path):
    outside = tmp_path / "outside"
    outside.write_text('{"agent":"a"}')
    (tmp_path / "family-agent.json").symlink_to(outside)
    with pytest.raises(backup.BackupError):
        backup._private_family_restore(tmp_path, tmp_path)
    assert outside.read_text() == '{"agent":"a"}'


def test_planned_move_keeps_the_stopped_sources_members(tmp_path, monkeypatch):
    # placemove.finish enters settle directly, without restoring a snapshot.
    import shutil
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    old = make_home(tmp_path, "old", 8673, 445, "203.0.113.5", 9620)
    original = sample(old / "data")
    new = make_home(tmp_path, "new", 8643, 443, "198.51.100.7", 9600)
    monkeypatch.setenv("HOME", str(new))
    fresh = backup.fresh_state(new)
    roots = {"config": str(old / backup.CONFIG_DIR), "data": str(old / "data"), "hermes": str(old / ".hermes")}
    info = {"roots": roots, "source": {"home": str(old), "repo": str(old / "repo")},
            "ports": {"hub": 8672, "bridge": 8673}}
    for folder in (backup.CONFIG_DIR, "data", ".hermes"):
        shutil.copytree(old / folder, new / folder, dirs_exist_ok=True)
    backup.settle(info, new, tmp_path / "checkout", "198.51.100.7", fresh)
    assert json.loads((new / "data/family-agent.json").read_text()) == original
    assert (new / ".hermes/.env").read_text() == "API_SERVER_PORT=8642\n"


@pytest.mark.parametrize("folder", ["data/nested", "outbox"])
def test_plain_restore_uses_the_folder_of_the_bridge_database(tmp_path, monkeypatch, folder):
    monkeypatch.setattr(backup, "restic", Snapshot(tmp_path / "snapshot"))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    old = make_home(tmp_path, "old", 8673, 445, "203.0.113.5", 9620)
    config = old / backup.CONFIG_DIR / "bridge.toml"
    config.write_text(config.read_text() + f'\n[outbox]\ndb_path = "{old / folder}/bridge.db"\n')
    (old / folder).mkdir()
    original = sample(old / folder)
    decoy = old / "data/family-agent.json"
    decoy.write_text("not the bridge registry")
    monkeypatch.setenv("HOME", str(old))
    key = backup.configure(str(tmp_path / "repo"), "synthetic-old-seat-token")["password"]
    backup.run(old, now=T)
    new = make_home(tmp_path, "new", 8643, 443, "198.51.100.7", 9600)
    (new / backup.CONFIG_DIR / "setup.json").write_text('{"pair": "demo"}')
    monkeypatch.setenv("HOME", str(new))
    backup.configure(str(tmp_path / "repo"), "synthetic-new-seat-token")
    backup.put_back(backup.fetch(new, key), new, tmp_path / "checkout", "198.51.100.7")
    check_state(new / folder / "family-agent.json")
    assert str(new / folder / "bridge.db") in (new / backup.CONFIG_DIR / "bridge.toml").read_text()
    assert (new / "data/family-agent.json").read_bytes() == decoy.read_bytes()
    assert json.loads((old / folder / "family-agent.json").read_text()) == original


def test_empty_legacy_first_agent_does_not_hide_a_second_agent(tmp_path):
    path = tmp_path / "family-agent.json"
    path.write_text('{"agent":"","agents":["","budget"]}')
    backup._private_family_restore(tmp_path, tmp_path)
    state = json.loads(path.read_text())
    assert state["members"] == {"budget": []}
    assert set(state["members_review"]) == {"budget"}
    path.write_text('{"agent":""}')
    backup._private_family_restore(tmp_path, tmp_path)
    assert path.read_text() == '{"agent":""}'


def test_restored_authors_stay_private_across_two_recoveries(tmp_path):
    import hashlib
    sample(tmp_path)
    index = tmp_path / "shared-files.json"
    notebook = tmp_path / "family-notebook.json"
    links = tmp_path / "households.json"
    links.write_text(json.dumps({"households": {"guest": {"key_in": "original"}}}))
    guest = {"sent": True, "household": "guest"}
    mine = {"sent": True, "household": ""}
    pool = {"mine": mine, "guest": guest, "unknown": {"sent": True}, "draft": {"sent": False, "household": "guest"}}
    index.write_text(json.dumps({"agents": {"famille": pool, "project": {"file": guest}}}))
    searches = [{"q": "owner", "by_household": "~self"}, {"q": "guest", "by_household": "guest"}, {"q": "legacy"}]
    notebook.write_text(json.dumps({"kept": searches, "pages": ["demo"]}))
    for _ in range(2):
        backup._private_family_restore(tmp_path, tmp_path)
        restored = json.loads(index.read_text())["agents"]
        seal = hashlib.sha256(b"original").hexdigest()
        assert restored["famille"]["guest"] == dict(guest, restored_author=seal)
        assert restored["famille"]["mine"] == mine
        assert restored["famille"]["draft"] == pool["draft"]
        assert restored["famille"]["unknown"]["restored_author"] == ""
        assert restored["project"] == {"file": guest}
        assert json.loads(notebook.read_text()) == {
            "pages": ["demo"], "kept": searches[:1],
            "kept_private": [dict(searches[1], restored_author=seal), dict(searches[2], restored_author="")]}
        assert all(p.stat().st_mode & 0o777 == 0o600 for p in (index, notebook))
        links.write_text(json.dumps({"households": {"guest": {"key_in": "new"}}}))


@pytest.mark.parametrize("filename", ["households.json", "family-notebook.json", "shared-files.json"])
def test_restored_authors_refuse_indirect_metadata(tmp_path, filename):
    sample(tmp_path)
    original = tmp_path / "external"
    original.write_text("{}")
    path = tmp_path / filename
    path.unlink(missing_ok=True)
    path.symlink_to(original)
    with pytest.raises(backup.BackupError):
        backup._private_family_restore(tmp_path, tmp_path)
    assert original.read_text() == "{}"


@pytest.mark.parametrize("registry", [None, '{"checked":1.0}', '{"agents":[],"members":{}}'])
def test_private_search_survives_the_last_family_agent(tmp_path, registry):
    import hashlib
    path = tmp_path / "family-agent.json"
    if registry is not None:
        path.write_text(registry)
    (tmp_path / "households.json").write_text(json.dumps({"households": {"guest": {"key_in": "original"}}}))
    book = tmp_path / "family-notebook.json"
    mine = {"by_household": "~self", "q": "owner"}
    guest = {"by_household": "guest", "q": "guest"}
    book.write_text(json.dumps({"kept": [mine, guest], "pages": ["demo"]}))
    for _ in range(2):
        backup._private_family_restore(tmp_path, tmp_path)
        assert not path.exists() if registry is None else path.read_text() == registry
        assert json.loads(book.read_text()) == {
            "kept": [mine], "pages": ["demo"],
            "kept_private": [dict(guest, restored_author=hashlib.sha256(b"original").hexdigest())]}
        (tmp_path / "households.json").write_text("{}")


def test_family_notebook_is_content_not_a_setting(tmp_path):
    from bipinstall import moving
    book = tmp_path / "family-notebook.json"
    settings = tmp_path / "sandbox.json"
    for path in (book, settings):
        path.write_text('{"q":"/home/previous/project"}')
    assert list(moving.settings_files([tmp_path])) == [settings]
    assert list(moving.settings_files([book, settings])) == [settings]


def test_a_private_agent_never_reuses_a_pre_restore_edit_version(tmp_path):
    path = tmp_path / "family-agent.json"
    old = "a0" * 16
    path.write_text(json.dumps({"agent": "famille", "members": {"famille": []}, "members_version": {"famille": old}}))
    for _ in range(2):
        backup._private_family_restore(tmp_path, tmp_path)
        data = json.loads(path.read_text())
        assert data["members"] == {"famille": []} and "members_review" not in data
        assert data["members_version"]["famille"] != old
        old = data["members_version"]["famille"]
