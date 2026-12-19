"""The seat agent and the vault's sealed keys (design note « Clé du coffre », lot 3): the guichet's `vault_keys` order
to a place already installed (the server hardened first, then the place enrolled exactly once, whatever happens), and
the beat saying, for each place, whether its vault is sealed and open, closed (and why), or its sealing failed."""
import base64
import http.server
import json
import os
import socket
import threading
import time
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
SETTINGS = {"url": "https://keys.example", "grant": '{"v":2}', "signature": "c2ln", "token": "k" * 43}


def _seat_agent():
    import importlib.util
    spec = importlib.util.spec_from_file_location("seat_agent_vault", ROOT / "installer" / "cloud" / "seat-agent.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _signed(key, body):
    text = json.dumps(body, sort_keys=True, separators=(",", ":"))
    return {"id": body["order"], "body": text, "signature": base64.b64encode(key.sign(text.encode())).decode()}


def test_a_vault_keys_order_carries_a_key_service_of_the_place_s_own():
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    agent = _seat_agent()
    key = Ed25519PrivateKey.generate()
    now = time.time()
    body = {"order": 21, "server": "vps-1", "seat": 2, "action": "vault_keys", "expires": int(now + 3600),
            "vault_keys": SETTINGS}
    assert agent.accepted(_signed(key, body), "vps-1", set(), now) == body
    for wrong in ({**SETTINGS, "url": "http://keys.example"}, {**SETTINGS, "token": "short"},
                  {**SETTINGS, "grant": ""}, {**SETTINGS, "signature": 7}, "x", None,
                  {**SETTINGS, "token": "k" * 42 + "\n"}):
        assert agent.accepted(_signed(key, {**body, "vault_keys": wrong}), "vps-1", set(), now) is None


@pytest.fixture
def place(tmp_path, monkeypatch):
    agent = _seat_agent()
    home = tmp_path / "home" / "bip2"
    (home / ".local" / "state" / "bipagents").mkdir(parents=True)
    monkeypatch.setattr(agent, "VAULT_TRIED", str(tmp_path / "vault-keys-tried"))
    monkeypatch.setattr(agent, "HARDENED", str(tmp_path / "space-hardened"))
    entry = type("Entry", (), {"pw_dir": str(home), "pw_uid": os.getuid(), "pw_gid": os.getgid(), "pw_name": "bip2"})
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda name: entry)
    return agent, home, tmp_path


def test_the_order_hardens_the_server_first_and_waits_for_the_next_beat(place):
    agent, home, tmp = place
    hardened, enrolled = [], []
    harden = lambda: hardened.append(1) or (Path(agent.HARDENED).write_text("now") or True)
    run_as = lambda entry, args, timeout=900: enrolled.append(args) or {"state": "sealed"}
    assert agent.vault_keys_order(2, SETTINGS, 21, harden=harden, run_as=run_as) is False   # not done: next round
    assert hardened == [1] and enrolled == []
    # the next round: the beat said space_hardened; the place enrolled, once
    assert agent.vault_keys_order(2, SETTINGS, 21, harden=harden, run_as=run_as) is True
    assert hardened == [1] and len(enrolled) == 1
    args = enrolled[0]
    assert args[:2] == ["vault-keys", "enable"] and "--settings-file" in args
    assert SETTINGS["token"] not in " ".join(args), "never on a command line"
    settings_file = Path(args[args.index("--settings-file") + 1])
    assert not settings_file.exists(), "the settings never stay on the disk"


def test_the_order_never_enrolls_twice_whatever_happened(place):
    agent, home, tmp = place
    Path(agent.HARDENED).write_text("done")
    enrolled = []

    def run_as(entry, args, timeout=900):
        enrolled.append(args)
        written = Path(args[args.index("--settings-file") + 1])
        assert json.loads(written.read_text()) == SETTINGS
        assert oct(written.stat().st_mode & 0o777) == "0o600"
        raise agent.SeatError("vault-keys enable: the key service refused")

    assert agent.vault_keys_order(2, SETTINGS, 21, run_as=run_as) is True   # done: told to the guichet
    assert agent.vault_keys_order(2, SETTINGS, 21, run_as=run_as) is True   # the same order again: nothing run
    assert len(enrolled) == 1
    assert "21" in Path(agent.VAULT_TRIED).read_text().split()
    # what the beat tells the guichet: the place's own note (the installer writes it), else the agent's
    assert "refused" in agent.vault_failed(str(home))


def test_a_hardening_that_fails_ends_the_order_and_says_so(place):
    agent, home, tmp = place
    enrolled = []
    assert agent.vault_keys_order(2, SETTINGS, 22, harden=lambda: False,
                                  run_as=lambda e, a, timeout=900: enrolled.append(a)) is True
    assert enrolled == [] and "hardening" in agent.vault_failed(str(home))


class _Bridge(http.server.BaseHTTPRequestHandler):
    answer = {}

    def do_GET(self):
        body = json.dumps(self.answer).encode()
        self.send_response(200 if self.path == "/health" else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def test_the_beat_says_whether_each_vault_is_open_closed_or_failed(tmp_path):
    agent = _seat_agent()
    server = http.server.HTTPServer(("127.0.0.1", 0), _Bridge)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        home = tmp_path / "bip"
        data = home / ".local" / "share" / "bipagents"
        data.mkdir(parents=True)
        (home / ".config" / "bipagents").mkdir(parents=True)
        (home / ".config" / "bipagents" / "bridge.toml").write_text(
            f'bridge_key = "k"\nhost = "127.0.0.1"\nport = {server.server_port}\ndata_dir = "{data}"\n')
        _Bridge.answer = {"ok": True, "vault": "locked", "vault_reason": "unreachable"}
        assert agent.vault_state(str(home)) == {}, "not sealed: the bridge isn't even asked"
        (data / "keys.sealed.json").write_text("{}")
        assert agent.vault_state(str(home)) == {"vault": "locked", "vault_reason": "unreachable"}
        _Bridge.answer = {"ok": True, "vault": "open"}
        assert agent.vault_state(str(home)) == {"vault": "open"}
        _Bridge.answer = {"ok": True, "vault": "<script>", "vault_reason": "x" * 500}
        assert agent.vault_state(str(home)) == {"vault": "sealed"}, "an odd answer: sealed, nothing of it repeated"
        _Bridge.answer = {"ok": True, "vault": "locked", "vault_reason": "x" * 500}
        assert agent.vault_state(str(home)) == {"vault": "locked", "vault_reason": "x" * 120}
    finally:
        server.shutdown()
    # the bridge down: sealed all the same (second review, N3: never taken for a place whose sealing failed)
    assert agent.vault_state(str(home)) == {"vault": "sealed"}
    state = home / ".local" / "state" / "bipagents" / "vault-keys.json"
    state.parent.mkdir(parents=True)
    assert agent.vault_failed(str(home)) is None
    state.write_text(json.dumps({"state": "failed", "error": "the key service refused: HTTP 403", "at": 1.0}))
    assert agent.vault_failed(str(home)) == "the key service refused: HTTP 403"
    state.write_text(json.dumps({"state": "sealed", "at": 2.0}))
    assert agent.vault_failed(str(home)) is None


def test_health_adds_the_vault_only_for_places_that_have_one(tmp_path, monkeypatch):
    agent = _seat_agent()
    homes = {"bip": tmp_path / "bip", "bip2": tmp_path / "bip2"}
    for home in homes.values():
        home.mkdir()

    def entry(name):
        if name not in homes:
            raise KeyError(name)
        return type("Entry", (), {"pw_dir": str(homes[name]), "pw_uid": os.getuid()})

    monkeypatch.setattr(agent.pwd, "getpwnam", entry)
    monkeypatch.setattr(agent, "door_open", lambda port: True)
    monkeypatch.setattr(agent, "running", lambda uid, words: True)
    monkeypatch.setattr(agent, "vault_state", lambda home: {"vault": "open"} if home.endswith("bip2") else {})
    monkeypatch.setattr(agent, "vault_failed", lambda home: "hardening failed" if home.endswith("/bip") else None)
    seats = agent.health()
    assert "vault" not in seats["1"] and seats["1"]["vault_failed"] == "hardening failed"
    assert seats["2"]["vault"] == "open" and "vault_failed" not in seats["2"]


def test_every_beat_says_which_vault_orders_this_seat_agent_does(tmp_path):
    # F2 (final review of 20/11): the guichet orders vault_keys only to a server whose beat says a seat agent that notes
    # each order's outcome and cites it in its beats (870bc5931, `VAULT_AGENT` 3); an older one says nothing, and a
    # wave back to one stops saying it
    agent = _seat_agent()
    meminfo = tmp_path / "meminfo"
    meminfo.write_text("MemTotal:        8000000 kB\nMemAvailable:    3000000 kB\n")
    numbers = agent.vitals(str(meminfo), str(tmp_path), str(tmp_path / "up"), str(tmp_path / "hardened"))
    assert agent.VAULT_AGENT == 3
    assert numbers["vault_agent"] == 3
    assert json.loads(json.dumps(numbers))["vault_agent"] == 3


def _sealed_home(root, name, url, sealed=True):
    home = root / name
    data = home / ".local" / "share" / "hermes-bridge"
    data.mkdir(parents=True)
    (home / ".config" / "bipagents").mkdir(parents=True)
    (home / ".config" / "bipagents" / "bridge.toml").write_text(f'bridge_key = "k"\ndata_dir = "{data}"\n')
    if sealed:
        (data / "keys.sealed.json").write_text("{}")
    service = home / ".local" / "share" / "bipagents" / "space" / "keyservice.json"
    service.parent.mkdir(parents=True)
    service.write_text(json.dumps({"url": url, "token": "t" * 43}))
    return home


def test_a_planned_reboot_waits_while_the_key_service_of_a_sealed_place_does_not_answer(tmp_path, monkeypatch):
    # Alex 21/11: a sealed place is never restarted at night while the key service doesn't answer (its vault would
    # stay closed until it answers again): the night's reboot (unattended-upgrades' `shutdown -r 00:xx`) is called
    # off, the reboot still required, so the next night tries again
    agent = _seat_agent()
    homes = {"bip": _sealed_home(tmp_path, "bip", "https://keys.example"),
             "bip2": _sealed_home(tmp_path, "bip2", "https://keys.example", sealed=False)}

    def entry(name):
        if name not in homes:
            raise KeyError(name)
        return type("Entry", (), {"pw_dir": str(homes[name]), "pw_uid": os.getuid()})

    monkeypatch.setattr(agent.pwd, "getpwnam", entry)
    monkeypatch.setattr(agent, "KEY_SERVICES", ("https://keys.example",))
    monkeypatch.setattr(agent, "REBOOT_HELD", str(tmp_path / "reboot-held.json"))
    assert agent.sealed_key_services() == {"https://keys.example"}, "the sealed places' only"
    scheduled = tmp_path / "scheduled"
    asked, cancelled = [], []
    answers = {"https://keys.example": False}

    def answer(url):
        asked.append(url)
        return answers[url]

    def hold(**kw):
        return agent.hold_reboot(scheduled=str(scheduled), answers=answer, cancel=lambda: cancelled.append(1), **kw)

    # nothing scheduled: nobody asked
    assert hold() is False and asked == [] and cancelled == []
    # a reboot scheduled, the key service silent: called off
    scheduled.write_text("USEC=1700000000000000\nWARN_WALL=1\nMODE=reboot\n")
    assert hold() is True and cancelled == [1]
    # it answers: the reboot goes
    answers["https://keys.example"] = True
    assert hold() is False and cancelled == [1]
    # a power-off (Kerfy's own, by hand) is never touched
    answers["https://keys.example"] = False
    scheduled.write_text("USEC=1700000000000000\nMODE=poweroff\n")
    assert hold() is False and cancelled == [1]
    # no sealed place on the server: nothing asked, nothing held
    scheduled.write_text("USEC=1700000000000000\nMODE=reboot\n")
    homes["bip"] = _sealed_home(tmp_path, "bip3", "https://keys.example", sealed=False)
    asked.clear()
    assert hold() is False and asked == [] and cancelled == [1]


def test_the_key_service_answers_only_with_its_health(tmp_path):
    agent = _seat_agent()

    class Health(http.server.BaseHTTPRequestHandler):
        status = 200

        def do_GET(self):
            self.send_response(Health.status if self.path == "/health" else 404)
            self.end_headers()
            self.wfile.write(b'{"ok":true}')

        def log_message(self, *a):
            pass

    server = http.server.HTTPServer(("127.0.0.1", 0), Health)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        url = "http://127.0.0.1:%d" % server.server_port
        assert agent.key_service_answers(url) is True
        Health.status = 503
        assert agent.key_service_answers(url) is False
    finally:
        server.shutdown()
    assert agent.key_service_answers(url, timeout=1) is False, "nobody listening"


def test_a_vault_keys_order_is_done_only_in_the_server_s_night(tmp_path, monkeypatch):
    # Alex 21/11: sealing restarts the place's bridge (and the first time hardens the server): only at night, like the
    # night's reboot. The order sent in the evening (or any time) waits, served again each round, valid two days.
    agent = _seat_agent()
    at = lambda hour, minute=0: time.struct_time((2026, 11, 21, hour, minute, 0, 5, 325, 0))
    monkeypatch.setattr(agent, "VAULT_ANYTIME", str(tmp_path / "vault-keys-anytime"))
    assert [h for h in range(24) if agent.vault_night(clock=lambda h=h: at(h))] == [1, 2, 3, 4]
    assert agent.vault_night(clock=lambda: at(4, 59)) and not agent.vault_night(clock=lambda: at(5, 0))
    assert not agent.vault_night(clock=lambda: at(0, 30)), "never during the night's reboot (00:00-00:44)"
    # a lab says « any time » by a file of root's
    (tmp_path / "vault-keys-anytime").write_text("")
    assert agent.vault_night(clock=lambda: at(15))


def test_the_round_leaves_a_vault_keys_order_for_the_night(tmp_path, monkeypatch):
    agent = _seat_agent()
    monkeypatch.setattr(agent, "VAULT_TRIED", str(tmp_path / "vault-keys-tried"))
    seen = []
    monkeypatch.setattr(agent, "vault_keys_order", lambda *a, **k: seen.append(a) or True)
    body = {"action": "vault_keys", "seat": 2, "vault_keys": SETTINGS}
    monkeypatch.setattr(agent, "vault_night", lambda clock=None: False)
    assert agent.vault_order_round(body, 21) is False and seen == [], "held: neither done nor tried"
    monkeypatch.setattr(agent, "vault_night", lambda clock=None: True)
    assert agent.vault_order_round(body, 21) is True and len(seen) == 1



def test_a_vault_keys_order_held_for_the_night_is_said_once_per_order_and_night(tmp_path, monkeypatch):
    # review 3 of 21/11: the rounds run every 2 min; « held until the night » was written at each one, all day long
    agent = _seat_agent()
    monkeypatch.setattr(agent, "VAULT_TRIED", str(tmp_path / "vault-keys-tried"))
    monkeypatch.setattr(agent, "VAULT_ANYTIME", str(tmp_path / "vault-keys-anytime"))
    monkeypatch.setattr(agent, "vault_keys_order", lambda *a, **k: True)
    said = []
    monkeypatch.setattr(agent, "log", said.append)
    at = lambda day, hour: time.struct_time((2026, 11, day, hour, 0, 0, 5, 325, 0))
    held = lambda: [line for line in said if "held until the night" in line]
    body = {"action": "vault_keys", "seat": 2, "vault_keys": SETTINGS}
    night = agent.vault_night
    monkeypatch.setattr(agent, "vault_night", lambda clock=None: False)
    for _ in range(3):   # three rounds now
        assert agent.vault_order_round(body, 20) is False
    assert len(held()) == 1, said
    monkeypatch.setattr(agent, "vault_night", night)
    said.clear()
    for hour in (15, 16, 17, 23):   # sent in the afternoon, served again at each round
        assert agent.vault_order_round(body, 21, clock=lambda h=hour: at(21, h)) is False
    assert len(held()) == 1, said
    assert agent.vault_order_round({**body, "seat": 3}, 22, clock=lambda: at(21, 18)) is False
    assert len(held()) == 2, "another order: said once too"
    # after midnight, still the same night's wait (until 01:00): nothing more
    assert agent.vault_order_round(body, 21, clock=lambda: at(22, 0)) is False
    assert len(held()) == 2, said
    assert agent.vault_order_round(body, 21, clock=lambda: at(22, 2)) is True, "done at night"
    # still waiting a day later (the place was moving that night, say): said once for that night's wait
    for hour in (14, 15):
        assert agent.vault_order_round(body, 21, clock=lambda h=hour: at(22, h)) is False
    assert len(held()) == 3, said
    # its note can't be written (a full disk): said each time rather than never, the round goes on
    (tmp_path / "a-file").write_text("")
    monkeypatch.setattr(agent, "VAULT_TRIED", str(tmp_path / "a-file" / "vault-keys-tried"))
    for hour in (16, 17):
        assert agent.vault_order_round(body, 21, clock=lambda h=hour: at(22, h)) is False
    assert len(held()) == 5, said

def test_a_reboot_waits_three_nights_at_most_then_goes_and_the_beat_says_so(tmp_path, monkeypatch):
    # review 2 of 21/11: never a server kept from its kernel's reboot for ever; the guichet is told (vitals)
    agent = _seat_agent()
    homes = {"bip": _sealed_home(tmp_path, "bip", "https://keys.example")}
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda name: type("E", (), {"pw_dir": str(homes[name]),
                                                                            "pw_uid": os.getuid()})
                        if name in homes else (_ for _ in ()).throw(KeyError(name)))
    monkeypatch.setattr(agent, "KEY_SERVICES", ("https://keys.example",))
    held = tmp_path / "reboot-held.json"
    monkeypatch.setattr(agent, "REBOOT_HELD", str(held))
    scheduled = tmp_path / "scheduled"
    cancelled = []

    def night(day):
        scheduled.write_text("USEC=1\nMODE=reboot\n")
        return agent.hold_reboot(scheduled=str(scheduled), answers=lambda url: False,
                                 cancel=lambda: cancelled.append(day), night=day)

    assert [night(d) for d in ("2026-11-21", "2026-11-22", "2026-11-23")] == [True, True, True]
    assert agent.reboot_held_nights(today="2026-11-23") == 3
    assert night("2026-11-24") is False, "a fourth night: the reboot goes"
    assert cancelled == ["2026-11-21", "2026-11-22", "2026-11-23"]
    assert agent.reboot_held_nights(today="2026-11-24") == 3, "said in the beat until it answers again"
    # the same night asked again: one night only
    held.unlink()
    assert night("2026-11-25") and night("2026-11-25") and agent.reboot_held_nights(today="2026-11-25") == 1
    # it answers: the count starts again
    scheduled.write_text("USEC=1\nMODE=reboot\n")
    assert agent.hold_reboot(scheduled=str(scheduled), answers=lambda url: True, cancel=lambda: None,
                             night="2026-11-26") is False
    assert agent.reboot_held_nights(today="2026-11-26") == 0
    # a night skipped (no reboot asked): the next hold counts from one again
    night("2026-11-27")
    night("2026-11-29")
    assert agent.reboot_held_nights(today="2026-11-29") == 1


def test_only_kerfy_s_key_service_holds_a_reboot(tmp_path, monkeypatch):
    # review 2 of 21/11: keyservice.json is the place's own (its account writes it): its url never keeps the server
    # from rebooting unless it is the key service the offer uses
    agent = _seat_agent()
    homes = {"bip": _sealed_home(tmp_path, "bip", "https://somewhere.example")}
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda name: type("E", (), {"pw_dir": str(homes[name]),
                                                                            "pw_uid": os.getuid()})
                        if name in homes else (_ for _ in ()).throw(KeyError(name)))
    monkeypatch.setattr(agent, "REBOOT_HELD", str(tmp_path / "reboot-held.json"))
    assert "https://keys.bipagents.com" in agent.KEY_SERVICES
    assert agent.sealed_key_services() == set()
    scheduled = tmp_path / "scheduled"
    scheduled.write_text("MODE=reboot\n")
    asked = []
    assert agent.hold_reboot(scheduled=str(scheduled), answers=lambda url: asked.append(url) or False,
                             cancel=lambda: asked.append("cancel"), night="2026-11-21") is False
    assert asked == []


def test_a_non_http_answer_never_stops_the_seat_agent(tmp_path):
    # review 2 of 21/11: http.client's errors are no OSError
    agent = _seat_agent()
    server = socket.socket()
    server.bind(("127.0.0.1", 0))
    server.listen(5)

    def garbage():
        for _ in range(4):
            try:
                conn, _ = server.accept()
            except OSError:
                return
            conn.recv(4096)
            conn.sendall(b"not http at all\r\n\r\n")
            conn.close()

    threading.Thread(target=garbage, daemon=True).start()
    port = server.getsockname()[1]
    try:
        assert agent.key_service_answers("http://127.0.0.1:%d" % port, timeout=3) is False
        home = tmp_path / "bip"
        data = home / ".local" / "share" / "bipagents"
        data.mkdir(parents=True)
        (home / ".config" / "bipagents").mkdir(parents=True)
        (home / ".config" / "bipagents" / "bridge.toml").write_text(
            f'bridge_key = "k"\nhost = "127.0.0.1"\nport = {port}\ndata_dir = "{data}"\n')
        (data / "keys.sealed.json").write_text("{}")
        assert agent.vault_state(str(home)) == {"vault": "sealed"}
    finally:
        server.close()


def test_space_order_uses_existing_grant_once_and_never_uses_another_install(place, monkeypatch):
    agent, home, tmp = place
    Path(agent.HARDENED).touch()
    calls = []
    monkeypatch.setattr(agent, "vault_key_service", lambda _: "a" * 64)
    monkeypatch.setattr(agent, "vault_state", lambda _: {"vault": "open"})
    run_as = lambda entry, args, timeout: calls.append(args)
    for order, expected in [(40, "b"), (41, "a"), (41, "a")]:
        assert agent.vault_keys_order(2, {"encrypt_space": expected * 64}, order, run_as=run_as)
    assert calls == [["encrypt", "--enrolled", "a" * 64]]
    assert agent.vault_outcome(41)["sealed"]


def test_seat_reads_fixed_encrypted_roots_and_never_follows_the_home_link(place):
    agent, home, tmp = place
    root = home / agent.SPACE_ROOT
    (root / "open/config").mkdir(parents=True)
    (root / "space.json").write_text('{"enabled":true}')
    fake = tmp / "outside"
    fake.mkdir()
    (fake / "bridge.toml").write_text("port=1")
    (home / ".config").mkdir()
    (home / ".config/bipagents").symlink_to(fake)
    (root / "open/config/bridge.toml").write_text("port=2")
    assert agent.home_read(str(home), agent.BRIDGE_TOML) is None
    (root / "open/.bipagents-space").touch()
    assert agent.home_toml(str(home), agent.BRIDGE_TOML)["port"] == 2
    assert agent.space_encryption(str(home)) == "encrypted"
    (root / "open/data/spaces/member/profiles").mkdir(parents=True)
    assert agent.own_spaces(str(home)) == 1
    (root / "open/.bipagents-space").unlink()
    assert agent.own_spaces(str(home)) == 0


def test_seat_distinguishes_cleanup_and_service_recovery_from_a_partial_switch(place):
    agent, home, _ = place
    root = home / agent.SPACE_ROOT
    (root / "rollback").mkdir(parents=True)
    (root / "space.json").write_text('{"enabled":true}')
    assert agent.space_encryption(str(home)) == "incomplete"
    (root / "space.json").write_text('{"enabled":true,"reopen_proof":{"originals":"test","binding":"test"}}')
    assert agent.space_encryption(str(home)) == "cleanup_pending"
    (root / "encryption-services-failed").touch()
    assert agent.space_encryption(str(home)) == "service_failed"
