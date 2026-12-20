"""The place's door out of its agents' MemoryHigh (09/12). Server 1 held two places at their MemoryHigh all day with
their swap full: the bridge was in the same slice, the kernel slowed it with the rest, its TLS door stalled and the
apps said « offline » (the lab: /health hung 3 times out of 3). The bridge now runs in its own user slice
(stack.DOOR_SLICE), kept from reclaim, and the MemoryHigh the agents get sits on the user manager's app.slice and
user.slice, below the slice's own (seat-agent.py `door_settings`)."""
import importlib.util
import pwd
from pathlib import Path

from bipinstall import hermes
from bipinstall.ports import Ports

ROOT = Path(__file__).resolve().parents[2]
MB = 1024 * 1024
VPS1_SWAPS = ("Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n"
              "/swapfile                               file\t\t2097148\t\t0\t\t-2\n"
              "/dev/zram0                              partition\t1955836\t\t0\t\t100\n")


def _seat_agent():
    spec = importlib.util.spec_from_file_location("seat_agent", ROOT / "installer" / "cloud" / "seat-agent.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _install(tmp_path):
    from bipinstall.stack import Install
    return Install(repo=ROOT, home=tmp_path, ports=Ports(9200), tailnet_name=None, lan_address=None)


def test_the_bridge_service_runs_in_the_door_slice_kept_from_reclaim(tmp_path):
    from bipinstall.stack import DOOR_SLICE, bridge_service, door_slice, hermes_service, pocket_service
    inst = _install(tmp_path)
    bridge = bridge_service(inst, "linux")[2]
    assert f"Slice={DOOR_SLICE}\n" in bridge and "MemoryMin=128M\n" in bridge and "MemoryLow=192M\n" in bridge
    assert bridge.index("Slice=") < bridge.index("[Install]")
    path, content = door_slice(inst)
    assert path == tmp_path / ".config" / "systemd" / "user" / "bipagents_door.slice"
    assert "[Slice]\nMemoryMin=128M\nMemoryLow=192M\n" in content
    # nothing else in the door: Hermes and Pocket stay on the agents' side
    for other in (hermes_service(inst, "linux", "/h/hermes", tmp_path / ".hermes")[2], pocket_service(inst, "linux", "fr")[2]):
        assert "Slice=" not in other and "MemoryMin" not in other


def test_an_installed_bridge_moves_to_the_door_at_the_update(tmp_path):
    from bipinstall import migrations
    from bipinstall.stack import DOOR_SLICE_UNIT, PODMAN_NAMESPACE
    units = tmp_path / ".config" / "systemd" / "user"
    units.mkdir(parents=True)
    old = f"[Service]\n{PODMAN_NAMESPACE}\nExecStart=/x/bipbridge serve\nUMask=0027\n\n[Install]\n"
    (units / "bipagents-bridge.service").write_text(old)
    runner = hermes.Runner()
    ran: list = []
    runner.run = lambda args, **kw: ran.append(args) or ""
    said = migrations.bridge_door(runner, tmp_path)
    text = (units / "bipagents-bridge.service").read_text()
    assert text == old.replace("ExecStart=", "Slice=bipagents_door.slice\nMemoryMin=128M\nMemoryLow=192M\nExecStart=")
    assert (units / "bipagents_door.slice").read_text() == DOOR_SLICE_UNIT
    assert "next start" in said and ["systemctl", "--user", "daemon-reload"] in ran
    assert "already" in migrations.bridge_door(runner, tmp_path)
    assert (units / "bipagents-bridge.service").read_text() == text   # once
    assert migrations.BRIDGE_DOOR in [mid for mid, _ in migrations.MIGRATIONS]
    assert migrations.BRIDGE_DOOR in migrations.BRIDGE_ONLY   # our own service: on an existing Hermes too
    assert "no bridge" in migrations.bridge_door(runner, tmp_path / "elsewhere")


def test_only_the_bridge_limits_glibc_arenas_on_install_and_update(tmp_path):
    from bipinstall import migrations
    from bipinstall.stack import bridge_service
    inst = _install(tmp_path)
    _, unit, linux = bridge_service(inst, "linux")
    setting = "Environment=MALLOC_ARENA_MAX=2\n"
    assert setting in linux and "MALLOC_ARENA_MAX" not in bridge_service(inst, "macos")[2]
    unit.parent.mkdir(parents=True)
    unit.write_text(linux.replace(setting, ""))
    runner = hermes.Runner()
    ran = []
    runner.run = lambda args, **kw: ran.append(args) or ""
    assert migrations.BRIDGE_ARENAS in migrations.BRIDGE_ONLY
    for _ in range(2):
        dict(migrations.MIGRATIONS)[migrations.BRIDGE_ARENAS](runner, tmp_path)
    assert unit.read_text().count(setting) == 1
    assert unit.read_text().replace(setting, "") == linux.replace(setting, "")
    assert ran == [["systemctl", "--user", "daemon-reload"]]


def _places(agent, monkeypatch, uids):
    def getpwnam(name):
        if name not in uids:
            raise KeyError(name)
        return pwd.struct_passwd((name, "x", uids[name], uids[name], "", "/home/" + name, "/bin/bash"))

    monkeypatch.setattr(agent.pwd, "getpwnam", getpwnam)


def _slice(root, uid, door, high=1520, agents=None, low=None):
    place = root / ("user-%d.slice" % uid)
    manager = place / ("user@%d.service" % uid)
    for where in ("app.slice", "user.slice"):
        (manager / where).mkdir(parents=True, exist_ok=True)
        (manager / where / "memory.high").write_text("max\n" if agents is None else "%d\n" % (agents * MB))
    if door:
        (manager / "bipagents_door.slice").mkdir()
    for name, value in {"memory.high": high * MB, "memory.max": (high + 128) * MB, "memory.swap.max": 1240 * MB,
                        "cpu.weight": 100, "pids.max": 8192}.items():
        (place / name).write_text("%d\n" % value)
    for at in (place, manager):
        (at / "memory.low").write_text("0\n" if low is None else "%d\n" % (low * MB))


def test_a_place_with_its_door_gets_the_agents_share_under_its_own(tmp_path, monkeypatch):
    agent = _seat_agent()
    _places(agent, monkeypatch, {"bip": 1000, "bip2": 1001})
    swaps = tmp_path / "swaps"
    swaps.write_text(VPS1_SWAPS)
    root = tmp_path / "user.slice"
    _slice(root, 1000, door=True)
    _slice(root, 1001, door=False)   # its bridge not restarted since its update: as before
    calls, user = [], []
    agent.ceiling(3800, {}, str(root), lambda *a: calls.append(a), swaps=str(swaps),
                  user_setter=lambda *a: user.append(a))
    # the agents' side of place 1: 1520 less 256 MB for its door and backups, on both of the user manager's slices
    assert user == [("1", 1000, "set-property", "--runtime", "app.slice", "MemoryHigh=1264M"),
                    ("1", 1000, "set-property", "--runtime", "user.slice", "MemoryHigh=1264M")]
    # its door kept from reclaim along its parents; the slice's own settings unchanged (already as wanted)
    assert calls == [("systemctl", "set-property", "user-1000.slice", "MemoryMin=128M", "MemoryLow=192M"),
                     ("systemctl", "set-property", "user@1000.service", "MemoryMin=128M", "MemoryLow=192M"),
                     # root's user.slice: one door's worth (review 10/12: a child's protection never passes its parent's)
                     ("systemctl", "set-property", "user.slice", "MemoryMin=128M", "MemoryLow=192M")]
    # set as wanted: nothing again
    for uid in (1000,):
        for where in ("app.slice", "user.slice"):
            (root / ("user-%d.slice" % uid) / ("user@%d.service" % uid) / where / "memory.high").write_text("%d\n" % (1264 * MB))
        for at in (root / ("user-%d.slice" % uid), root / ("user-%d.slice" % uid) / ("user@%d.service" % uid)):
            (at / "memory.low").write_text("%d\n" % (192 * MB))
    (root / "memory.min").write_text("%d\n" % (128 * MB))
    (root / "memory.low").write_text("%d\n" % (192 * MB))
    calls.clear(), user.clear()
    agent.ceiling(3800, {}, str(root), lambda *a: calls.append(a), swaps=str(swaps),
                  user_setter=lambda *a: user.append(a))
    assert calls == [] and user == []


def test_a_small_reserve_keeps_a_quarter_for_its_door():
    agent = _seat_agent()
    assert agent.door_mb(1520) == agent.DOOR_MB == 256
    assert agent.door_mb(384) == 96   # an empty reserve place: its spares and hub keep 288 MB
    assert agent.door_mb(agent.RESERVE_HIGH_MB) < agent.RESERVE_HIGH_MB // 2


def test_the_user_manager_is_reached_as_the_place(monkeypatch):
    agent = _seat_agent()
    ran = []
    monkeypatch.setattr(agent.subprocess, "run", lambda args, **kw: ran.append((tuple(args), kw.get("timeout"))))
    agent.user_systemctl("2", 1001, "set-property", "--runtime", "app.slice", "MemoryHigh=1264M")
    assert ran == [(("sudo", "-u", "bip2", "env", "XDG_RUNTIME_DIR=/run/user/1001",
                     "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1001/bus", "systemctl", "--user",
                     "set-property", "--runtime", "app.slice", "MemoryHigh=1264M"), agent.USER_CALL_SECONDS)]

    def slow(args, **kw):
        raise agent.subprocess.TimeoutExpired(args, kw["timeout"])
    monkeypatch.setattr(agent.subprocess, "run", slow)
    agent.user_systemctl("2", 1001, "set-property", "--runtime", "app.slice", "MemoryHigh=1264M")   # never raises


def test_a_place_stuck_is_judged_on_its_agents_share(tmp_path):
    """`held_full`: with its door apart, the agents are held at MemoryHigh less the door's room, so a place stuck there
    (its swap full, its programs waiting) is seen as stuck, as before."""
    agent = _seat_agent()
    root = tmp_path / "user.slice"
    _slice(root, 1000, door=True)
    place = root / "user-1000.slice"
    (place / "memory.current").write_text("%d\n" % (1276 * MB))   # agents at 1264, the bridge's 12 MB
    (place / "memory.swap.current").write_text("%d\n" % (1239 * MB))
    (place / "memory.stat").write_text("anon %d\nfile 0\n" % (1250 * MB))
    (place / "memory.pressure").write_text("some avg10=80.00 avg60=1 avg300=1 total=1\nfull avg10=60.00 avg60=1 avg300=1 total=1\n")
    (place / "memory.events").write_text("low 0\nhigh 42\nmax 0\noom 0\n")
    assert agent.held_full(1000, str(root)) == 42
    (root / "user-1000.slice" / "user@1000.service" / "bipagents_door.slice").rmdir()
    assert agent.held_full(1000, str(root)) is None   # without a door: under its MemoryHigh, not held
