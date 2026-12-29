"""What a backup couldn't read is never passed over in silence: a move's final copy stops there, an ordinary one keeps
the rest and counts it. A healthy place, with all that nobody can read in it by design, passes."""
import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import syslog
from contextlib import closing

import pytest

from bipinstall import backup, moving, volumes
from test_backup import T, a_place

real_restic = pytest.mark.skipif(shutil.which("restic") is None, reason="no restic here")
SANDBOX = ".hermes/profiles/vie/sandboxes/docker/profile_vie-77fceca74b04"
AT = {"shared": "data/shared-files/famille/trajet.txt", "workspace": ".hermes/profiles/vie/workspace/trajet.txt",
      "sandbox-home": SANDBOX + "/home/voyage/trajet.txt", "sandbox-workspace": SANDBOX + "/workspace/v/trajet.txt"}


@pytest.fixture
def place(tmp_path, monkeypatch):
    if os.geteuid() == 0:
        pytest.skip("root reads everything")
    home, db = a_place(tmp_path)
    db.close()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setattr(volumes, "podman", lambda: None)
    (home / ".config/bipagents/setup.json").unlink()
    backup.configure(str(tmp_path / "repo"), "token-of-this-place")
    yield home
    for folder, dirs, _ in os.walk(tmp_path):   # so that pytest can remove it
        for name in dirs:
            if not os.path.islink(os.path.join(folder, name)):
                os.chmod(os.path.join(folder, name), 0o700)


@pytest.fixture
def journal(monkeypatch):
    said = []
    monkeypatch.setattr(syslog, "syslog", lambda level, text: said.append(text))
    return said


def write(path, content=b"arrivee a midi"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)
    return path


def final(home, now=T + 3600):
    with backup.one_at_a_time(home, 5) as (_, lock_fd):
        return backup._backup(home, None, lock_fd, now, complete=True)


def latest(home):
    return backup._plain_snapshot(backup.environment(backup.settings(home), home))


def close(doc, how):
    if how == "file":
        doc.chmod(0)
    else:   # `chmod -R 644`: its names are listed, nothing in it opens
        doc.parent.chmod(0 if how == "folder" else 0o644)


@real_restic
@pytest.mark.parametrize("where,how", [(where, "file") for where in AT] + [
    ("shared", "folder"), ("sandbox-home", "folder"), ("shared", "folder-644"), ("sandbox-home", "folder-644")])
def test_a_final_copy_stops_at_what_it_can_t_read_and_names_it(place, journal, where, how):
    doc = write(place / AT[where])
    before = backup.run(place, now=T)
    assert not journal
    close(doc, how)
    with pytest.raises(backup.BackupError, match="incomplete"):
        final(place)
    assert repr(str(doc.parent if how == "folder" else doc)) in journal[0] and "midi" not in journal[0]
    state = backup.read_json(place / backup.STATE)
    assert (state["last_ok"], state["snapshot"]) == (T, before["snapshot"]) and "trajet" not in json.dumps(state)
    assert latest(place) == before["snapshot"]   # what a restore takes: nothing was sent
    doc.parent.chmod(0o700)
    doc.chmod(0o600)
    assert final(place)["unread"] == 0


@real_restic
@pytest.mark.parametrize("how", ["gone", "closed"])
def test_a_final_copy_stops_when_a_file_goes_under_restic(place, journal, monkeypatch, how):
    """restic 0.18 ends with 0 for a listed file it no longer finds. The place then goes on: its next look backs it up,
    though nothing changed there."""
    doc = write(place / AT["shared"])
    real, away = backup.restic, doc.with_name("ailleurs")
    backup.check(place, now=T)
    assert not backup.check(place, now=T + 300)["backup"]

    def restic(args, *a, **k):
        if args[0] != "backup":
            return real(args, *a, **k)
        doc.rename(away) if how == "gone" else doc.chmod(0)
        try:
            return real(args, *a, **k)
        finally:
            away.rename(doc) if how == "gone" else doc.chmod(0o644)

    monkeypatch.setattr(backup, "restic", restic)
    with pytest.raises(backup.BackupError, match="incomplete"):
        final(place)
    assert how == "gone" or repr(str(doc)) in journal[0]
    assert backup.read_json(place / backup.STATE)["last_ok"] == T
    monkeypatch.setattr(backup, "restic", real)
    assert backup.check(place, now=T + 3600 + backup.RETRY)["backup"]


@real_restic
@pytest.mark.parametrize("how", ["file", "folder", "under-restic"])
def test_an_ordinary_copy_keeps_the_rest_counts_and_tries_once_more(place, journal, monkeypatch, how):
    doc, other = write(place / AT["workspace"]), write(place / "data/autre.txt")
    real = backup.restic
    doc.chmod(0o600)
    if how == "under-restic":
        def restic(args, *a, **k):
            doc.chmod(0 if args[0] == "backup" else 0o600)
            try:
                return real(args, *a, **k)
            finally:
                doc.chmod(0o600)
        monkeypatch.setattr(backup, "restic", restic)
    else:
        close(doc, how)
    done = backup.check(place, now=T)
    assert done["backup"] and done["last_ok"] == T and "last_error" not in done
    assert done["unread"] == 1 and len(journal) == 1 and str(doc.parent if how == "folder" else doc) in journal[0]
    env = backup.environment(backup.settings(place), place)
    listed = subprocess.run(["restic", "ls", "latest"], env=env, capture_output=True, text=True, check=True).stdout.splitlines()
    assert str(other) in listed and str(doc) not in listed
    assert backup.check(place, now=T + 300)["backup"]          # one more try
    assert not backup.check(place, now=T + 600)["backup"]      # then the day's, as before
    assert "current_at" not in backup.read_json(place / backup.CHECK)   # not all of it is in the last backup
    monkeypatch.setattr(backup, "restic", real)
    doc.parent.chmod(0o700)
    doc.chmod(0o600)
    if how == "under-restic":
        write(doc, b"autre")
    assert backup.check(place, now=T + 1200)["unread"] == 0    # readable again: at once, nothing else changed
    backup.check(place, now=T + 1500)
    assert backup.read_json(place / backup.CHECK)["current_at"] == T + 1500


@real_restic
@pytest.mark.parametrize("folder,mode", [(".hermes/profiles/vie/sandboxes", 0), (".hermes/profiles/vie", 0o644)])
def test_a_closed_folder_never_stops_the_whole_backup(place, folder, mode):
    write(place / AT["sandbox-home"])
    write(place / ".hermes/profiles/vie/vault/x")
    (place / folder).chmod(mode)
    done = backup.run(place, now=T)
    assert done["snapshot"] and done["unread"]


@real_restic
def test_a_file_gone_during_an_ordinary_copy_is_no_defect(place, journal, monkeypatch):
    doc = write(place / AT["workspace"])
    real = backup.restic

    def restic(args, *a, **k):
        if args[0] == "backup":
            doc.unlink()
        return real(args, *a, **k)

    monkeypatch.setattr(backup, "restic", restic)
    assert backup.run(place, now=T)["unread"] == 0 and not journal


def test_a_volume_podman_can_t_export_is_said_not_one_that_doesn_t_exist(place, tmp_path, monkeypatch):
    names = ["bipagents-vie-notes", "bipagents-vie-partie"]
    listed = [{"kind": "work", "name": name} for name in names]
    write(place / "data/sandbox.json", json.dumps({"adopted": {"vie": {"volumes": listed}}}).encode())
    monkeypatch.setattr(volumes, "podman", lambda: "podman")
    monkeypatch.setattr(volumes, "export_all", lambda *a: [])
    monkeypatch.setattr(volumes, "_run", lambda args: subprocess.CompletedProcess(args, names.index(args[-1])))
    inv, lost = moving.read_inventory(place / ".config/bipagents/bridge.toml", place), {}
    list(backup.files(inv, tmp_path / "stage", {}, lost=lost))
    assert lost == {"podman volume bipagents-vie-notes": False}


@real_restic
@pytest.mark.parametrize("protected", [False, True])
def test_a_healthy_place_passes_with_all_that_is_unreadable_by_design(place, journal, monkeypatch, tmp_path, protected):
    home, hub, data = place, place / ".hermes", place / "data"
    profile = hub / "profiles/vie"
    kept = [write(home / rel) for rel in AT.values()]
    kept += [write(data / name) for name in ("vide.txt", ".state.json.tmp", "a\nb.txt", "été ?#%41.txt")]
    if sys.platform == "linux":   # APFS refuses such a name
        kept.append(write(data / os.fsdecode(b"latin-\xe9.txt")))
    (data / "vide.txt").write_bytes(b"")
    for path in (kept[0], kept[2]):   # shared, and in a sandbox's /root
        path.with_name("double.txt").hardlink_to(path)
        kept.append(path.with_name("double.txt"))
    kept.append(write(profile / "workspace/depot/.git/objects/ab/cd"))
    kept[-1].chmod(0o444)
    # never carried, closed or not: caches, logs, the other sandboxes, a killed browser's locks
    for rel in (".hermes/logs/agent.log", ".hermes/cache/x", SANDBOX + "/home/.cache/uv/x", SANDBOX + "/home/.ssh/id",
                ".hermes/profiles/vie/sandboxes/docker/profile_parti/home/x", "data/bridge/abc/bipbridge",
                "data/browsers/vie/profile/Default/Cache/x"):
        write(home / rel).parent.chmod(0)
    # outside its folders: the disk's own lost+found (root's), podman's layers (the containers' other users')
    for rel in ("lost+found", ".local/share/containers/storage/overlay"):
        (home / rel).mkdir(parents=True)
        (home / rel).chmod(0)
    (data / "browsers/vie/profile/SingletonLock").symlink_to("desktop-42")
    (data / "casse").symlink_to("nulle-part")
    (data / "vers-dossier").symlink_to(home / "lost+found", target_is_directory=True)
    (hub / "shared").symlink_to("/nowhere")
    os.mkfifo(data / "tube", 0)
    monkeypatch.chdir(data)   # a socket's path is short
    listening = socket.socket(socket.AF_UNIX)
    listening.bind("prise")
    os.chmod("prise", 0)
    if protected:   # its folders moved into the encrypted space's open one, links left at their places
        opened = tmp_path / "open"
        opened.mkdir()
        for name in (".hermes", ".config/bipagents"):
            shutil.move(home / name, opened / name.replace("/", "-"))
            (home / name).symlink_to(opened / name.replace("/", "-"))
    with closing(listening), closing(sqlite3.connect(hub / "state.db")) as live:   # its journals beside it
        live.execute("INSERT INTO messages VALUES ('fin')")
        live.commit()
        saved = final(home)
    assert saved["snapshot"] and saved["unread"] == 0 and "last_error" not in saved and not journal
    env = backup.environment(backup.settings(home), home)
    out = tmp_path / "back"
    subprocess.run(["restic", "restore", saved["snapshot"], "--target", str(out)], env=env, check=True, capture_output=True)
    assert os.readlink(out / str(data / "vers-dossier").lstrip("/")) == str(home / "lost+found")
    for path in kept:
        assert (out / str(path).lstrip("/")).read_bytes() == path.read_bytes(), path
