"""A database's name and a refused copy (review of 058120f58, points 1, 3 and 5; fictional data only): any name is
the database's own (`%`, `#`, `?`, a space, accents; a relative path), and a locked database
stops `bipagents export`, `bipagents send` and the backup before an update of Hermes with a sentence, the earlier
file as it was, the database named in the person's terminal only."""
import os
import sqlite3
from contextlib import closing
from pathlib import Path
from types import SimpleNamespace

import pytest

from bipinstall import moving, to_bipagents as tb, to_place

CODE = "K7QF9XZ2MA4D0N8H"
NAMES = ["plain.db", "100%.db", "a%41.db", "notes#1.db", "notes.db#x", "notes.db?mode=rwc", "what?.db",
         "with space.db", "été 日本.db", "tout %7E #2 ?v=1 é.db"]
# what the path written as it is opened instead: the name cut at `?` or `#`, `%41` read as `A`
DECOYS = ["notes", "notes.db", "what", "aA.db", "tout ~ ", "tout %7E "]
PRIVATE = "journal intime #1 100%.sqlite"


def database(path: Path, value: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with closing(sqlite3.connect(path)) as db:
        db.execute("CREATE TABLE t (v TEXT)")
        db.execute("INSERT INTO t VALUES (?)", (value,))
        db.commit()


def rows(path: Path):
    with closing(sqlite3.connect(path)) as db:
        return [r[0] for r in db.execute("SELECT v FROM t")]


def lock(path: Path) -> sqlite3.Connection:
    """The database kept locked by its program, a writing committed (as a running program does)."""
    holder = sqlite3.connect(path, isolation_level=None)
    assert holder.execute("PRAGMA locking_mode=EXCLUSIVE").fetchone() == ("exclusive",)
    holder.execute("INSERT INTO t VALUES ('written while locked')")
    return holder


def damaged(path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(moving.SQLITE + b"x" * 300)


# -- names -------------------------------------------------------------------------------------------------------------

def test_every_name_is_its_own_database_whatever_another_one_is_called(tmp_path):
    folder = tmp_path / "bases de Léa"
    for name in NAMES + DECOYS:
        database(folder / name, name)
    before = sorted(p.name for p in folder.iterdir())
    for name in NAMES + DECOYS:
        copy = tmp_path / "copy.db"
        copy.unlink(missing_ok=True)
        assert moving.sqlite_backup(folder / name, copy) == moving.COPIED, name
        assert rows(copy) == [name]
        assert rows(folder / name) == [name]
    assert sorted(p.name for p in folder.iterdir()) == before   # read-only: nothing made beside them


def test_the_uri_is_the_absolute_path_encoded_and_read_only(tmp_path):
    uri = moving.sqlite_uri(tmp_path / "a b" / "100%#?é.db")
    assert uri.startswith("file:///") and uri.endswith("?mode=ro")
    path = uri[len("file://"):-len("?mode=ro")]
    assert "#" not in path and "?" not in path and " " not in path and path.endswith("/a%20b/100%25%23%3F%C3%A9.db")
    missing = tmp_path / "a b" / "absent #1.db"
    (tmp_path / "a b").mkdir()
    assert moving.sqlite_backup(missing, tmp_path / "copy.db") == moving.UNREADABLE
    assert not missing.exists()   # mode=ro kept: a database that isn't there is never made


def test_a_relative_path_is_the_same_database(tmp_path, monkeypatch):
    database(tmp_path / "ici là" / "100%#1.db", "relative")
    database(tmp_path / "ici là" / "100%", "decoy")
    (tmp_path / "ailleurs").mkdir()
    database(tmp_path / "ailleurs" / "ici là" / "100%#1.db", "another folder's")
    monkeypatch.chdir(tmp_path)
    relative = Path("ici là") / "100%#1.db"
    assert not relative.is_absolute()
    assert moving.sqlite_uri(relative) == moving.sqlite_uri(Path(os.getcwd()) / relative)
    assert moving.sqlite_backup(relative, Path("copy.db")) == moving.COPIED
    assert rows(tmp_path / "copy.db") == ["relative"]
    monkeypatch.chdir(tmp_path / "ailleurs")
    assert moving.sqlite_backup(relative, Path("copy.db")) == moving.COPIED
    assert rows(tmp_path / "ailleurs" / "copy.db") == ["another folder's"]


# -- export and send ---------------------------------------------------------------------------------------------------

@pytest.fixture
def install(tmp_path, monkeypatch):
    """An account with a bridge and a Hermes; an agent's own database, with a name of its own."""
    home = tmp_path / "home" / "léa"
    hub, data, config = home / ".hermes", home / "data", home / ".config" / "bipagents" / "bridge.toml"
    for folder in (hub / "memories", data, config.parent):
        folder.mkdir(parents=True)
    (hub / "config.yaml").write_text("model:\n  default: fictional\n")
    (hub / "memories" / "MEMORY.md").write_text("Fictional memory.\n")
    config.write_text(f'bridge_key = "k"\ndata_dir = "{data}"\n\n[hermes]\nhome = "{hub}"\n'
                      'hub_url = "http://127.0.0.1:8642"\n', encoding="utf-8")
    db = hub / "workspace" / PRIVATE
    database(db, "first")
    database(db.with_name("journal intime "), "decoy")
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("HERMES_HOME", str(hub))
    monkeypatch.delenv("BRIDGE_CONFIG", raising=False)
    monkeypatch.setattr(moving, "SQLITE_BUSY_WAIT", 0.1)
    machine = SimpleNamespace(system="linux", tailnet_name=None, tailscale=None, cloud=False)
    monkeypatch.setattr("bipinstall.detect.detect", lambda: machine)
    return SimpleNamespace(home=home, hub=hub, config=config, db=db, machine=machine)


def exported(archive: Path, passphrase: str, name: str, into: Path) -> Path:
    """The member of an export with this file name, written to `into`."""
    tar, _, handle = moving.open_archive(archive, passphrase)
    try:
        for member in tar:
            if member.isfile() and member.name.rsplit("/", 1)[-1] == name:
                into.write_bytes(tar.extractfile(member).read())
                return into
    finally:
        tar.close()
        handle.close()
    raise AssertionError(f"{name} is not in the export")


def test_an_export_carries_the_database_of_that_name(install, tmp_path):
    out = tmp_path / "out.bipagents"
    moving.export(moving.read_inventory(install.config, install.home), out, "test-only", install.machine)
    assert rows(exported(out, "test-only", PRIVATE, tmp_path / "member.db")) == ["first"]


def test_a_refused_copy_says_which_database_only_where_asked(install, tmp_path):
    inv = moving.read_inventory(install.config, install.home)
    out = tmp_path / "out.bipagents"
    moving.export(inv, out, "test-only", install.machine)
    before = out.read_bytes()
    holder = lock(install.db)
    try:
        with pytest.raises(moving.SqliteCopyError, match="consistent SQLite") as refused:
            moving.export(inv, out, "test-only", install.machine)
    finally:
        holder.close()
    exc = refused.value
    assert isinstance(exc, moving.SealedError)   # every caller that caught the refusal still does
    assert (exc.path, exc.state) == (install.db, moving.LOCKED)
    assert exc.code == "sqlite_locked"
    for public in (str(exc), repr(exc), exc.code, exc.told(named=False), exc.detail(named=False)):
        assert "journal" not in public and str(install.home) not in public and "léa" not in public
    assert str(install.db) in exc.told() and "keeps it locked" in exc.told()
    assert out.read_bytes() == before
    assert not list(tmp_path.glob("*.part")) and not list(tmp_path.glob(".bip-export-*"))


def test_bipagents_export_refuses_with_a_sentence_and_keeps_the_earlier_file(install, tmp_path, capsys):
    out, phrase = tmp_path / "sortie" / "out.bipagents", tmp_path / "phrase"
    phrase.write_text("test-only\n")
    argv = ["-o", str(out), "--passphrase-file", str(phrase), "--config", str(install.config)]
    assert moving.export_main(argv) == 0
    before = out.read_bytes()
    capsys.readouterr()
    holder = lock(install.db)
    try:
        assert moving.export_main(argv) == 1   # said, not a trace
    finally:
        holder.close()
    said = capsys.readouterr()
    assert str(install.db) in said.out and "as it was before" in said.out and "Traceback" not in said.out + said.err
    assert "keeps it locked" in said.out
    assert "test-only" not in said.out   # no passphrase shown for an export that wasn't made
    assert out.read_bytes() == before
    assert sorted(p.name for p in out.parent.iterdir()) == ["out.bipagents"]
    # Once released, the same command goes through with what was written meanwhile.
    assert moving.export_main(argv) == 0
    assert rows(exported(out, "test-only", PRIVATE, tmp_path / "member.db")) == ["first", "written while locked"]


def test_bipagents_export_without_an_earlier_file_leaves_none(install, tmp_path, capsys):
    out, phrase = tmp_path / "sortie" / "out.bipagents", tmp_path / "phrase"
    phrase.write_text("test-only\n")
    holder = lock(install.db)
    try:
        assert moving.export_main(["-o", str(out), "--passphrase-file", str(phrase), "--config",
                                   str(install.config)]) == 1
    finally:
        holder.close()
    assert "No export was written." in capsys.readouterr().out
    assert list(out.parent.iterdir()) == []


@pytest.mark.parametrize("keep", [False, True])
def test_bipagents_send_sends_nothing_of_a_refused_copy(install, monkeypatch, capsys, keep):
    calls = []
    monkeypatch.setattr(to_place, "what_to_send", lambda config, home: to_place.LoneHermes(install.hub, home))
    monkeypatch.setattr(to_place, "stays_here", lambda inv: None)
    monkeypatch.setattr(to_place, "meet", lambda host, port, code: calls.append("meet") or ("print", "challenge", "pem"))
    monkeypatch.setattr(to_place, "upload", lambda *a, **k: calls.append("upload"))
    monkeypatch.setattr(moving, "stop", lambda runner, found, home: calls.append("stop"))
    monkeypatch.setattr(moving, "resume", lambda runner, home=None: calls.append("resume"))
    holder = lock(install.db)
    try:
        assert to_place.send_main(["203.0.113.7:8701", CODE, "--yes"] + (["--keep"] if keep else [])) == 1
    finally:
        holder.close()
    assert calls == ["meet"]   # nothing uploaded, no second meeting, nothing stopped either (the first copy failed)
    said = capsys.readouterr()
    assert str(install.db) in said.out and "keeps it locked" in said.out and "Nothing was sent" in said.out
    assert "Traceback" not in said.out + said.err and CODE not in said.out
    assert not list(install.home.glob(".bipagents-send-*"))
    assert rows(install.db) == ["first", "written while locked"]


# -- the backup before an update of Hermes -----------------------------------------------------------------------------

class FakeDrain:
    def __init__(self):
        self.calls = []

    def until_quiet(self, what):
        self.calls.append(what)
        return "No turn going on."

    def done(self):
        self.calls.append("done")


@pytest.fixture
def hermes_alone(tmp_path, monkeypatch):
    home = tmp_path / "home"
    hh = home / ".hermes"
    (home / ".config" / "bipagents").mkdir(parents=True)
    (hh / "memories").mkdir(parents=True)
    (hh / "hermes-agent").mkdir()
    (hh / "config.yaml").write_text("model:\n  default: fictional\n")
    (hh / ".env").write_text("API_SERVER_KEY=fictional\n")
    (hh / "memories" / "MEMORY.md").write_text("Fictional memory.\n")
    with closing(sqlite3.connect(hh / "state.db")) as db:
        db.execute("CREATE TABLE messages (id INTEGER PRIMARY KEY, content TEXT)")
        db.execute("INSERT INTO messages (content) VALUES ('Fictional question')")
        db.commit()
    database(hh / "workspace" / PRIVATE, "first")
    earlier = home / tb.MOVES / "20261101-030000"
    earlier.mkdir(parents=True)
    (earlier / tb.DATA).write_bytes(b"an earlier update's backup")
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setattr(Path, "home", classmethod(lambda cls: home))
    monkeypatch.setenv("HERMES_HOME", str(hh))
    monkeypatch.delenv("HERMES_INSTALL_DIR", raising=False)
    monkeypatch.delenv("BIPAGENTS_MOVE_FAIL_AT", raising=False)
    monkeypatch.setattr(moving, "SQLITE_BUSY_WAIT", 0.1)
    plan = tb.Plan(checkout=str(hh / "hermes-agent"), hermes_home=str(hh), current="a" * 40, target="b" * 40,
                   relation="behind", behind=3, applied=[], fixes=["0005-x.patch"], homes=[("Hermes", str(hh))],
                   units=[("systemd", "hermes-gateway")], gateway="service", code_bytes=1024, free_bytes=40 * 1024 ** 3,
                   backup=str(home / tb.MOVES / "20261214-030000"))
    return SimpleNamespace(home=home, hh=hh, db=hh / "workspace" / PRIVATE, plan=plan, earlier=earlier)


def update_hermes(hermes_alone, monkeypatch, args):
    touched, drain = [], FakeDrain()
    for name in ("stop_units", "start_units", "move_code", "put_fixes_on", "roll_back"):
        monkeypatch.setattr(tb, name, lambda *a, _name=name, **k: touched.append(_name))
    monkeypatch.setattr(tb, "active_units", lambda units, runner: touched.append("active_units") or [])
    code = tb.run(args, None, [{"id": "vie", "name": "Vie"}], [], Path("/r/patches"),
                  lambda agents, expect_clarify: {"vie": ""}, lambda every: touched.append("remember"),
                  drain_module=drain, plan_made=hermes_alone.plan)
    return code, touched, drain


def test_an_update_by_itself_stops_at_the_backup_with_a_reason_and_no_name(hermes_alone, monkeypatch, capsys):
    settings = (hermes_alone.hh / "config.yaml").read_bytes()
    holder = lock(hermes_alone.db)
    args = SimpleNamespace(yes=True, auto=True, failed_reason="update")
    try:
        code, touched, drain = update_hermes(hermes_alone, monkeypatch, args)
    finally:
        holder.close()
    assert code == 1
    assert args.failed_reason == "backup_sqlite_locked"
    assert touched == [] and drain.calls == []   # no agent stopped, nothing to put back
    said = capsys.readouterr()
    assert "journal intime" not in said.out + said.err and "workspace" not in said.out + said.err
    assert "The update didn't go through" in said.out and "Nothing was changed." in said.out
    assert "keeps it locked" in said.out and "Traceback" not in said.out + said.err
    assert not Path(hermes_alone.plan.backup).exists()   # no half-made archive left
    assert (hermes_alone.earlier / tb.DATA).read_bytes() == b"an earlier update's backup"
    assert (hermes_alone.hh / "config.yaml").read_bytes() == settings


def test_an_update_by_hand_names_the_database_and_stores_no_reason(hermes_alone, monkeypatch, capsys):
    holder = lock(hermes_alone.db)
    args = SimpleNamespace(yes=True)
    try:
        code, touched, drain = update_hermes(hermes_alone, monkeypatch, args)
    finally:
        holder.close()
    assert code == 1 and touched == [] and drain.calls == []
    assert not hasattr(args, "failed_reason")
    said = capsys.readouterr()
    assert str(hermes_alone.db) in said.out and "keeps it locked" in said.out and "Nothing was changed." in said.out
    assert not Path(hermes_alone.plan.backup).exists()
    assert (hermes_alone.earlier / tb.DATA).read_bytes() == b"an earlier update's backup"
    assert rows(hermes_alone.db) == ["first", "written while locked"]


def test_the_backup_goes_through_once_the_database_is_let_go(hermes_alone):
    import tarfile
    from bipinstall import hermes
    holder = lock(hermes_alone.db)
    with pytest.raises(moving.SqliteCopyError):
        tb.back_up(hermes_alone.plan, None, hermes_alone.home / ".config" / "bipagents" / "existing-hermes.json",
                   hermes.Runner(dry=True))
    holder.close()
    journal = tb.back_up(hermes_alone.plan, None, hermes_alone.home / ".config" / "bipagents" / "existing-hermes.json",
                         hermes.Runner(dry=True))
    assert journal["step"] == "backed-up"
    with tarfile.open(Path(hermes_alone.plan.backup) / tb.DATA) as tar:
        member = next(m for m in tar if m.name.endswith("/" + PRIVATE))
        copy = hermes_alone.home / "member.db"
        copy.write_bytes(tar.extractfile(member).read())
    assert rows(copy) == ["first", "written while locked"]


def test_unreadable_header_does_not_stop_the_hermes_update_backup(hermes_alone):
    import tarfile
    from bipinstall import hermes
    damaged(hermes_alone.db)
    journal = tb.back_up(hermes_alone.plan, None, hermes_alone.home / ".config/bipagents/existing-hermes.json",
                         hermes.Runner(dry=True))
    assert journal["step"] == "backed-up"
    with tarfile.open(Path(hermes_alone.plan.backup) / tb.DATA) as tar:
        member = next(m for m in tar if m.name.endswith("/" + PRIVATE))
        assert tar.extractfile(member).read() == hermes_alone.db.read_bytes()


def test_long_lock_does_not_stop_exports_forever(install, tmp_path, capsys, monkeypatch):
    monkeypatch.setenv("LC_ALL", "fr_FR.UTF-8")
    inv = moving.read_inventory(install.config, install.home)
    out = tmp_path / "out.bipagents"
    with closing(lock(install.db)):
        with pytest.raises(moving.SqliteCopyError):
            moving.export(inv, out, "test-only", install.machine)
        marker = install.home / ".local/state/bipagents/export-sqlite.locked"
        os.utime(marker, (1, 1))
        moving.export(inv, out, "test-only", install.machine)
        assert exported(out, "test-only", PRIVATE, tmp_path / "raw").read_bytes() == install.db.read_bytes()
        assert "Export peut-être incomplet. Relance l’export." in capsys.readouterr().out
    moving.export(inv, out, "test-only", install.machine)
    assert not marker.exists()
