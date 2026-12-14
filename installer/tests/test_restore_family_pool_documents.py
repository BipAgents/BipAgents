"""A document sent to the family's agent comes back as it was sent: a restore or a move adjusts the settings to the
new place (this account's path, its local ports), never a person's file.

The pool of a shared agent (bridge-rs/src/shared_files.rs): `<data>/shared-files/<agent>/<id12>-<name>`, a scan's
text beside it as `<id12>.txt`, listed in `<data>/shared-files.json`. Before 14/12 moving.py `settings_files` took
every .txt, .json, .yaml, .sh… of that folder for a setting, and its three callers wrote it again when it held the
other account's path or `127.0.0.1:<its port>`: backup.py `settle` (a restore after an outage, and a planned move
through placemove.py `finish`), moving.py `unpack` (an import) and to_place.py (an import onto a place).

Synthetic only: made-up places, a made-up household, made-up words; no bridge, no restic, no podman, no service.
Restic is the only stand-in (`Snapshot`, as test_restore.py's `FakeRestic`). Nothing here is about who may read the
pool: only about the bytes of its files.
"""
import json
import os
import shutil
import subprocess
from pathlib import Path

from bipinstall import backup, moving

T = 1_790_000_000.0
HELD = Path("shared-held/famille__demo/eeeeeeeeeeee-note.txt")
POOL_LIST = "bbbbbbbbbbbb-liste.txt"
POOL_CARD = "cccccccccccc-fiche.json"
POOL_SCAN_TEXT = "dddddddddddd.txt"
SHARE_VOLUME = ".local/share/containers/storage/volumes/bipagents-share-wellness/_data"


class Snapshot:
    """Just enough restic: a backup is a copy of the listed files at their full paths; a restore gives it back the
    way restic does (under the target, at their full paths)."""

    def __init__(self, store):
        self.store = store

    def __call__(self, args, env, timeout=3600):
        done = lambda code=0, out="": subprocess.CompletedProcess(args, code, out, "")   # noqa: E731
        if args[0] == "backup":
            listing = Path(args[args.index("--files-from-raw") + 1]).read_bytes().split(b"\0")
            shutil.rmtree(self.store, ignore_errors=True)
            for raw in filter(None, listing):
                path = Path(os.fsdecode(raw))
                copy = self.store / str(path).lstrip("/")
                copy.parent.mkdir(parents=True, exist_ok=True)
                if path.is_symlink():
                    os.symlink(os.readlink(path), copy)
                else:
                    shutil.copy2(path, copy)
            return done(out=json.dumps({"message_type": "summary", "snapshot_id": "s1", "total_files_processed":
                                        len(listing), "total_bytes_processed": 1, "data_added": 1}))
        if args[0] == "restore":
            shutil.copytree(self.store, Path(args[args.index("--target") + 1]), symlinks=True, dirs_exist_ok=True)
        return done()


def toml(home, port, door, address, browser_first):
    return (f'bridge_key = "synthetic-bridge-key"\nhost = "127.0.0.1"\nport = {port}\ndata_dir = "{home / "data"}"\n'
            f'cloud = true\npublic_url = "https://{address}' + ("" if door == 443 else f":{door}") + '"\n\n'
            f'[hermes]\nbin = "{home}/.local/bin/hermes"\nhome = "{home / ".hermes"}"\n'
            f'hub_url = "http://127.0.0.1:{port - 1}"\n\n[browser]\nenabled = true\nfirst_port = {browser_first}\n'
            f'ports = 10\n\n[media.roots]\n"{home}/.hermes/media" = "{home}/.hermes/media"\n\n'
            f'[lan]\nenabled = true\nport = {door}\naddress = "{address}"\n'
            f'\n[setup]\nfile = "{home}/.config/bipagents/setup.json"\n'
            f'progress = "{home}/.config/bipagents/setup-progress.json"\n'
            f'\n[agents.famille]\ndisplay_name = "Famille"\nhermes_url = "http://127.0.0.1:{port - 1}/p/famille"\n'
            f'hermes_key = "synthetic-agent-key"\n')


def make_home(root, name, port, door, address, browser_first):
    home = root / name
    config = home / ".config" / "bipagents"
    config.mkdir(parents=True)
    (home / "data" / "lan").mkdir(parents=True)
    (home / ".hermes" / "memories").mkdir(parents=True)
    (config / "bridge.toml").write_text(toml(home, port, door, address, browser_first))
    (home / ".hermes" / ".env").write_text(f"API_SERVER_PORT={port - 1}\n")
    return home


def documents(home, port):
    """What people could have written in files of theirs, in every form moving.py `replacements` looks for: a path
    of this account, an address of this machine with the bridge's port and the hub's, a line of a settings file.
    Returns {name in the pool: bytes}."""
    words = (f"liste fictive\nvoir http://127.0.0.1:{port}/page et http://localhost:{port - 1}/p/famille\n"
             f"API_SERVER_PORT={port - 1}\nport = {port}\net {home}/documents/liste\n")
    return {
        POOL_LIST: words.encode(),
        POOL_CARD: json.dumps({"dossier": f"{home}/documents", "adresse": f"127.0.0.1:{port}"}).encode(),
        POOL_SCAN_TEXT: f"texte fictif d'un scan\n{home}/scan et 127.0.0.1:{port - 1}\n".encode(),   # its OCR text
    }


def lay(home, data, port):
    """The pool, its list, what an agent shares with another, and one setting of the bridge's that names a path of
    this account (sandbox.json `shares`, bridge-rs/src/shares.rs). Returns the pool's documents."""
    sent = documents(home, port)
    pool = data / "shared-files" / "famille"
    pool.mkdir(parents=True)
    for name, body in sent.items():
        (pool / name).write_bytes(body)
        (pool / name).chmod(0o600)
    (data / "shared-files.json").write_text(json.dumps({"agents": {"famille": {
        "bbbbbbbbbbbb": {"file": POOL_LIST, "name": "liste.txt", "household": "maintenu"},
        "cccccccccccc": {"file": POOL_CARD, "name": "fiche.json", "household": ""}}}}))
    (data / "shares" / "wellness").mkdir(parents=True)
    (data / "shares" / "wellness" / "ancien.txt").write_text(f"jour,valeur\n0,{home}/ancien\n")
    (data / "sandbox.json").write_text(json.dumps({"shares": {"wellness": {"folder": str(home / SHARE_VOLUME),
                                                                            "mirrored": 1789999000}}}))
    # A relative's upload is held until the message carrying it is sent.
    (data / HELD).parent.mkdir(parents=True)
    (data / HELD).write_bytes(sent[POOL_LIST])
    return sent


def pool_now(data):
    return {path.name: path.read_bytes() for path in (data / "shared-files" / "famille").iterdir()}


# -- a restore after an outage: backup.run, backup.fetch, backup.put_back (and its `settle`) ---------------------------

def test_a_document_of_the_family_pool_is_restored_byte_for_byte_and_the_settings_move(tmp_path, monkeypatch):
    """The dead place (another account, other ports) backed up, put back over a fresh install. The pool's documents
    name the dead account's path and its ports: they come back to the byte. The settings beside them are this
    place's (the control: the same run does rewrite what is a setting)."""
    monkeypatch.setattr(backup, "restic", Snapshot(tmp_path / "snapshot"))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    old = make_home(tmp_path, "bip3", 8673, 445, "203.0.113.5", 9620)
    sent = lay(old, old / "data", 8673)
    listed = (old / "data" / "shared-files.json").read_text()
    monkeypatch.setenv("HOME", str(old))
    key = backup.configure(str(tmp_path / "repo"), "synthetic-old-seat-token")["password"]
    backup.run(old, now=T)

    new = make_home(tmp_path, "bip", 8643, 443, "198.51.100.7", 9600)
    (new / ".config" / "bipagents" / "setup.json").write_text('{"pair": "synthetic"}')
    monkeypatch.setenv("HOME", str(new))
    backup.configure(str(tmp_path / "repo"), "synthetic-new-seat-token")
    fetched = backup.fetch(new, key)
    info = backup.put_back(fetched, new, tmp_path / "checkout", "198.51.100.7")
    assert info["roots"]["data"] == str(old / "data")

    # the documents: every one, to the byte (the dead account's path and its ports still in them)
    assert (new / "data" / HELD).read_bytes() == sent[POOL_LIST]
    came = pool_now(new / "data")
    assert came == sent, "a restore rewrote a file of the family's pool as if it were a setting"
    assert str(old).encode() in came[POOL_LIST] and b"127.0.0.1:8673/page" in came[POOL_LIST]
    # their list, a setting still, holds no path: the same
    assert (new / "data" / "shared-files.json").read_text() == listed
    # what an agent shares with another was already left alone
    assert (new / "data" / "shares" / "wellness" / "ancien.txt").read_text() == f"jour,valeur\n0,{old}/ancien\n"
    # the control: the settings did move to this place, its path and its ports
    volume = json.loads((new / "data" / "sandbox.json").read_text())["shares"]["wellness"]["folder"]
    assert volume == str(new / SHARE_VOLUME), volume
    assert (new / ".hermes" / ".env").read_text() == "API_SERVER_PORT=8642\n"
    text = (new / ".config" / "bipagents" / "bridge.toml").read_text()
    assert "port = 8643\n" in text and 'hermes_url = "http://127.0.0.1:8642/p/famille"' in text
    assert f'data_dir = "{new / "data"}"' in text


# -- a move: moving.py `unpack` and to_place.py, the same two calls ----------------------------------------------------

def test_a_move_rewrites_the_settings_and_none_of_the_pool_s_documents(tmp_path):
    """The files of another account, in place here: `settings_files` gives the settings and leaves the pool out,
    `rewrite` then changes the settings alone. Each document would have changed, had it been taken for one."""
    old, new = tmp_path / "ailleurs" / "bip3", tmp_path / "bip"
    data, hermes_home = new / "data", new / ".hermes"
    hermes_home.mkdir(parents=True)
    sent = lay(old, data, 8673)                        # as they came: the other account's path, its ports
    (hermes_home / ".env").write_text("API_SERVER_PORT=8672\n")
    info = {"source": {"home": str(old), "repo": str(old / "repo")}}
    target = moving.Target(home=new, repo=new / "repo", tailnet_name=None, lan_address=None,
                           ports={8673: 8643, 8672: 8642})
    found = moving.replacements(info, target)
    for name, body in sent.items():                    # the test would see a rewrite: each one holds what is replaced
        assert any(pattern.search(body.decode()) for pattern, _ in found), name

    roots = [data, hermes_home]
    settings = sorted(str(path.relative_to(new)) for path in moving.settings_files(roots))
    assert settings == [".hermes/.env", "data/sandbox.json", "data/shared-files.json"], settings
    changed = moving.rewrite(moving.settings_files(roots), found)
    assert changed == 2, changed                       # sandbox.json and .env; the pool's list names no path
    assert (data / HELD).read_bytes() == sent[POOL_LIST]
    assert pool_now(data) == sent
    assert {oct(path.stat().st_mode & 0o777) for path in (data / "shared-files" / "famille").iterdir()} == {"0o600"}
    volume = json.loads((data / "sandbox.json").read_text())["shares"]["wellness"]["folder"]
    assert volume == str(new / SHARE_VOLUME), volume
    assert (hermes_home / ".env").read_text() == "API_SERVER_PORT=8642\n"
    assert (data / "shares" / "wellness" / "ancien.txt").read_text() == f"jour,valeur\n0,{old}/ancien\n"
