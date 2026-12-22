"""Offline space enable and rollback with a simulated user manager and bridge.
Only previously active producers resume, and only if the directory switch is safe."""
import json
import sqlite3
import subprocess
from pathlib import Path

import pytest

from bipinstall import cloud, space

ROOT = Path(__file__).resolve().parents[2]


def _units(home: Path, names):
    folder = home / ".config" / "systemd" / "user"
    folder.mkdir(parents=True, exist_ok=True)
    for name in names:
        (folder / name).write_text("[Service]\n")


def test_the_services_holding_someone_s_data_wait_for_the_open_folder(tmp_path):
    _units(tmp_path, ["hermes-gateway.service", "bipagents-bridge.service", "bipagents-pocket.service",
                      "bipagents-backup.service", "bipagents-backup.timer", "bipagents-refresh-browser.service",
                      "bipagents-update.service"])
    quadlets = tmp_path / ".config" / "containers" / "systemd"
    quadlets.mkdir(parents=True)
    (quadlets / "bipagents-browser-vie.container").write_text("[Container]\n")
    gated = space.gated_units(tmp_path)
    assert gated == ["bipagents-backup.service", "bipagents-browser-vie.service", "bipagents-refresh-browser.service",
                     "bipagents-update.service", "hermes-gateway.service"]
    assert "bipagents-bridge.service" not in gated and "bipagents-pocket.service" not in gated
    assert space.started_units(gated) == ["hermes-gateway.service"]
    written = space.write_drop_ins(gated, tmp_path / "space", tmp_path)
    text = written[0].read_text()
    assert f"ConditionPathExists={tmp_path / 'space' / 'open' / '.bipagents-space'}" in text
    assert space.remove_drop_ins(written) == []
    assert not list((tmp_path / ".config" / "systemd" / "user").glob("*.d"))


def test_the_key_service_token_is_the_setup_s_own_never_the_backups(tmp_path, monkeypatch):
    """Audit 2026-10-27, 17: the key service's token stays in clear beside the encrypted folder; it is a token of its
    own (the setup's keys.token), never the backups' one, which opens the place's backups and mailboxes."""
    monkeypatch.delenv("BIPAGENTS_KEYS_URL", raising=False)
    monkeypatch.delenv("BIPAGENTS_KEYS_TOKEN", raising=False)
    config = tmp_path / ".config" / "bipagents"
    config.mkdir(parents=True)
    (config / "backup.json").write_text(json.dumps({"url": "https://g", "token": "place-token-0123456789"}))
    (config / "keys.json").write_text(json.dumps({"url": "https://keys.example", "grant": "{}", "signature": "c2ln"}))
    found = space.key_service(None, tmp_path)
    assert found["BIPAGENTS_KEYS_TOKEN"] == ""   # no fallback to the backups' token: encrypt refuses
    (config / "keys.json").write_text(json.dumps({"url": "https://keys.example", "grant": "{}", "signature": "c2ln",
                                                  "token": "keys-token-0123456789"}))
    found = space.key_service(None, tmp_path)
    assert found == {"BIPAGENTS_KEYS_URL": "https://keys.example", "BIPAGENTS_KEYS_TOKEN": "keys-token-0123456789",
                     "BIPAGENTS_KEYS_GRANT": "{}", "BIPAGENTS_KEYS_SIGNATURE": "c2ln"}
    assert space.key_service("https://other", tmp_path)["BIPAGENTS_KEYS_URL"] == "https://other"


def test_encrypt_refuses_without_a_key_service_token_of_its_own(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(space, "missing_tools", lambda: None)
    monkeypatch.setenv("BIPAGENTS_KEYS_URL", "https://keys.example")
    monkeypatch.delenv("BIPAGENTS_KEYS_TOKEN", raising=False)
    config = tmp_path / ".config" / "bipagents"
    config.mkdir(parents=True)
    (config / "bridge.toml").write_text("cloud = true\n")
    (config / "backup.json").write_text(json.dumps({"url": "https://g", "token": "place-token-0123456789"}))
    said, ran = [], []
    assert space.encrypt(None, say=said.append, runner=lambda *a, **k: ran.append(a)) == 1
    assert ran == [] and "key-service token" in said[-1]


BRIDGE = "bipagents-bridge.service"
GATEWAY = "hermes-gateway.service"
PROJECT = "bipagents-space-work.service"
BACKUP = "bipagents-backup.service"
TIMER = "bipagents-backup.timer"
HOLD = "99-bipagents-space-migration.conf"


class Manager:
    """Only the fake manager and a simulated bridge can run. No host commands."""
    def __init__(self, base):
        self.base = base
        self.calls = []
        self.said = []
        self.units = {BRIDGE: True, GATEWAY: True, BACKUP: False}
        self.loaded = {}
        self.bridge_code = 0
        self.hook = lambda op, names: None
        self.at_copy = lambda: None

    def add(self, name, active=True, *, file=True):
        self.units[name] = active
        if file:
            _units(self.base, [name])

    def run(self, args, env=None):
        self.calls.append((list(args), env))
        if args[0] == "/bin/bipbridge":
            assert args[1] == "space" and args[2] in ("enable", "rollback")
            if self.bridge_code:
                return subprocess.CompletedProcess(args, self.bridge_code, "", "everything is as before")
            root = self.base / space.SPACE
            marker = root / "open" / space.MARKER
            marker.parent.mkdir(parents=True, exist_ok=True)
            enable = args[2] == "enable"
            marker.touch()
            self.at_copy()
            if not enable:
                marker.unlink()
                (root / "rollback").rmdir()
            started = [args[i + 1] for i, arg in enumerate(args) if arg == "--unit"]
            (root / "space.json").write_text(json.dumps({"enabled": enable, "units": started}))
            return subprocess.CompletedProcess(args, 0, json.dumps({"state": "on" if enable else "off"}), "")
        assert args[:2] == ["systemctl", "--user"] and env is None
        op = args[2]
        names = [a for a in args[3:] if not a.startswith("-")]
        override = self.hook(op, names)
        if override is not None:
            return override
        out = ""
        if op == "list-units":
            out = "".join(f"{u} loaded {'active running' if a else 'inactive dead'} Test\n"
                          for u, a in self.units.items())
        elif op == "show":
            name, = names
            if name == "bipagents-space-open.service":
                return subprocess.CompletedProcess(args, 0, "Transient=yes", "")
            active = self.units[name]
            agent = name.removeprefix("bipagents-space-").removesuffix(".service")
            description = f"BipAgents space of {agent} (Hermes gateway)"
            sub = ("waiting" if name.endswith(".timer") else "running") if active else "dead"
            out = (f"Id={name}\nDescription={description}\nLoadState=loaded\nActiveState={'active' if active else 'inactive'}\n"
                   f"SubState={sub}\nJob=\nMainPID={int(active)}\nControlPID=0\nKillMode=control-group\n"
                   f"DropInPaths={' '.join(self.loaded.get(name, {}))}\n")
        elif op == "daemon-reload":
            self.loaded = {u: {str(p): p.read_text() for p in sorted((space.units_dir() / (u + ".d")).glob("*.conf"))}
                           for u in self.units}
        elif op in ("start", "stop"):
            for name in names:
                assert name in self.units
                if op == "start" and any("ConditionPathExists=!/" in v for v in self.loaded.get(name, {}).values()):
                    continue
                self.units[name] = op == "start"
        else:
            pytest.fail(f"unexpected manager action {op}")
        return subprocess.CompletedProcess(args, 0, out, "")

    def encrypt(self):
        return space.encrypt(None, say=self.said.append, runner=self.run)

    @property
    def commands(self):
        return [args for args, env in self.calls]

    @property
    def migrations(self):
        return [args for args in self.commands if args[0] == "/bin/bipbridge"]


@pytest.fixture
def manager(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    monkeypatch.setattr(space, "missing_tools", lambda: None)
    monkeypatch.setattr(space, "bridge_command", lambda base=None: ["/bin/bipbridge"])
    monkeypatch.setenv("BIPAGENTS_KEYS_URL", "https://keys.example")
    monkeypatch.setenv("BIPAGENTS_KEYS_TOKEN", "place-token-0123456789")
    config = tmp_path / ".config/bipagents"
    config.mkdir(parents=True)
    (config / "bridge.toml").write_text(f'cloud = true\ndata_dir = "{tmp_path / space.SPACE.parent}"\n')
    monkeypatch.setattr(space.shutil, "which", lambda _: None)
    m = Manager(tmp_path)
    _units(tmp_path, m.units)
    monkeypatch.setattr(space, "run", m.run)
    monkeypatch.setattr(subprocess, "run", lambda *a, **k: pytest.fail("no external commands"))
    return m


def test_encrypt_stops_everything_has_the_bridge_do_it_and_starts_again(manager):
    before = manager.units.copy()
    assert manager.encrypt() == 0
    command, = manager.migrations
    assert command[:3] == ["/bin/bipbridge", "space", "enable"]
    assert command[-2:] == ["--unit", GATEWAY]
    assert "place-token-0123456789" not in " ".join(command)
    assert manager.calls[manager.commands.index(command)][1]["BIPAGENTS_KEYS_TOKEN"] == "place-token-0123456789"
    assert manager.units == before
    assert (space.units_dir() / (GATEWAY + ".d") / space.DROP_IN).exists()


def test_a_failure_removes_the_drop_ins_and_starts_everything_as_before(manager):
    manager.bridge_code = 1
    before = manager.units.copy()
    assert manager.encrypt() == 1
    assert not (space.units_dir() / (GATEWAY + ".d")).exists()
    assert manager.units == before
    assert "bridge enable failed (exit 1)" in manager.said[-1]


def test_the_offer_s_setup_turns_it_on_per_place(tmp_path):
    base = {"v": 1, "pair": "A" * 43, "backup": {"url": "https://g.example", "token": "t" * 32}}
    keys = {"url": "https://keys.example", "grant": "{}", "signature": "c2ln", "token": "k" * 43}
    path = tmp_path / "cloud.json"
    path.write_text(json.dumps(base))
    assert cloud.read(path).keys is None   # off unless the guichet asks
    path.write_text(json.dumps({**base, "keys": keys}))
    assert cloud.read(path).keys == keys
    for wrong in ({"url": "http://keys.example", "grant": "{}", "signature": "s", "token": "k" * 43},
                  {"url": "https://k"}, "x",
                  # an older guichet's setup, without a token of its own: encryption refused, never the backups'
                  {"url": "https://keys.example", "grant": "{}", "signature": "c2ln"},
                  dict(keys, token="short"), dict(keys, token="t" * 32)):
        path.write_text(json.dumps({**base, "keys": wrong}))
        with pytest.raises(cloud.CloudError):
            cloud.read(path)
    path.write_text(json.dumps({"v": 1, "pair": "A" * 43, "keys": keys}))   # its token is its own: backups apart
    assert cloud.read(path).keys == keys


def test_the_hardening_script_is_ascii_and_valid_bash():
    path = ROOT / "installer" / "cloud" / "space-hardening.sh"
    text = path.read_text(encoding="utf-8")
    assert text.isascii() and subprocess.run(["bash", "-n", str(path)]).returncode == 0
    assert "Storage=none" in text and "Storage=volatile" in text and "/dev/urandom swap" in text


@pytest.mark.parametrize("record,coexist", [(True, False), (False, True)])
def test_personal_hermes_is_refused_before_any_service_change(tmp_path, monkeypatch, record, coexist):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(space, "missing_tools", lambda: None)
    monkeypatch.setattr(space, "key_service", lambda *_: pytest.fail("must refuse before reading credentials"))
    config = tmp_path / ".config/bipagents"
    config.mkdir(parents=True)
    (config / "bridge.toml").write_text(f"[hermes]\ncoexist_hermes = {str(coexist).lower()}\n")
    if record:
        (config / "existing-hermes.json").write_text('{"preexisting":true}')
    _units(tmp_path, ["hermes-gateway.service"])
    said = []
    assert space.encrypt(None, say=said.append, runner=lambda *_: pytest.fail("no service calls")) == 1
    assert "Hermes" in said[-1]
    assert not list(space.units_dir().glob("*.d"))
    assert not (tmp_path / space.SPACE).exists()


def test_producers_stay_stopped_even_after_the_marker_appears(manager):
    m = manager
    for name in [PROJECT, TIMER, "bipagents-refresh-browser.timer", "bipagents-update.timer"]:
        m.add(name)
    m.add("bipagents-space-asleep.service", False)
    m.add("bipagents-hermes.service", False)
    m.add("bipagents-backup-check.service", False)
    m.add("bipagents-update.service", False)
    m.add("bipagents-refresh-browser.service", False)
    m.add("bipagents-browser-vie.service", file=False)
    quadlets = m.base / ".config/containers/systemd"
    quadlets.mkdir(parents=True)
    (quadlets / "bipagents-browser-vie.container").touch()
    protected = set(m.units)
    for name in ["personal.timer", "personal.service", "bipagents-pocket.service"]:
        m.add(name)
    before = m.units.copy()

    def attempt_restart():
        assert not any(m.units[n] for n in protected)
        for n in protected:
            m.run(["systemctl", "--user", "start", n])
            assert not m.units[n], n
        assert all(m.units[n] for n in set(m.units) - protected)

    m.at_copy = attempt_restart
    assert m.encrypt() == 0
    assert m.units == before
    assert not list(space.units_dir().glob("*.d/" + HOLD))
    cmd, = m.migrations
    assert {cmd[i + 1] for i, v in enumerate(cmd) if v == "--unit"} == {GATEWAY, PROJECT}
    assert (space.units_dir() / (PROJECT + ".d") / space.DROP_IN).exists()
    assert not (space.units_dir() / (TIMER + ".d")).exists()
    stops = [args[3:] for args in m.commands if args[2] == "stop"]
    assert TIMER in stops[0] and BRIDGE not in stops[0]
    assert all(n in protected for stop in stops for n in stop)


@pytest.mark.parametrize("failure", ["list-units", "show", "daemon-reload", "timer", "partial", "oserror",
                                     "still-active", "restarting", "job", "pid", "ignored-hold", "new-unit",
                                     "kill-mode", "missing-gate"])
def test_failed_or_uncertain_stop_never_reaches_the_bridge(manager, failure):
    m = manager
    m.add(PROJECT)
    m.add(TIMER)
    m.add("bipagents-update.timer", False)
    m.units[GATEWAY] = False
    before = m.units.copy()
    fired = False

    def fault(op, names):
        nonlocal fired
        if fired:
            return
        if op == failure or (op == "stop" and TIMER in names and failure == "timer"):
            fired = True
            return subprocess.CompletedProcess([], 1, "", "failed")
        if op == "stop" and BRIDGE in names and failure in ("partial", "oserror", "still-active"):
            fired = True
            m.units[BRIDGE] = False
            if failure == "oserror":
                raise OSError("manager lost")
            return subprocess.CompletedProcess([], int(failure == "partial"), "", "")
        if not m.units[BRIDGE] and op == "show" and names == [PROJECT] and failure != "new-unit":
            fired = True
            out = (f"Id={PROJECT}\nDescription=BipAgents space of work (Hermes gateway)\n"
                   "LoadState=loaded\nActiveState=inactive\nSubState=dead\nJob=\n"
                   f"MainPID=0\nControlPID=0\nKillMode=control-group\nDropInPaths={' '.join(m.loaded[PROJECT])}\n")
            changes = {"kill-mode": ("control-group", "process"), "missing-gate": (space.DROP_IN, "other.conf"),
                       "restarting": ("dead", "auto-restart"), "job": ("Job=", "Job=12"),
                       "pid": ("MainPID=0", "MainPID=82"), "ignored-hold": (HOLD, "unrelated.conf")}
            return subprocess.CompletedProcess([], 0, out.replace(*changes[failure]), "")
        if not m.units[BRIDGE] and op == "list-units" and failure == "new-unit":
            fired = True
            m.add("bipagents-space-new.service", file=False)

    m.hook = fault
    assert m.encrypt() == 1
    assert fired and not m.migrations
    assert all(m.units[n] == a for n, a in before.items())
    assert not list(space.units_dir().glob("*.d/*.conf"))
    assert not any("Your space is encrypted" in s for s in m.said)


@pytest.mark.parametrize("failure", ["start", "skipped", "reload"])
def test_incomplete_recovery_does_not_claim_success_or_undo_encryption(manager, failure, monkeypatch):
    m = manager
    m.add(TIMER)

    def fault(op, names):
        if not m.migrations:
            return
        if (op == "start" and BRIDGE in names and failure in ("start", "skipped")) or (
                op == "daemon-reload" and failure == "reload"):
            return subprocess.CompletedProcess([], int(failure != "skipped"), "", "")

    m.hook = fault
    assert m.encrypt() == 1
    assert len(m.migrations) == 1
    assert (space.units_dir() / (GATEWAY + ".d") / space.DROP_IN).exists()
    assert not any("Your space is encrypted" in s for s in m.said)
    if failure != "reload":
        assert m.units[GATEWAY] and m.units[TIMER]
    monkeypatch.setattr(space, "encrypt", lambda *args, **kwargs: 1)
    assert space.offered() == "service_failed"
    assert "service" in m.said[-1].lower()
    assert (m.base / space.SPACE / "encryption-services-failed").is_file()


def test_failure_preserves_existing_gates_and_never_resurrects_a_disabled_gateway(manager):
    m = manager
    m.units[GATEWAY] = False
    m.add(TIMER)
    m.add(PROJECT)
    m.add("bipagents-update.timer", False)
    before = m.units.copy()
    old = space.write_drop_ins([BACKUP, "personal.service"], m.base / space.SPACE)
    m.bridge_code = 1
    assert m.encrypt() == 1
    assert m.migrations and m.units == before
    assert all(p.read_text() == space.drop_in(m.base / space.SPACE) for p in old)
    assert not list(space.units_dir().glob("*.d/" + HOLD))
    assert not any("everything is as before" in s for s in m.said)


@pytest.mark.parametrize("name", ["hermes-gateway-personal.service", "bipagents-space-open.service"])
def test_ambiguous_units_refused_without_any_service_change(manager, name):
    manager.add(name)
    assert manager.encrypt() == 1
    assert all(args[2] in ("show", "list-units") for args in manager.commands)
    assert not list(space.units_dir().glob("*.d"))


def _encrypted(m):
    root = m.base / space.SPACE
    (root / "rollback").mkdir(parents=True)
    (root / "open").mkdir()
    (root / "open" / space.MARKER).touch()
    (root / "space.json").write_text(json.dumps({"enabled": True, "units": [GATEWAY],
                                                 "rollback": str(root / "rollback")}))
    return root


@pytest.mark.parametrize("failure", ["stop", "bridge", "partial", "none"])
def test_rollback_is_refused_before_the_barrier_even_with_a_legacy_bridge(manager, failure, capsys):
    m = manager
    root = _encrypted(m)
    m.add(TIMER)
    m.add(PROJECT)
    m.add("bipagents-space-open.service", file=False)
    m.units[GATEWAY] = False
    before = m.units.copy()
    gate, personal = space.write_drop_ins([PROJECT, "personal.service"], root)
    if failure == "stop":
        m.hook = lambda op, names: subprocess.CompletedProcess([], 1, "", "") if op == "stop" else None
    if failure == "bridge":
        m.bridge_code = 1
    if failure == "partial":
        (root / "rollback" / "state").mkdir()
        (root / "open" / space.MARKER).unlink()
        (root / "locked.json").write_text("{}")
    assert space.main(["rollback"]) == 1
    assert m.calls == [] and m.units == before
    assert gate.exists() and personal.exists() and (root / "rollback").is_dir()
    assert not list(space.units_dir().glob("*.d/" + HOLD))
    assert "rollback refused" in capsys.readouterr().out


@pytest.mark.parametrize("case", ["same-size", "added", "deleted", "wal", "closed", "ambiguous", "invalid"])
def test_late_rollback_leaves_current_and_kept_data_intact(manager, case):
    m = manager
    root = _encrypted(m)
    old = root / "rollback" / "memory"
    old.write_bytes(b"past")
    current = root / "open" / "memory"
    current.write_bytes(old.read_bytes())
    (root / "cipher").mkdir()
    (root / "cipher" / "block").write_bytes(b"ciphertext")
    (root / "share").write_bytes(b"test share")
    link = m.base / ".hermes"
    link.symlink_to(root / "open")
    if case == "same-size":
        current.write_bytes(b"live")
    elif case == "added":
        (root / "open" / "new").write_bytes(b"new")
    elif case == "deleted":
        current.unlink()
    elif case == "closed":
        (root / "open").rename(root / "cipher" / "store")
        (root / "open").mkdir()
        (root / "locked.json").write_text("{}")
    elif case == "ambiguous":
        (root / "space.json").write_text('{"enabled":true,"rollback":"elsewhere"}')
    elif case == "invalid":
        (root / "space.json").write_text("{")

    def snapshot():
        return {p: p.read_bytes() if p.is_file() else None for p in root.rglob("*")}

    writer = None
    try:
        if case == "wal":
            writer = sqlite3.connect(root / "open" / "bridge.db")
            assert writer.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)
            writer.executescript("CREATE TABLE notes(body TEXT); INSERT INTO notes VALUES ('new');")
            assert (root / "open" / "bridge.db-wal").stat().st_size > 0
        before = snapshot()
        assert space.main(["rollback"]) == 1
        assert space._migrate("rollback", m.run, m.said.append) == 1
        assert m.calls == []
        assert link.readlink() == root / "open" and snapshot() == before
        if writer is not None:
            assert writer.execute("SELECT body FROM notes").fetchall() == [("new",)]
    finally:
        if writer is not None:
            writer.close()


@pytest.mark.parametrize("left", ["cipher", "share", "locked.json", "rollback", "open/" + space.MARKER])
def test_failed_undo_keeps_writers_blocked_even_if_settings_are_off(manager, left):
    m = manager

    def interrupted():
        root = m.base / space.SPACE
        (root / "space.json").write_text('{"enabled":false}')
        (root / "open" / space.MARKER).unlink()
        (root / left).symlink_to(root / "missing")
        raise OSError("undo failed")

    m.at_copy = interrupted
    assert m.encrypt() == 1
    assert not m.units[BRIDGE] and not m.units[GATEWAY]
    assert list(space.units_dir().glob("*.d/" + HOLD))
    assert "blocked" in m.said[-1]


def test_keep_is_explicit_and_never_promises_a_restore(manager):
    m = manager
    assert space.encrypt(None, keep_rollback=True, runner=m.run, say=m.said.append) == 0
    assert "--keep-rollback" in m.migrations[0]
    assert "Rollback is disabled" in m.said[-1] and "finish" in m.said[-1]


@pytest.mark.parametrize("case", ["already-on", "coexist", "custom", "unreadable", "personal-rollback"])
def test_unsafe_retries_and_rollback_refused_before_any_changes(manager, case):
    m = manager
    config = m.base / ".config/bipagents/bridge.toml"
    if case == "already-on":
        _encrypted(m)
    elif case == "personal-rollback":
        root = _encrypted(m)
        settings = json.loads((root / "space.json").read_text())
        (root / "space.json").write_text(json.dumps({**settings, "units": ["personal.service"]}))
    elif case == "coexist":
        config.write_text("[hermes]\ncoexist_hermes = true")
    elif case == "custom":
        config.write_text('[spaces]\nstart = "external-launcher"')
    else:
        config.write_text("invalid[")
    assert (space.main(["rollback"]) if case in ("coexist", "personal-rollback") else m.encrypt()) == 1
    assert all(c[2] == "list-units" for c in m.commands)
    assert not list(space.units_dir().glob("*.d"))


@pytest.mark.parametrize("case", ["busy", "unavailable", "conflict", "symlink", "leftover"])
def test_refuse_uncertain_state_without_stopping_or_overwriting_files(manager, case):
    m = manager
    folder = space.units_dir() / (GATEWAY + ".d")
    sentinel = folder / (HOLD if case == "leftover" else space.DROP_IN)
    if case == "busy":
        m.units[BACKUP] = True
    elif case == "unavailable":
        m.hook = lambda op, names: subprocess.CompletedProcess([], 0, "", "") if op == "show" else None
    elif case == "symlink":
        folder.symlink_to(m.base)
    else:
        folder.mkdir()
        sentinel.write_text("unrelated")
    assert m.encrypt() == 1
    assert not m.migrations and all(c[2] not in ("start", "stop") for c in m.commands)
    if case in ("leftover", "conflict"):
        assert sentinel.read_text() == "unrelated"
    assert not (m.base / HOLD).exists()


def test_no_success_on_zero_exit_without_confirmation(manager):
    m = manager

    def no_switch(args, env=None):
        if args[0] == "/bin/bipbridge":
            return subprocess.CompletedProcess(args, 0, '{"state": "on"}', "")
        return m.run(args, env)
    before = m.units.copy()
    assert space.encrypt(None, say=m.said.append, runner=no_switch) == 1
    assert before == m.units and "did not confirm" in m.said[-1]


def test_dont_resume_on_failed_enable_if_the_bridge_left_a_partial_switch(manager):
    m = manager

    def interrupted():
        (m.base / space.SPACE / "rollback").mkdir()
        raise OSError("bridge lost")

    m.at_copy = interrupted
    assert m.encrypt() == 1
    assert not m.units[BRIDGE] and not m.units[GATEWAY]
    assert "blocked" in m.said[-1]
    assert list(space.units_dir().glob("*.d/" + HOLD))


def test_unmanaged_project_unit_is_never_stopped(manager):
    manager.add(PROJECT, file=False)

    def personal(op, names):
        if op == "show" and names == [PROJECT]:
            return subprocess.CompletedProcess([], 0, f"Id={PROJECT}\nDescription=Personal\nLoadState=loaded\n"
                                               "KillMode=control-group\nActiveState=active\nSubState=running\nJob=0", "")

    manager.hook = personal
    assert manager.encrypt() == 1
    assert all(c[2] in ("list-units", "show") for c in manager.commands)
    assert "unrecognised space service" in manager.said[-1]


def test_manager_only_gateway_is_protected_but_inactive_bridge_is_not_started(manager):
    manager.add(PROJECT, file=False)
    manager.units[BRIDGE] = False

    def at_copy():
        assert not manager.units[PROJECT]
        assert any(p.endswith(HOLD) for p in manager.loaded[PROJECT])

    manager.at_copy = at_copy
    assert manager.encrypt() == 0
    assert manager.units[PROJECT] and not manager.units[BRIDGE]
    assert not any(c[2] == "start" and BRIDGE in c for c in manager.commands)


def test_manager_ignoring_the_final_reload_cannot_report_success(manager):
    def stale(op, names):
        if op == "daemon-reload" and manager.migrations:
            return subprocess.CompletedProcess([], 0, "", "")

    manager.hook = stale
    assert manager.encrypt() == 1
    assert "guard still loaded" in manager.said[-1]
    assert "Your space is encrypted" not in manager.said[-1]


def test_a_gateway_that_exits_during_reload_is_restored_before_retry(manager):
    before = manager.units.copy()

    def exit_during_reload(op, names):
        if op == "daemon-reload" and not manager.loaded:
            manager.units[GATEWAY] = False

    manager.hook = exit_during_reload
    assert manager.encrypt() == 1
    assert manager.units == before and not manager.migrations
    assert not list(space.units_dir().glob("*.d/*.conf"))


def test_verify_only_requests_a_reopen_and_never_finishes(tmp_path, monkeypatch):
    commands = []
    monkeypatch.setattr(space, "home", lambda: tmp_path)
    monkeypatch.setattr(space, "bridge_command", lambda: ["bipbridge"])

    def run(args, env):
        commands.append(args)
        return subprocess.CompletedProcess(args, 0, stdout='{"verified":true}', stderr="")

    monkeypatch.setattr(space, "run", run)
    assert space.main(["verify"]) == 0
    assert commands == [["bipbridge", "space", "verify", "--config", str(tmp_path / ".config/bipagents/bridge.toml")]]


def test_offer_reports_plain_failure_but_never_resumes_a_partial_switch(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("BIPAGENTS_SPACE_DIR", raising=False)
    monkeypatch.setattr(space, "encrypt", lambda *args, **kwargs: 1)
    assert space.offered() == "failed"
    assert (tmp_path / space.SPACE / "encryption-failed").is_file()
    (tmp_path / space.SPACE / "rollback").mkdir()
    assert space.offered() == "incomplete"


def test_cleanup_warning_releases_the_units(manager):
    def run(args, env=None):
        result = manager.run(args, env)
        if args[0] == "/bin/bipbridge":
            result.stdout = json.dumps({"state": "on", "cleanup_pending": True})
        return result

    assert space.encrypt(None, say=manager.said.append, runner=run) == 0
    assert manager.units[BRIDGE] and manager.units[GATEWAY]
    assert not list(space.units_dir().glob("*.d/" + HOLD))
    assert any("cleanup" in s for s in manager.said)


def test_stale_bridge_socket_is_removed_but_files_and_links_survive(tmp_path, monkeypatch):
    import socket
    import tempfile
    monkeypatch.setenv("HOME", str(tmp_path))
    config = tmp_path / "bridge.toml"
    config.write_text(f'data_dir="{tmp_path}/data"')
    item = tmp_path / "data/phone-exit/hub.sock"
    item.parent.mkdir(parents=True)
    item.write_text("personal")
    space._remove_bridge_sockets(config)
    assert item.read_text() == "personal"
    item.unlink()
    with tempfile.TemporaryDirectory(dir="/tmp") as folder:
        foreign = Path(folder) / "outside"
        with socket.socket(socket.AF_UNIX) as sock:
            sock.bind(str(foreign))
        item.symlink_to(foreign)
        space._remove_bridge_sockets(config)
        assert item.is_symlink() and foreign.is_socket()
        item.unlink()
    # bound from its own folder: its whole path may be too long for a socket, and /tmp another disk
    monkeypatch.chdir(item.parent)
    with socket.socket(socket.AF_UNIX) as sock:
        sock.bind(item.name)
    space._remove_bridge_sockets(config)
    assert not item.exists()


def test_hosted_podman_volumes_must_be_idle_and_in_the_managed_store(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(space.shutil, "which", lambda _: "podman")
    config = tmp_path / "bridge.toml"
    config.write_text(f'cloud = true\ndata_dir = "{tmp_path / space.SPACE.parent}"\n')
    store = tmp_path / ".local/share/containers/storage/volumes"
    store.mkdir(parents=True)
    (store / "witness").write_text("held")
    answers = {"info": str(store), "ps": "abc123", "inspect": "bind /egress"}

    def runner(args):
        return subprocess.CompletedProcess(args, 0, stdout=answers[args[1]])

    answers["inspect"] = f"bind {tmp_path / space.SPACE.parent}/state"
    with pytest.raises(space.MigrationError, match="still running"):
        space._check_volumes(config, runner)
    answers["ps"] = ""
    space._check_volumes(config, runner)
    answers["info"] = "/another/store"
    with pytest.raises(space.MigrationError, match="unexpected"):
        space._check_volumes(config, runner)
    assert (store / "witness").read_text() == "held"


@pytest.mark.parametrize("failure", [False, True])
def test_buffer_backup_holds_writers_and_resumes_on_error(manager, monkeypatch, failure):
    import hashlib
    from bipinstall import backup, placemove, volumes
    monkeypatch.setattr(space, "run", manager.run)
    monkeypatch.setattr(backup, "settings", lambda _: {"token": "test"})
    monkeypatch.setattr(volumes, "podman", lambda: None)

    def save(*args, complete):
        assert complete and not any(manager.units.values())
        if failure:
            raise backup.BackupError("partial")
        return {"snapshot": "c" * 64, "backed_bytes": 123}

    monkeypatch.setattr(backup, "_backup", save)
    expected = hashlib.sha256(b"test").hexdigest()
    if failure:
        with pytest.raises(backup.BackupError):
            placemove.final_backup(expected)
        assert manager.units[BRIDGE] and manager.units[GATEWAY]
        assert not list(space.units_dir().glob("*.d/" + HOLD))
    else:
        assert placemove.final_backup(expected) == {"backed_up": True, "snapshot": "c" * 64, "bytes": 123}
        assert not any(manager.units.values())
        assert list(space.units_dir().glob("*.d/" + HOLD))
