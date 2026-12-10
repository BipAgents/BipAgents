"""Review 10/12 of place-memory (1.2.1): the people's share clamped without eating the swap part nor the step over
MemoryHigh, a person's MemoryMax never written under what the place holds, the agents' cap never left behind (a
rollback, a place without its door apart), a slice not running never set, the doors protected up to root's
user.slice."""
import importlib.util
import pwd
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
MB = 1024 * 1024


def _seat_agent():
    spec = importlib.util.spec_from_file_location("seat_agent_r1012", ROOT / "installer" / "cloud" / "seat-agent.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# the offer's servers: memory in MB, zram (half of it), a 2 GB swap file or none
SERVERS = [(memory, (memory // 2, disk)) for memory in (3826, 7750, 11700) for disk in (2047, 0)]


@pytest.mark.parametrize("memory,swap", SERVERS)
@pytest.mark.parametrize("places", [1, 2, 3, 7])
def test_a_share_never_eats_the_swap_part_nor_the_step_over_memory_high(memory, swap, places):
    """Reviewer's numbers before the fix: 12 GB, max 7, 1-3 people -> 2235/2235/0; 4 GB, max 3, 1 person ->
    2048/2048/0; 8 GB zram only, 1-2 people -> 2887/2887/0 (no zram for the place, nothing for `unstick`)."""
    agent = _seat_agent()
    for people in range(1, places + 1):
        got = agent.limits(memory, places, {}, swap, people, places - people)
        assert got["MemoryHigh"] < got["MemoryMax"], (people, got)
        assert got["MemoryMax"] - got["MemoryHigh"] <= agent.MAX_ABOVE_HIGH_MB
        assert got["MemorySwapMax"] >= agent.SWAP_PART_MIN_MB, (people, got)
        assert got["MemoryHigh"] >= agent.PLACE_FLOOR_MB
    # a server without any swap: still a step over MemoryHigh
    got = agent.limits(memory, places, {}, (0, 0), 1, places - 1)
    assert got["MemoryHigh"] < got["MemoryMax"] and got["MemorySwapMax"] >= 0


def test_the_4_gb_server_with_one_person_keeps_a_swap_part():
    agent = _seat_agent()
    assert agent.limits(3826, 3, {}, (1913, 2047), 1, 2) == {
        "MemoryHigh": 1408, "MemoryMax": 1536, "MemorySwapMax": 512, "CPUWeight": 100, "TasksMax": 8192}


def _server(agent, tmp_path, monkeypatch, uids):
    def getpwnam(name):
        if name not in uids:
            raise KeyError(name)
        return pwd.struct_passwd((name, "x", uids[name], uids[name], "", str(tmp_path / name), "/bin/bash"))
    monkeypatch.setattr(agent.pwd, "getpwnam", getpwnam)
    swaps = tmp_path / "swaps"
    swaps.write_text("Filename Type Size Used Priority\n/swapfile file 2097148 0 -2\n/dev/zram0 partition 1958908 0 100\n")
    return tmp_path / "user.slice", str(swaps)


def _slice(root, uid, high, most, swap_max, current, door=False, agents=None):
    place = root / ("user-%d.slice" % uid)
    manager = place / ("user@%d.service" % uid)
    manager.mkdir(parents=True, exist_ok=True)
    for name, value in {"memory.high": high, "memory.max": most, "memory.swap.max": swap_max,
                        "memory.current": current, "cpu.weight": 100, "pids.max": 8192}.items():
        (place / name).write_text("%d\n" % (value * MB if name.startswith("memory") else value))
    if door:
        (manager / "bipagents_door.slice").mkdir(exist_ok=True)
    if agents is not None:
        for where, value in agents.items():
            (manager / where).mkdir(exist_ok=True)
            (manager / where / "memory.high").write_text(value + "\n")
    return place


def test_a_person_s_max_is_never_written_under_what_the_place_holds(tmp_path, monkeypatch):
    """4 GB, a person alone with two reserves (2048 / 0 of swap) when a reserve becomes someone's: the share falls
    to 1338 / 1466 / 582. Its swap part goes up first (systemd writes memory.max before memory.swap.max), then
    MemoryMax only down to what the place holds plus STEP_ROOM_MB; the next rounds take it down the rest."""
    agent = _seat_agent()
    root, swaps = _server(agent, tmp_path, monkeypatch, {"bip": 1000, "bip2": 1001, "bip3": 1002})
    place = _slice(root, 1000, 1920, 2048, 0, 1700)   # as the branch's first share left it: no swap part
    _slice(root, 1001, 384, 512, 1024, 300)
    _slice(root, 1002, 384, 512, 1024, 300)
    calls = []
    settings = {"max_places": 3, "occupied": [1, 2]}
    agent.ceiling(3826, settings, str(root), lambda *a: calls.append(a), swaps=swaps)
    mine = [c for c in calls if c[2] == "user-1000.slice"]
    assert mine[0] == ("systemctl", "set-property", "user-1000.slice", "MemorySwapMax=582M")
    assert mine[1][3:6] == ("MemoryHigh=1338M", "MemoryMax=%dM" % (1700 + agent.STEP_ROOM_MB), "MemorySwapMax=582M")
    # what it holds moved to swap under its new MemoryHigh: the next round takes MemoryMax to its share
    place.joinpath("memory.max").write_text("%d\n" % ((1700 + agent.STEP_ROOM_MB) * MB))
    place.joinpath("memory.swap.max").write_text("%d\n" % (582 * MB))
    place.joinpath("memory.high").write_text("%d\n" % (1338 * MB))
    place.joinpath("memory.current").write_text("%d\n" % (1300 * MB))
    calls.clear()
    agent.ceiling(3826, settings, str(root), lambda *a: calls.append(a), swaps=swaps)
    mine = [c for c in calls if c[2] == "user-1000.slice"]
    assert len(mine) == 1 and mine[0][3:6] == ("MemoryHigh=1338M", "MemoryMax=1466M", "MemorySwapMax=582M")


def test_stepped_leaves_raises_and_roomy_cuts_alone():
    agent = _seat_agent()
    wanted = {"MemoryHigh": 1338, "MemoryMax": 1466, "MemorySwapMax": 582, "CPUWeight": 100, "TasksMax": 8192}
    assert agent.stepped(wanted, {"MemoryMax": 1148}, 2000 * MB) == wanted              # a raise
    assert agent.stepped(wanted, {"MemoryMax": 2048}, 900 * MB) == wanted               # it fits already
    assert agent.stepped(wanted, {"MemoryMax": None}, 2000 * MB) == wanted              # nothing set before
    assert agent.stepped(wanted, {"MemoryMax": 1500}, 1490 * MB)["MemoryMax"] == 1500   # never above before


def test_the_agents_cap_is_for_the_running_manager_only_and_a_slice_not_running_is_left_alone(tmp_path):
    agent = _seat_agent()
    root = tmp_path / "user.slice"
    _slice(root, 1000, 1338, 1466, 582, 500, door=True, agents={"app.slice": "max"})   # no user.slice yet
    user = []
    agent.door_settings("1", 1000, 1338, str(root), lambda *a: None, lambda *a: user.append(a))
    assert user == [("1", 1000, "set-property", "--runtime", "app.slice", "MemoryHigh=1082M")]
    (root / "user-1000.slice" / "user@1000.service" / "app.slice" / "memory.high").write_text("%d\n" % (1082 * MB))
    user.clear()
    agent.door_settings("1", 1000, 1338, str(root), lambda *a: None, lambda *a: user.append(a))
    assert user == []   # not every round for the slice that isn't there


def test_a_place_without_its_door_apart_keeps_no_agents_cap(tmp_path, monkeypatch):
    """A place whose bridge isn't in its door slice (not restarted since its update, a rollback) holds its agents
    with its slice's MemoryHigh alone: a cap left on app.slice / user.slice is taken off."""
    agent = _seat_agent()
    root, swaps = _server(agent, tmp_path, monkeypatch, {"bip": 1000})
    _slice(root, 1000, 1338, 1466, 582, 500, agents={"app.slice": str(288 * MB), "user.slice": str(288 * MB)})
    user = []
    agent.ceiling(3826, {"max_places": 1, "occupied": [1]}, str(root), lambda *a: None, swaps=swaps,
                  user_setter=lambda *a: user.append(a))
    assert user == [("1", 1000, "set-property", "--runtime", where, "MemoryHigh=infinity")
                    for where in ("app.slice", "user.slice")]


def test_a_rollback_to_a_release_without_the_door_takes_the_caps_off_before_the_old_agent(tmp_path, monkeypatch):
    agent = _seat_agent()
    repo = tmp_path / "repo"
    (repo / "installer" / "cloud").mkdir(parents=True)
    (repo / "installer" / "cloud" / "seat-agent.py").write_text("def ceiling(): pass\n")   # 1.2's
    assert agent.no_door_in(str(repo))
    (repo / "installer" / "cloud" / "seat-agent.py").write_text("def door_settings(number): pass\n")
    assert not agent.no_door_in(str(repo))
    # the update order: the caps off before refresh_tools puts the older agent in place
    order = []
    monkeypatch.setattr(agent, "SHARED_REPO", str(tmp_path / "old"))
    (tmp_path / "old" / "installer" / "cloud").mkdir(parents=True)
    (tmp_path / "old" / "installer" / "cloud" / "seat-agent.py").write_text("def ceiling(): pass\n")
    monkeypatch.setattr(agent, "prepare_shared", lambda commit, repo=None: order.append("prepare"))
    monkeypatch.setattr(agent, "places", lambda: {"1": 1000, "3": 1002})
    monkeypatch.setattr(agent, "no_agents_cap", lambda number, uid: order.append(("off", number)))
    monkeypatch.setattr(agent, "refresh_tools", lambda: order.append("tools"))
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda name: (_ for _ in ()).throw(KeyError(name)))
    monkeypatch.setattr(agent, "account", lambda n: "bip")
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda name: pwd.struct_passwd(
        (name, "x", 1000, 1000, "", str(tmp_path), "/bin/bash")))
    monkeypatch.setattr(agent, "own_disk", lambda *a: None)
    monkeypatch.setattr(agent, "forget_cards_seen", lambda *a: None)
    monkeypatch.setattr(agent, "shared_gc", lambda: None)
    monkeypatch.setattr(agent.subprocess, "run", lambda *a, **k: None)
    real_open = open
    monkeypatch.setattr(agent, "open", lambda path, *a, **k: real_open(
        tmp_path / "update.log" if str(path).startswith("/var/log/") else path, *a, **k), raising=False)
    agent.update(1, "0" * 40)
    assert order[:4] == ["prepare", ("off", "1"), ("off", "3"), "tools"], order


def test_the_doors_are_protected_up_to_root_s_user_slice(tmp_path):
    agent = _seat_agent()
    root = tmp_path / "user.slice"
    root.mkdir()
    calls = []
    agent.doors_protected(3, str(root), lambda *a: calls.append(a))
    assert calls == [("systemctl", "set-property", "user.slice", "MemoryMin=384M", "MemoryLow=576M")]
    (root / "memory.min").write_text("%d\n" % (384 * MB))
    (root / "memory.low").write_text("%d\n" % (576 * MB))
    calls.clear()
    agent.doors_protected(3, str(root), lambda *a: calls.append(a))
    assert calls == []


@pytest.mark.parametrize("memory", [1950, 3826])
@pytest.mark.parametrize("swap_file", [0, 2047])
@pytest.mark.parametrize("places", [1, 2, 3, 7])
def test_a_person_s_share_never_falls_under_what_1_2_gave(memory, swap_file, places):
    """Re-check 10/12: on 2 GB with zram only and 2+ places, MemoryHigh fell to 128 MB (1.2: 768)."""
    agent = _seat_agent()
    swap = (memory // 2, swap_file)
    for people in range(1, places + 1):
        got = agent.limits(memory, places, {}, swap, people, places - people)
        room = memory + swap_file + memory // 4 - agent.MEMORY_RESERVE_MB
        part = max(max(room // places, agent.PART_FLOOR_MB) if places == 1 else
                   min(max(room // places, agent.PART_FLOOR_MB), room // 2), agent.PLACE_FLOOR_MB)
        old_high = min(max(agent.PLACE_FLOOR_MB, int(memory * 0.8 / places)), min(part, memory - agent.SYSTEM_MB))
        assert got["MemoryHigh"] >= min(agent.PLACE_FLOOR_MB, old_high), (people, got)
        assert got["MemoryHigh"] <= got["MemoryMax"] and got["MemorySwapMax"] >= 0


def test_a_place_still_stepping_down_is_not_written_again_each_round(tmp_path, monkeypatch):
    agent = _seat_agent()
    root, swaps = _server(agent, tmp_path, monkeypatch, {"bip": 1000, "bip2": 1001})
    # its max already stepped to what it holds + STEP_ROOM_MB; it holds the same: nothing to write
    _slice(root, 1000, 1530, 1700 + agent.STEP_ROOM_MB, 1244, 1700)
    _slice(root, 1001, 1530, 1658, 1244, 300)
    calls = []
    agent.ceiling(3826, {"max_places": 3, "occupied": [1, 2]}, str(root), lambda *a: calls.append(a), swaps=swaps)
    assert [c for c in calls if c[2] == "user-1000.slice"] == []
