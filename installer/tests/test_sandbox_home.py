"""Private persistent files created by Hermes 1.2.1 and the managed Rust terminal."""
import io
import sqlite3
import tarfile
from contextlib import closing
from pathlib import Path

import pytest

from bipinstall import backup, moving, volumes


def write(path: Path, content: bytes = b"private"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)
    return path


@pytest.fixture
def place(tmp_path, monkeypatch):
    home = tmp_path / "place"
    config = write(home / ".config/bipagents/bridge.toml", b"[agents.vie]\n")
    monkeypatch.setattr(volumes, "export_all", lambda *args: [])
    monkeypatch.setattr(volumes, "podman", lambda: None)
    return moving.read_inventory(config, home)


@pytest.mark.parametrize("profile,key", [
    ("profiles/vie", "profile_vie-77fceca74b04"), ("profiles/vie", "profile_vie"),
    ("", "profile_default-77fceca74b04")])
def test_database_in_wal_documents_and_current_workspace_survive(place, tmp_path, profile, key):
    hub = place.hermes_home
    base = hub / profile
    task = base / "sandboxes/docker" / key
    old = task / "home"
    doc = write(old / "trip/report.pdf", b"%PDF-1.6")
    settings_like = write(old / "trip/script.sh", b"127.0.0.1:8643")
    old_work = write(task / "workspace/data.txt", b"old")
    new_work = write(base / "workspace/data.txt", b"new")
    db = old / "db.sqlite"
    stage = tmp_path / "stage"
    stage.mkdir()
    with closing(sqlite3.connect(db)) as writer:
        writer.execute("PRAGMA journal_mode=WAL")
        writer.execute("PRAGMA wal_autocheckpoint=0")
        writer.execute("CREATE TABLE t(x)")
        writer.execute("INSERT INTO t VALUES (1)")
        writer.commit()
        assert Path(str(db) + "-wal").stat().st_size
        sqlite_paths = {}
        paths = set(backup.files(place, stage, {}, sqlite_paths=sqlite_paths))
        assert {doc, settings_like, old_work, new_work} <= paths
        staged = backup.sqlite_path(db, stage)
        assert staged in paths and db not in paths
        assert sqlite_paths == {staged.name: str(db)}
        info = {"roots": {"hermes": str(hub)}, "sqlite_paths": sqlite_paths}
        assert list(backup._database_copies(stage / "sqlite", info)) == [(staged, str(db))]
        assert not any(str(p).endswith(("-wal", "-shm")) for p in paths)
        with closing(sqlite3.connect(staged)) as saved:
            assert saved.execute("SELECT x FROM t").fetchall() == [(1,)]
        data = io.BytesIO()
        with tarfile.open(fileobj=data, mode="w") as archive:
            moving.add_tree(archive, place, "hub", hub, moving.Tally(), stage)
    data.seek(0)
    with tarfile.open(fileobj=data) as archive:
        for path in (doc, settings_like, old_work, new_work):
            assert archive.extractfile("hub/" + str(path.relative_to(hub))).read() == path.read_bytes()
        restored = write(tmp_path / "copy.db", archive.extractfile("hub/" + str(db.relative_to(hub))).read())
        with closing(sqlite3.connect(restored)) as saved:
            assert saved.execute("SELECT x FROM t").fetchall() == [(1,)]
    assert not {settings_like, old_work, new_work}.intersection(moving.settings_files([hub]))


def test_foreign_tasks_links_probes_and_runtime_files_stay_out_of_both_walks(place, tmp_path):
    base = place.hermes_home / "profiles/vie/sandboxes"
    root = base / "docker/profile_vie/home"
    doc = write(root / "trip.pdf")
    secret = write(tmp_path / "outside/key")
    (root / "link").symlink_to(secret)
    (root / "linkdir").symlink_to(secret.parent, target_is_directory=True)
    (root / "alias").hardlink_to(secret)
    for name in ("docker/prompt-backend-probe/home/file", "docker/profile_bip/home/no",
                 "docker/profile_vie/status", "docker/profile_vie/home/.hermes/auth.json",
                 "docker/profile_vie/home/.cache/cache", "docker/profile_vie/home/.ssh/id", "other/log"):
        write(base / name)
    lost = {}
    assert set(backup._walk(place, place.hermes_home, lost)) == {doc}
    assert lost == {str(root / "alias"): False}   # said, never copied
    assert {Path(p) for p, _, _ in backup.stat_walk(place, place.hermes_home)} == {doc}
    assert place.skipped(root / "link")
    assert place.skipped(root / "alias")
    assert place.skipped(root / "linkdir")


def test_a_hard_linked_file_goes_when_all_its_names_are_in_the_sandbox(place):
    """`ln`, a local `git clone`; uv links an environment's files to its cache, which stays out."""
    root = place.hermes_home / "profiles/vie/sandboxes/docker/profile_vie/home"
    doc, module = write(root / "photo.jpg"), write(root / "projet/.venv/lib/module.py")
    (root / "double.jpg").hardlink_to(doc)
    (root / ".cache/uv").mkdir(parents=True)
    (root / ".cache/uv/module.py").hardlink_to(module)
    lost = {}
    assert set(backup._walk(place, place.hermes_home, lost)) == {doc, root / "double.jpg", module} and not lost
    assert {Path(p) for p, _, _ in backup.stat_walk(place, place.hermes_home)} == {doc, root / "double.jpg", module}


def test_no_profile_link_and_no_spare(place, tmp_path):
    base = place.hermes_home / "profiles/vie"
    task = base / "sandboxes/docker/profile_vie"
    task.mkdir(parents=True)
    write(tmp_path / "elsewhere/file")
    (task / "home").symlink_to(tmp_path / "elsewhere", target_is_directory=True)
    write(place.hermes_home / "profiles/reserve/sandboxes/docker/profile_reserve/home/file")
    write(place.config.parent / "spare-agents.json", b'[{"id":"reserve"}]')
    assert not list(backup._walk(place, place.hermes_home))


def test_export_cannot_dereference_sandbox_links_to_a_vault(place, tmp_path, monkeypatch):
    runtime = tmp_path / "run"
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(runtime))
    secret = write(runtime / "bipagents/hermes-vault-test/secret")
    root = place.hermes_home / "profiles/vie/sandboxes/docker/profile_vie/home"
    write(root / "regular")
    (root / "vault").symlink_to(secret.parent, target_is_directory=True)
    (place.hermes_home / "sandboxes").symlink_to(secret.parent, target_is_directory=True)
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w") as archive:
        moving.add_tree(archive, place, "hub", place.hermes_home, moving.Tally(), tmp_path, from_memory=True)
    data.seek(0)
    with tarfile.open(fileobj=data) as archive:
        assert [f.name for f in archive if not f.isdir()] == ["hub/profiles/vie/sandboxes/docker/profile_vie/home/regular"]
