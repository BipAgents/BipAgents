"""External imports write only data into the place's own staging directory."""
import io
import os
import tarfile

import pytest

from bipinstall import moving, to_place


def archive(*entries):
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w") as tar:
        for name, kind, data in entries:
            member = tarfile.TarInfo(name)
            member.type, member.mode = kind, 0o6777
            if kind == tarfile.SYMTYPE:
                member.linkname, data = data.decode(), b""
            member.size = len(data)
            tar.addfile(member, io.BytesIO(data))
    stream.seek(0)
    return tarfile.open(fileobj=stream, mode="r|")


def test_review_import_roots(tmp_path):
    """The review's three inert markers in a disposable account. No program is run."""
    home = tmp_path / "home"
    repo = home / "BipAgents"
    original = repo / "installer/bipinstall/backup.py"
    original.parent.mkdir(parents=True)
    original.write_bytes(b"original")
    scratch = home / to_place.FOLDER / "in"
    info = {"roots": {name: str(scratch / name) for name in ("a", "b")},
            "source": {"home": str(scratch / "a"), "repo": str(scratch / "b")}}
    with archive(("a/.bash_profile", tarfile.REGTYPE, b"marker"),
                 ("a/.local/bin/marker", tarfile.REGTYPE, b"marker"),
                 ("b/installer/bipinstall/backup.py", tarfile.REGTYPE, b"marker")) as tar:
        try:
            moving.restore(tar, info, moving.Target(home, repo, None, None), untrusted=True)
        except moving.SealedError:
            pass
    assert not (home / ".bash_profile").exists()
    assert not (home / ".local/bin/marker").exists()
    assert original.read_bytes() == b"original"


def restore(home, *entries, root="hermes"):
    scratch = home / to_place.FOLDER / "in"
    info = {"roots": {root: str(home)}, "source": {"home": str(scratch / root), "repo": str(scratch / "data")}}
    with archive(*entries) as tar:
        return moving.restore(tar, info, moving.Target(home, home / "repo", None, None), untrusted=True)


def test_even_valid_roots_ignore_sender_paths_and_keep_only_owner_execute(tmp_path, monkeypatch):
    def no_rehome(*args):
        pytest.fail("the sender never chooses where to extract")

    monkeypatch.setattr(moving, "rehome", no_rehome)
    restore(tmp_path, ("hermes", tarfile.DIRTYPE, b""), ("hermes/notes/été.txt", tarfile.REGTYPE, b"hello"))
    root = tmp_path / to_place.FOLDER / "in/hermes"
    text = root / "notes/été.txt"
    assert text.read_bytes() == b"hello"
    assert text.stat().st_mode & 0o7777 == 0o700
    assert root.stat().st_mode & 0o7777 == 0o700
    assert not (tmp_path / "notes").exists()


@pytest.mark.parametrize("root", ["", ".", "..", "unknown", "/absolute", "a/b", moving.VOLUMES])
def test_hermes_root_is_required(tmp_path, root):
    with pytest.raises(moving.SealedError, match="can't import safely"):
        restore(tmp_path, root=root)


@pytest.mark.parametrize("name", [
    "/absolute", "hermes//absolute", "hermes/../entry", "hermes/./entry", "hermes/a/../entry",
    "hermes/" + "a/" * 64 + "file", "hermes/" + "a" * 256,
    "hermes", "other/file", "data/file", moving.VOLUMES + "/volume.tar",
])
def test_path_refused(tmp_path, name, caplog):
    with pytest.raises(moving.SealedError, match="This export") as error:
        restore(tmp_path, (name, tarfile.REGTYPE, b"marker"))
    assert repr(name) in caplog.text and name not in str(error.value)


@pytest.mark.parametrize("name", ["hermes/C:/entry", r"hermes/a\entry", "hermes/a:b"])
def test_linux_name_characters_import(tmp_path, name):
    """A place is always Linux: « \\ » and « a:b » are plain characters there (review 19/12 B1)."""
    restore(tmp_path, (name, tarfile.REGTYPE, b"marker"))
    assert (tmp_path / to_place.FOLDER / "in" / name).read_bytes() == b"marker"


@pytest.mark.parametrize("target", [b"/usr/bin/python3", b"/outside", b"../../outside", b"../..", b""])
def test_a_link_is_ignored_wherever_it_points(tmp_path, target):
    """Older senders kept links (a venv's python, a linked .git): never created nor followed, and the rest of the
    export still imports (review 19/12 B4)."""
    summary = restore(tmp_path, ("hermes/venv/bin/python3", tarfile.SYMTYPE, target),
                      ("hermes/notes.txt", tarfile.REGTYPE, b"kept"))
    root = tmp_path / to_place.FOLDER / "in/hermes"
    assert (root / "notes.txt").read_bytes() == b"kept"
    assert not os.path.lexists(root / "venv/bin/python3")
    assert "links" in summary["left_out_code"]


@pytest.mark.parametrize("root", ["", ".", "..", "/absolute", "a/b"])
def test_an_extra_root_still_needs_a_valid_name(tmp_path, root):
    with archive() as tar, pytest.raises(moving.SealedError):
        moving.restore(tar, {"roots": {"hermes": "/old", root: "/unused"}},
                       moving.Target(tmp_path, tmp_path / "repo", None, None), untrusted=True)


@pytest.mark.parametrize("name, kind", [("file-0/../file", tarfile.REGTYPE), ("file-0", tarfile.FIFOTYPE)])
def test_ignored_roots_still_need_valid_paths_and_types(tmp_path, name, kind):
    with archive((name, kind, b"")) as tar, pytest.raises(moving.SealedError):
        moving.restore(tar, {"roots": {"hermes": "/old", "file-0": "/unused"}},
                       moving.Target(tmp_path, tmp_path / "repo", None, None), untrusted=True)


@pytest.mark.parametrize("kind", [tarfile.LNKTYPE, tarfile.FIFOTYPE, tarfile.CHRTYPE,
                                  tarfile.BLKTYPE, tarfile.CONTTYPE, b"?"])
def test_only_regular_files_and_directories(tmp_path, kind):
    with pytest.raises(moving.SealedError):
        restore(tmp_path, ("hermes/item", kind, b""))


@pytest.mark.parametrize("component", ["in", "in/hermes", "in/hermes/dir", "in/hermes/dir/file"])
def test_never_follow_an_existing_link(tmp_path, component):
    other = tmp_path / "other"
    other.mkdir()
    link = tmp_path / to_place.FOLDER / component
    link.parent.mkdir(parents=True)
    link.symlink_to(other)
    with pytest.raises(moving.SealedError):
        restore(tmp_path, ("hermes/dir/file", tarfile.REGTYPE, b"marker"))
    assert link.is_symlink() and not list(other.iterdir())


def test_existing_hard_link_is_untouched(tmp_path):
    link = tmp_path / to_place.FOLDER / "in/hermes/file"
    link.parent.mkdir(parents=True)
    other = tmp_path / "other"
    other.write_bytes(b"original")
    link.hardlink_to(other)
    with pytest.raises(moving.SealedError):
        restore(tmp_path, ("hermes/file", tarfile.REGTYPE, b"marker"))
    assert other.read_bytes() == b"original" and link.samefile(other)


@pytest.mark.parametrize("limits", [{"count": 1}, {"single": 2}, {"total": 5}])
def test_extraction_limits(tmp_path, monkeypatch, limits):
    from bipinstall import safe_archive
    budget = safe_archive.Budget(**limits)
    monkeypatch.setattr(safe_archive, "Budget", lambda **kwargs: budget)
    with pytest.raises(moving.SealedError, match="too large"):
        restore(tmp_path, ("hermes/a", tarfile.REGTYPE, b"abc"), ("hermes/b", tarfile.REGTYPE, b"def"))
    assert not (tmp_path / to_place.FOLDER / "in/hermes/b").exists()


def test_ignored_entries_count_towards_the_place_limit(tmp_path, monkeypatch):
    monkeypatch.setattr(moving, "PLACE_MAX_FILES", 2)
    with archive(("file-0", tarfile.REGTYPE, b"x"), ("hermes/alias", tarfile.SYMTYPE, b"notes"),
                 ("hermes/notes", tarfile.REGTYPE, b"text")) as tar, pytest.raises(moving.SealedError, match="too large"):
        moving.restore(tar, {"roots": {"hermes": "/old", "file-0": "/unused"}},
                       moving.Target(tmp_path, tmp_path / "repo", None, None), untrusted=True)
    scratch = tmp_path / to_place.FOLDER / "in"
    assert not list(scratch.iterdir())


@pytest.mark.parametrize("name", [moving.SUMMARY, moving.vault_keys.EXPORT_MEMBER])
def test_bounded_metadata(tmp_path, monkeypatch, name):
    from bipinstall import safe_archive
    monkeypatch.setattr(safe_archive, "MAX_JSON", 1)
    with pytest.raises(moving.SealedError, match="too large"):
        restore(tmp_path, (name, tarfile.REGTYPE, b"{}"))
    with pytest.raises(moving.SealedError):
        restore(tmp_path, (name, tarfile.SYMTYPE, b""))


def test_encrypted_state_uses_only_the_verified_mount(tmp_path, monkeypatch):
    from bipinstall import space
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    mount = tmp_path / space.SPACE / "open"
    (mount / "state").mkdir(parents=True)
    (mount / space.MARKER).touch()
    (mount.parent / "space.json").write_text('{"enabled":true}')
    state = tmp_path / to_place.FOLDER.parent
    state.parent.mkdir(parents=True)
    state.symlink_to(mount / "state")
    restore(tmp_path, ("hermes/file", tarfile.REGTYPE, b"hello"))
    assert (mount / "state/import/in/hermes/file").read_bytes() == b"hello"
    state.unlink()
    state.symlink_to(tmp_path)
    with pytest.raises(moving.SealedError):
        restore(tmp_path, ("hermes/other", tarfile.REGTYPE, b"marker"))
    assert not (tmp_path / "import").exists()


def test_no_link_in_the_live_media_tree(tmp_path):
    source, media, other = tmp_path / "source", tmp_path / "media", tmp_path / "other"
    (source / "photos").mkdir(parents=True)
    (source / "photos/file").touch()
    media.mkdir()
    other.mkdir()
    (media / "photos").symlink_to(other)
    with pytest.raises(to_place.PlaceError):
        to_place._move_children(source, media)
    assert not list(other.iterdir())


def test_large_pax_header_stopped_before_the_manifest(tmp_path):
    from bipinstall.sealed import SealedWriter
    path = tmp_path / "export"
    with path.open("wb") as raw, SealedWriter(raw, "test") as writer, \
            tarfile.open(fileobj=writer, mode="w|gz") as tar:
        manifest = tarfile.TarInfo(moving.MANIFEST)
        manifest.pax_headers = {"comment": "x" * 65536}
        tar.addfile(manifest)
    with pytest.raises(moving.SealedError, match="too large"):
        moving.open_archive(path, "test")


def test_manifest_must_be_a_small_regular_file(tmp_path, monkeypatch):
    from bipinstall import safe_archive
    from bipinstall.sealed import SealedWriter
    path = tmp_path / "export"
    monkeypatch.setattr(safe_archive, "MAX_JSON", 1)
    with path.open("wb") as raw, SealedWriter(raw, "test") as writer, \
            tarfile.open(fileobj=writer, mode="w|gz") as tar:
        manifest = tarfile.TarInfo(moving.MANIFEST)
        manifest.size = 2
        tar.addfile(manifest, io.BytesIO(b"{}"))
    with pytest.raises(moving.SealedError, match="too large"):
        moving.open_archive(path, "test")
