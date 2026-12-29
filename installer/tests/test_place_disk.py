"""A place's encrypted disk (installer/cloud/place-disk.py), what needs neither root nor a real volume: which disk a
place runs on at each instant, its key, its locked door, the clear disk's end, a place put back when a step fails. The
volumes themselves, the reboots and the cuts were played on rented servers (passation-pro/briefs/chiffrement-disque-2712)."""
import base64
import contextlib
import importlib.util
import json
import os
import pwd
import socket
import ssl
import subprocess
import threading
import time
from pathlib import Path

import pytest

CLOUD = Path(__file__).resolve().parents[1] / "cloud"
pytestmark = pytest.mark.linux


def b64(raw):
    return base64.urlsafe_b64encode(raw).decode().rstrip("=")


@pytest.fixture
def disk(tmp_path, monkeypatch):
    spec = importlib.util.spec_from_file_location("place_disk", CLOUD / "place-disk.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    for name in ("DISKS", "KEYS", "LOCKED", "WORK", "UNITS"):
        folder = tmp_path / name.lower()
        folder.mkdir()
        monkeypatch.setattr(module, name, str(folder))
    monkeypatch.setattr(module, "FREE", str(tmp_path / "free-space"))
    home = tmp_path / "home" / "bip2"
    home.mkdir(parents=True)
    entry = pwd.struct_passwd(("bip2", "x", os.getuid(), os.getgid(), "", str(home), "/bin/bash"))
    monkeypatch.setattr(module.pwd, "getpwnam", lambda name: entry)
    module.home, module.entry, module.ran = str(home), entry, []
    monkeypatch.setattr(module, "run", lambda *args, data=None: module.ran.append(args) or "tmpfs")
    monkeypatch.setattr(module, "never_written", lambda home, on: None)
    monkeypatch.setattr(module, "shut", lambda user, *where: module.ran.append(("shut", *where)))
    monkeypatch.setattr(module, "unlock", lambda user, key=None: None)
    monkeypatch.setattr(module, "sweep", lambda: module.ran.append(("swept",)))
    return module


def on_a_clear_disk(disk):
    Path(disk.image("bip2", "img")).write_bytes(b"conversation" * 1000)
    Path(disk.clear_unit(disk.home)).write_text("[Mount]\n")


def test_the_clear_disk_s_unit_alone_says_which_disk_a_place_runs_on(disk):
    on_a_clear_disk(disk)
    assert disk.state("bip2", disk.home) == "plain"
    disk.keep_keys("bip2", {"url": "https://k", "token": "t" * 32})
    assert not disk.encrypted("bip2", disk.home), "its half made, its copy under way: still on the clear one"
    disk.commit("bip2", disk.entry)
    assert disk.encrypted("bip2", disk.home) and disk.state("bip2", disk.home) == "cleanup_pending"
    drop_in = Path(disk.drop_in(disk.entry.pw_uid)).read_text()
    assert "Requires=bipagents-disk@bip2.service\nAfter=bipagents-disk@bip2.service\n" in drop_in
    assert ("systemctl", "start", "bipagents-disk@bip2.service") in disk.ran


def test_what_an_interrupted_encryption_left_goes_and_the_place_goes_on(disk, monkeypatch):
    on_a_clear_disk(disk)
    disk.keep_keys("bip2", {"url": "https://k", "token": "t" * 32})
    Path(disk.image("bip2")).write_bytes(b"half made")
    resumed = []
    monkeypatch.setattr(disk, "started", lambda *a: resumed.append(a[0]))
    with disk.alone("bip2"):
        disk.tidy("bip2")   # one runs: nothing touched
    assert Path(disk.image("bip2")).exists() and not resumed
    disk.tidy("bip2")
    assert not Path(disk.image("bip2")).exists() and not Path(disk.key_file("bip2")).exists()
    assert Path(disk.image("bip2", "img")).exists() and resumed == ["bip2"]
    assert disk.state("bip2", disk.home) == "failed", "the guichet tells Kerfy Studio"


def test_the_clear_disk_goes_once_the_encrypted_one_is_open_and_not_before(disk, monkeypatch):
    on_a_clear_disk(disk)
    before = Path(disk.image("bip2", "before-1700000000"))
    (before / "a").mkdir(parents=True)
    (before / "a" / "b").write_text("conversation")
    disk.keep_keys("bip2", {"url": "https://k", "token": "t" * 32})
    disk.commit("bip2", disk.entry)
    disk.tidy("bip2")
    assert Path(disk.image("bip2", "img")).exists(), "closed: its files are nowhere else to be seen"
    monkeypatch.setattr(disk, "is_open", lambda home: True)
    heard = []

    def started(*a):   # cut right after the change: its bridge still says it moves, and refuses what is sent
        heard.append(len(disk.leftovers("bip2")))
        if len(heard) == 1:
            raise disk.DiskError("its bridge does not answer")
    monkeypatch.setattr(disk, "started", started)
    disk.tidy("bip2")
    assert disk.state("bip2", disk.home) == "cleanup_pending", "nothing goes before its bridge is heard"
    disk.tidy("bip2")
    assert heard == [2, 2] and disk.leftovers("bip2") == [] and disk.state("bip2", disk.home) == "cleanup_pending"
    Path(disk.image("bip2")).write_bytes(b"")
    assert disk.clean() and disk.state("bip2", disk.home) == "encrypted"


def test_no_place_is_said_encrypted_while_the_server_s_free_space_may_hold_what_another_left(disk, monkeypatch):
    """Reviews of 28/12: 904,338 lines of old messages on the raw disk after a failed fstrim, 1,077,794 of the person
    before on a place born encrypted: it said « encrypted »."""
    tries = []

    def sweep():
        tries.append(1)
        if len(tries) == 1:
            raise OSError("no room")
    monkeypatch.setattr(disk, "sweep", sweep)
    on_a_clear_disk(disk)
    assert disk.clean() is False and not tries
    disk.drop("bip2")   # a clear place goes, and the next one here is born encrypted
    assert disk.clean() is False and not tries and not disk.swept(), "owed, and done once a place here is encrypted"
    Path(disk.clear_unit(disk.home)).unlink()
    Path(disk.image("bip2", "img")).unlink()
    disk.keep_keys("bip2", {"url": "https://k", "token": "t" * 32})
    Path(disk.image("bip2")).write_bytes(b"")
    assert disk.state("bip2", disk.home) == "cleanup_pending"
    assert disk.clean() is False and disk.clean() is False and len(tries) == 1, "failed: not again each round"
    assert disk.state("bip2", disk.home) == "cleanup_pending"
    os.utime(disk.FREE, (1, 1))
    assert disk.clean() is True and disk.state("bip2", disk.home) == "encrypted"
    assert disk.clean() is False and len(tries) == 2, "once"
    monkeypatch.setattr(disk.subprocess, "run", lambda *a, **k: None)   # systemctl
    disk.drop("bip2")
    assert disk.swept(), "an encrypted place that goes leaves nothing to read"
    os.unlink(disk.FREE)   # (older tools were here: seat-agent.py refresh_tools)
    Path(disk.image("bip")).write_bytes(b"")
    assert disk.clean() is True, "a server from before: its free space is not known, its first encrypted place asks"


def test_two_encryptions_of_a_place_at_once_the_second_finds_it_done(disk, monkeypatch):
    """Review of 28/12: it waited for the first one's end, then put the place back on its clear disk."""
    on_a_clear_disk(disk)
    disk.keep_keys("bip2", {"url": "https://k", "token": "t" * 32})
    before, real = [disk.encrypted("bip2", disk.home)], disk.alone

    @contextlib.contextmanager
    def after_the_first(user, wait=True):
        disk.commit("bip2", disk.entry)
        with real(user, wait):
            yield
    monkeypatch.setattr(disk, "alone", after_the_first)
    monkeypatch.setattr(disk, "moves", lambda: None)
    assert disk.encrypt("bip2", "https://k", "t" * 32) is True and before == [False]
    assert disk.encrypted("bip2", disk.home) and not Path(disk.key_file("bip2", "failed")).exists()


def test_the_server_s_free_space_is_written_over_in_order_a_little_of_it_held(disk, tmp_path, monkeypatch):
    """Played on rented servers (28/12): 4,642 old lines left when some was skipped, a neighbour's disk lost when most of
    it was held."""
    spec = importlib.util.spec_from_file_location("place_disk_sweep", CLOUD / "place-disk.py")
    real = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(real)
    said, given_back = [], []
    for name, value in (("mb_max_linear_groups", "4\n"), ("mb_stream_req", "16\n")):
        (tmp_path / name).write_text(value)

    def ext4():
        return {name: (tmp_path / name).read_text() for name in real.IN_ORDER}
    before = {"mb_max_linear_groups": "4", "mb_stream_req": "16"}
    monkeypatch.setattr(real, "DISKS", disk.DISKS)
    monkeypatch.setattr(real, "EXT4", str(tmp_path) + "/%.0s")
    monkeypatch.setattr(real, "log", said.append)
    monkeypatch.setattr(real.os, "sync", lambda: None)
    monkeypatch.setattr(real.os, "O_DIRECT", 0)   # (a test's folder may be in memory)
    monkeypatch.setattr(real.os, "posix_fallocate", lambda fd, at, size: None)
    in_order = []
    monkeypatch.setattr(real.os, "pwrite", lambda fd, zeros, at: in_order.append(ext4() == real.IN_ORDER))
    room = [2 ** 40]
    monkeypatch.setattr(real.os, "fstatvfs", lambda fd: type("Room", (), {"f_bavail": room[0], "f_frsize": 1}))
    monkeypatch.setattr(real.ctypes, "CDLL", lambda *a, **k: type("C", (), {
        "fallocate": staticmethod(lambda fd, how, at, size: given_back.append((at.value, size.value)) or 0)}))
    block = real.STEP >> 12
    monkeypatch.setattr(real, "free_blocks", lambda fd, disk: bytearray(b"\1" * (8 * block)))
    monkeypatch.setattr(real, "extents", lambda fd, began: [(began % (8 * block), block)])   # round the disk
    real.sweep()
    assert "written over: 1024 MB" in said[-1] and os.listdir(disk.DISKS) == []
    assert given_back == [(real.BEYOND + n * real.STEP, real.STEP) for n in range(8 - real.HELD // real.STEP)], "all but the last of it"
    assert all(in_order) and ext4() == before, "and ext4 as it was"

    monkeypatch.setattr(real, "extents", lambda fd, began: [(0, block)])   # it never gets round
    with pytest.raises(real.DiskError, match="blocks of the free space not written over"):
        real.sweep()
    room[0] = real.LAST - 1
    with pytest.raises(real.DiskError, match="too little room left to its places: 5631 MB"):
        real.sweep()
    assert ext4() == before and os.listdir(disk.DISKS) == []


def test_the_way_back_is_taken_up_until_the_place_answers(disk, monkeypatch):
    """Review of 28/12: a bridge slower than the wait, or a cut, left the place refusing what is sent, for good."""
    on_a_clear_disk(disk)
    disk.keep_keys("bip2", {"url": "https://k", "token": "t" * 32})
    disk.commit("bip2", disk.entry)   # it changed, and its bridge didn't answer there
    monkeypatch.setattr(disk, "clear_mount", lambda *a: "[Mount]\n")
    monkeypatch.setattr(disk, "halt", lambda *a: None)
    monkeypatch.setattr(disk.subprocess, "run", lambda *a, **k: None)
    answers = [disk.DiskError("its bridge does not answer")] * 2 + [None]

    def started(*a):
        answer = answers.pop(0)
        if answer:
            raise answer
    monkeypatch.setattr(disk, "started", started)
    with pytest.raises(disk.DiskError):
        disk.back("bip2", disk.entry, None, "its bridge does not answer")
    assert not disk.encrypted("bip2", disk.home) and Path(disk.key_file("bip2")).exists(), "not over yet"
    disk.tidy("bip2")
    assert Path(disk.key_file("bip2")).exists()
    disk.tidy("bip2")
    assert not answers and not Path(disk.key_file("bip2")).exists() and disk.state("bip2", disk.home) == "failed"
    assert "RequiresMountsFor=" in Path(disk.drop_in(disk.entry.pw_uid)).read_text()


def test_erasing_overwrites_the_data_and_leaves_the_holes(disk, tmp_path, monkeypatch):
    path = tmp_path / "x.img"
    with open(path, "wb") as fh:
        fh.write(b"conversation" * 5000)
        fh.truncate(1 << 30)
    os.link(path, tmp_path / "kept")   # to see what the removed file held
    kept = os.lstat(path).st_blocks
    monkeypatch.setattr(disk.os, "lstat", lambda p, real=os.lstat: _one_link(real(p)))
    disk.erase(str(path))
    assert not path.exists()
    with open(tmp_path / "kept", "rb") as fh:
        assert fh.read(60000) == b"\0" * 60000
    assert os.stat(tmp_path / "kept").st_blocks <= kept + 8, "the image's holes were filled"


def _one_link(found):
    return os.stat_result([1 if i == 3 else v for i, v in enumerate(found)])


def test_a_place_whose_step_fails_is_put_back(disk, monkeypatch):
    """The new disk differs once every byte is read: the place runs on, on its clear disk, and says why."""
    def run(*args, data=None):
        if args[0] == "cmp":
            raise disk.DiskError("cmp: bip2.img differ: byte 7")
        return "tmpfs"
    monkeypatch.setattr(disk, "run", run)
    on_a_clear_disk(disk)
    calls = []

    class Moves:
        AUTO_WINDOW = 1800

        def bridge(self, home, method, path, body=None, timeout=30):
            calls.append((path, (body or {}).get("switching")))
            return {}
        quiet_moment = drained = staticmethod(lambda *a, **k: {})
    monkeypatch.setattr(disk, "moves", Moves)
    monkeypatch.setattr(disk, "is_open", lambda home: True)
    monkeypatch.setattr(disk, "MARGIN", 0)
    monkeypatch.setattr(disk, "key_of", lambda user: b"k" * 32)
    monkeypatch.setattr(disk, "halt", lambda *a: calls.append("stopped"))
    assert disk.encrypt("bip2", "https://k", "t" * 32) is False
    assert calls[-2:] == ["stopped", ("/v1/place/move/resume", None)], "started again, what was drained goes on"
    assert not disk.encrypted("bip2", disk.home) and Path(disk.image("bip2", "img")).exists()
    assert not Path(disk.image("bip2")).exists()
    assert "differ" in Path(disk.key_file("bip2", "failed")).read_text()


def test_the_copy_is_on_the_server_s_disk_before_it_is_compared_and_the_place_changes(disk, monkeypatch):
    """Found on a rented server: the power cut right after the change, gigabytes of the copy still in memory only."""
    on_a_clear_disk(disk)
    steps = []

    class Moves:
        AUTO_WINDOW = 1800
        bridge = quiet_moment = drained = staticmethod(lambda *a, **k: {})
    monkeypatch.setattr(disk, "moves", Moves)
    monkeypatch.setattr(disk, "MARGIN", 0)
    monkeypatch.setattr(disk, "is_open", lambda home: True)
    monkeypatch.setattr(disk, "key_of", lambda user: b"k" * 32)
    monkeypatch.setattr(disk, "tidy", lambda user: None)
    monkeypatch.setattr(disk, "run", lambda *args, data=None: steps.append(args[0]) or "tmpfs")
    monkeypatch.setattr(disk, "synced", lambda path, real=disk.synced: (steps.append(Path(path).name), real(path)))
    assert disk.encrypt("bip2", "https://k", "t" * 32) is True
    copied, kept, compared = steps.index("dd"), steps.index("bip2.luks"), steps.index("cmp")
    assert copied < kept < compared < steps.index("units"), steps


def test_the_two_halves_make_the_key_and_the_reasons_are_said_plainly(disk, monkeypatch):
    disk.keep_keys("bip2", {"url": "https://k", "token": "t" * 32, "grant": "g", "signature": "s"})
    ours = disk.unb64(disk.read(disk.key_file("bip2"))["share"])
    monkeypatch.setattr(disk, "other_half", lambda keys: bytes(32))
    assert disk.key_of("bip2") == ours and len(ours) == 32
    assert oct(os.stat(disk.key_file("bip2")).st_mode & 0o777) == "0o600"
    monkeypatch.setattr(disk, "other_half", lambda keys: b"short")
    with pytest.raises(disk.DiskError):
        disk.key_of("bip2")


def test_an_answer_that_is_no_half_never_ends_the_wait(disk, monkeypatch):
    import io
    import urllib.error
    keys, said = {"url": "https://k", "token": "t" * 32}, []
    answers = [OSError("no route"), urllib.error.HTTPError("u", 502, "", {}, io.BytesIO(b"")),
               urllib.error.HTTPError("u", 403, "", {}, io.BytesIO(b'{"detail": "held: rescue"}')), io.BytesIO(b"{}")]

    def urlopen(request, timeout):
        answer = answers.pop(0)
        if isinstance(answer, Exception):
            raise answer
        return answer
    monkeypatch.setattr(disk.urllib.request, "urlopen", urlopen)
    for _ in range(4):
        with pytest.raises(disk.DiskError) as failed:
            disk.other_half(keys)
        said.append(str(failed.value))
    assert said == ["key service unreachable", "key service unreachable", "key service refused: HTTP 403: held: rescue",
                    "key service refused: the answer holds no share"]


def test_a_locked_place_opens_by_itself_and_says_why_meanwhile(disk, monkeypatch):
    disk.keep_keys("bip2", {"url": "https://k", "token": "t" * 32})
    seen, waits = [], []
    answers = [disk.DiskError("key service unreachable"), disk.DiskError("key service unreachable"), None]

    def unlock(user):
        answer = answers.pop(0)
        if answer:
            raise answer
    monkeypatch.setattr(disk, "unlock", unlock)
    monkeypatch.setattr(disk, "mount", lambda *a: None)
    monkeypatch.setattr(disk, "door", lambda *a: None)

    def wait(seconds):
        waits.append(seconds)
        seen.append(disk.locked("bip2", disk.home))
    assert disk.boot("bip2", wait) == 0
    assert waits == [5, 10] and seen == ["key service unreachable"] * 2
    assert disk.locked("bip2", disk.home) is None


@pytest.fixture
def certificate(tmp_path):
    def made(name):
        cert, key = tmp_path / (name + ".pem"), tmp_path / (name + ".key")
        subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
                        "-keyout", str(key), "-out", str(cert), "-subj", "/CN=" + name, "-days", "2"], check=True,
                       capture_output=True)
        return cert.read_text(), key.read_text()
    return made


def test_the_locked_door_answers_with_the_place_s_own_certificates(disk, tmp_path, certificate):
    own, named = certificate("own"), certificate("a.p.example")
    kept = {"files": {**dict(zip(disk.LAN[:2], own)), **dict(zip(disk.LAN[2:4], named)),
                      disk.LAN[4]: json.dumps({"host": "a.p.example", "expires": 1})}}
    state = tmp_path / "state.json"
    state.write_text(json.dumps({"since": 1, "reason": "key service unreachable"}))
    with socket.socket() as free:
        free.bind(("127.0.0.1", 0))
        port = free.getsockname()[1]
    threading.Thread(target=disk.serve, args=("127.0.0.1", port, disk.certificates("bip2", kept), str(state)),
                     daemon=True).start()
    assert os.listdir(disk.LOCKED) == [], "no key left in the clear, not even in memory's folder"

    def ask(path, name, header=b""):
        client = ssl.create_default_context()
        client.check_hostname, client.verify_mode = False, ssl.CERT_NONE
        for _ in range(50):
            try:
                raw = socket.create_connection(("127.0.0.1", port), timeout=5)
                break
            except OSError:
                time.sleep(0.05)
        raw.sendall(header)
        with client.wrap_socket(raw, server_hostname=name) as tls:
            shown = ssl.DER_cert_to_PEM_cert(tls.getpeercert(True))
            tls.sendall(b"POST %s HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\n{}" % path)
            text = b""
            while chunk := tls.recv(4096):
                text += chunk
            head, _, body = text.partition(b"\r\n\r\n")
            return int(head.split()[1]), json.loads(body), shown
    router = b"\r\n\r\n\0\r\nQUIT\n" + b"\x21\x11\x00\x0c" + bytes(12)   # root's router on 443 (PROXY v2)
    for header in (b"", router):
        code, body, cert = ask(b"/v1/threads", None, header)
        assert (code, body["space"], cert.strip()) == (423, "locked", own[0].strip())
    code, body, cert = ask(b"/health", "a.p.example", router)
    assert (code, body["ok"], body["space"], body["reason"]) == (200, False, "locked", "key service unreachable")
    assert cert.strip() == named[0].strip()


def test_a_place_whose_setup_carries_keys_gets_its_disk_encrypted_at_first_boot_and_when_installed_again(tmp_path, monkeypatch):
    """Place 1 is read from cloud.json at first boot and from add-seat.sh's own file afterwards (lab, 27/12: installed
    again, it was on a clear disk, unsaid)."""
    spec = importlib.util.spec_from_file_location("seat_agent_disk", CLOUD / "seat-agent.py")
    agent = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(agent)
    first, again, asked = tmp_path / "cloud.json", tmp_path / "cloud1.json", []
    first.write_text(json.dumps({"keys": {"token": "first"}}))
    again.write_text(json.dumps({"keys": {"token": "again"}}))
    monkeypatch.setattr(agent, "setup_path", lambda number: str(first))
    monkeypatch.setattr(agent, "own_disk", lambda *a: asked.append("clear") or True)

    class Disk:
        works = True

        def new(self, user, keys, gib):
            asked.append((user, keys["token"], gib))
            return self.works
    monkeypatch.setattr(agent, "_place_disk", Disk)
    assert agent.main(["--own-disk", "1"]) == 0 and agent.main(["--own-disk", "1", str(again)]) == 0
    assert asked == [("bip", "first", 5), ("bip", "again", 5)]
    Disk.works = False   # the key service away: a clear one, which says it failed
    assert agent.main(["--own-disk", "1", str(again)]) == 0 and asked[-1] == "clear"
    assert '--own-disk "$n" "$setup"' in (CLOUD / "add-seat.sh").read_text()


@pytest.fixture
def agent(tmp_path, monkeypatch):
    spec = importlib.util.spec_from_file_location("seat_agent_rounds", CLOUD / "seat-agent.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    monkeypatch.setattr(module, "DISK_KEYS", str(tmp_path / "keys"))
    monkeypatch.setattr(module, "DISK_FREE", str(tmp_path / "free-space"))
    return module


def test_a_closed_place_nobody_opens_any_more_is_asked_for_again_and_an_odd_one_keeps_nobody_waiting(agent, monkeypatch):
    done = []

    class Disk:
        tidy = staticmethod(lambda user: done.append(("tidied", user)))
        encrypted = staticmethod(lambda user, home: True)
        is_open = staticmethod(lambda home: home == "/home/bip")
        wake = staticmethod(lambda user: done.append(("woken", user)))

        @staticmethod
        def remember(user, home):
            raise ValueError("invalid literal for int() with base 10: 'x'")
        clean = staticmethod(lambda: done.append(("cleaned", agent.vitals()["disk_free_gb"] > 0)))
    monkeypatch.setattr(agent, "_place_disk", Disk)
    monkeypatch.setattr(agent, "place_homes", lambda: {1: ("/home/bip", 1, 1), 2: ("/home/bip2", 2, 2)})
    monkeypatch.setattr(agent, "read_json", lambda path: {"occupied": [2]})
    monkeypatch.setattr(agent, "vault_night", lambda: False)
    agent.encrypted_disks()
    assert done == [("tidied", "bip"), ("tidied", "bip2"), ("woken", "bip2")], "somebody lives here: at night"
    monkeypatch.setattr(agent, "vault_night", lambda: True)
    agent.encrypted_disks()
    monkeypatch.setattr(agent, "vault_night", lambda: False)
    monkeypatch.setattr(agent, "read_json", lambda path: {"occupied": []})
    agent.encrypted_disks()
    assert [d for d in done if d[0] == "cleaned"] == [("cleaned", True)] * 2


def test_a_round_tells_its_news_before_it_looks_after_the_disks(agent, tmp_path, monkeypatch):
    """Review of 28/12: a place's program stopped, its clear disk still to go: 180 s before each beat."""
    steps = []
    conf = tmp_path / "guichet.json"
    conf.write_text('{"token": "t", "server": "s", "url": "https://g.example"}')
    monkeypatch.setattr(agent, "CONF", str(conf))
    for name in ("metadata_block", "doorbells", "nudge_units", "deny_places_ssh", "hold_reboot", "journal_retention",
                 "backup_lock", "vitals", "memory_settled", "disk_settled", "keep_settings", "keep_credit",
                 "keep_offer_cards", "doors", "place_check_start", "retry_stuck_rust_rollbacks", "clean_imports_start",
                 "zram", "move_tools", "beat_of", "migration_seats"):
        monkeypatch.setattr(agent, name, lambda *a, **k: {})
    monkeypatch.setattr(agent, "_shared_search_round_repo", lambda: None)
    monkeypatch.setattr(agent, "round_again", lambda *a: False)
    monkeypatch.setattr(agent, "read_done", set)
    monkeypatch.setattr(agent, "encrypted_disks", lambda: steps.append("disks"))
    monkeypatch.setattr(agent, "send_beat", lambda *a: steps.append("beat") or {})
    assert agent.main(()) == 0 and steps == ["beat", "disks"]

    def silent(*a):
        steps.append("beat")
        raise OSError("no route")
    monkeypatch.setattr(agent, "send_beat", silent)
    assert agent.main(()) == 0 and steps == ["beat", "disks"] * 2, "whatever the guichet answers"


def test_the_server_s_tools_never_go_back_to_those_that_cannot_open_its_disks(agent, tmp_path, monkeypatch):
    cloud, lib = tmp_path / "repo" / "installer" / "cloud", tmp_path / "lib"
    cloud.mkdir(parents=True), lib.mkdir()
    monkeypatch.setattr(agent, "shared_revision_allowed", lambda: True)
    (cloud / "seat-agent.py").write_text("older")
    (lib / "seat-agent.py").write_text("this one")
    Path(agent.DISK_FREE).write_text("swept")
    agent.refresh_tools(str(tmp_path / "repo"), str(lib))
    assert (lib / "seat-agent.py").read_text() == "older", "nothing here needs these"
    assert not Path(agent.DISK_FREE).exists(), "but they say nothing of the clear places they wipe"
    (lib / "seat-agent.py").write_text("this one")
    Path(agent.DISK_KEYS).mkdir()
    (Path(agent.DISK_KEYS) / "bip2.json").write_text("{}")
    agent.refresh_tools(str(tmp_path / "repo"), str(lib))
    assert (lib / "seat-agent.py").read_text() == "this one"
    (cloud / "place-disk.py").write_text("opens them")
    agent.refresh_tools(str(tmp_path / "repo"), str(lib))
    assert (lib / "seat-agent.py").read_text() == "older"


@pytest.mark.parametrize("pulled", (True, False))
def test_a_server_still_beats_when_its_first_update_is_followed_by_an_older_place(tmp_path, pulled):
    """Review of 29/12: the update brings the agent, then a place installed again at the version before puts root's
    checkout back, in the same round: the agent looked for place-disk.py there, without end, and no round beat again."""
    from bipinstall import server_tools
    lib, var = tmp_path / "lib", tmp_path / "var"
    repo, cloud = lib / "repo", lib / "repo" / "installer" / "cloud"
    cloud.mkdir(parents=True)
    git = lambda *a: subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.com", *a],
                                    check=True, capture_output=True)
    git("init", "-q")
    (cloud / "seat-agent.py").write_text("def health():\n    return {}\n")   # 1.3.2's knows no place-disk.py
    git("add", "-A"), git("commit", "-qm", "before"), git("tag", "before")
    server_tools.refresh(repo, lib, root_only=False)
    for name in ("seat-agent.py", "place-disk.py"):
        (cloud / name).write_text((CLOUD / name).read_text().replace("/usr/local/lib/bipagents", str(lib))
                                  .replace("/var/lib/bipagents", str(var)))
    git("add", "-A"), git("commit", "-qm", "this version")
    if pulled:
        server_tools.refresh(repo, lib, root_only=False)
    else:   # the shared Hermes failed before its pull: the agent before took what it knew of
        (lib / "seat-agent.py").write_bytes((cloud / "seat-agent.py").read_bytes())
    git("checkout", "-q", "before")

    def beats():
        spec = importlib.util.spec_from_file_location("seat_agent_round", lib / "seat-agent.py")
        agent = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(agent)
        return agent.health()
    if not pulled:
        with pytest.raises(FileNotFoundError):   # one round lost: the agent before is back for the next
            beats()
    assert beats() == {}


def test_an_order_that_needs_the_place_s_files_waits_while_its_disk_is_closed(tmp_path, monkeypatch):
    """Lab, 27/12: an update ran on the empty folder of a locked place, failed, and was told done."""
    spec = importlib.util.spec_from_file_location("seat_agent_held", CLOUD / "seat-agent.py")
    agent = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(agent)
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda name: pwd.struct_passwd((name, "x", 1, 1, "", "/home/" + name, "")))

    class Disk:
        encrypted, is_open = staticmethod(lambda user, home: user == "bip2"), staticmethod(lambda home: False)
    monkeypatch.setattr(agent, "_place_disk", Disk)
    held = {a: agent.waits_for_its_disk({"action": a, "seat": 2})
            for a in ("update", "vault_keys", "reopen", "move_out", "move_in", "reset", "remove", "move_cancel")}
    assert [a for a, yes in held.items() if yes] == ["update", "vault_keys", "reopen", "move_out", "move_in"]
    assert not agent.waits_for_its_disk({"action": "update", "seat": 1})
    Disk.is_open = staticmethod(lambda home: True)
    assert not agent.waits_for_its_disk({"action": "update", "seat": 2})
