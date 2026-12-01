"""A hard ceiling per place (installer/cloud/seat-agent.py, `limits`; Alex 01/12). On 01/12 one place of a server
of the offer (OVH VPS-1: 3.8 GB of memory, 1.9 GB of zram and a 2 GB swap file, two places) filled all its swap
(3960/3960 MB, load 16) and its own bridge stopped answering: each slice had a MemoryMax but no MemorySwapMax. Each
place now gets its share of the memory AND the swap, and the places together can never hold more than the server's
memory and swap less a reserve for the system (the zram counted for half: what it holds takes memory too)."""
import importlib.util
import pwd
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MB = 1024 * 1024
# The server of 01/12: zram (half its memory) ahead of the 2 GB swap file, as user-data.yaml sets them up.
VPS1_SWAPS = ("Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n"
              "/swapfile                               file\t\t2097148\t\t0\t\t-2\n"
              "/dev/zram0                              partition\t1955836\t\t0\t\t100\n")


def _seat_agent():
    spec = importlib.util.spec_from_file_location("seat_agent", ROOT / "installer" / "cloud" / "seat-agent.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _places(agent, monkeypatch, uids):
    def getpwnam(name):
        if name not in uids:
            raise KeyError(name)
        return pwd.struct_passwd((name, "x", uids[name], uids[name], "", "/home/" + name, "/bin/bash"))

    monkeypatch.setattr(agent.pwd, "getpwnam", getpwnam)


def _room(agent, memory_mb, swap):
    zram_mb, disk_mb = swap
    return memory_mb + disk_mb + zram_mb // 2 - agent.MEMORY_RESERVE_MB


def test_the_swap_devices_are_read_apart(tmp_path):
    """zram (in memory) apart from the swap on disk (the file, or the encrypted one space-hardening.sh makes)."""
    agent = _seat_agent()
    swaps = tmp_path / "swaps"
    swaps.write_text(VPS1_SWAPS)
    assert agent.swap_sizes(str(swaps)) == (1909, 2047)
    swaps.write_text("Filename Type Size Used Priority\n/dev/dm-0 partition 2097148 0 -2\n")
    assert agent.swap_sizes(str(swaps)) == (0, 2047)
    assert agent.swap_sizes(str(tmp_path / "none")) == (0, 0)


def test_the_places_of_the_01_12_server_can_never_fill_its_memory_and_swap():
    agent = _seat_agent()
    swap = (1909, 2047)
    two = agent.limits(3800, 2, {}, swap)
    # its two places: the same soft share as before, a hard ceiling of memory and of swap
    assert two == {"MemoryHigh": 1520, "MemoryMax": 1648, "MemorySwapMax": 1240, "CPUWeight": 100, "TasksMax": 8192}
    assert 2 * (two["MemoryMax"] + two["MemorySwapMax"]) <= _room(agent, 3800, swap)
    # what they can never take together: the reserve, and the memory the full zram itself takes (2:1)
    assert 3800 + 1909 + 2047 - 2 * (two["MemoryMax"] + two["MemorySwapMax"]) >= agent.MEMORY_RESERVE_MB + 1909 // 2


def test_the_hard_ceiling_holds_on_every_size_and_never_slows_a_place_more_than_before():
    agent = _seat_agent()
    for memory_mb, swap in ((3800, (1909, 2047)), (7750, (3875, 2047)), (15800, (7900, 2047)), (3800, (0, 0)),
                            (3800, (0, 2047))):
        for count in range(1, 7):
            for settings in ({}, {"memory_high_share": 0.5}, {"memory_high_share": 1.0}):
                got = agent.limits(memory_mb, count, settings, swap)
                total = got["MemoryMax"] + got["MemorySwapMax"]
                room = _room(agent, memory_mb, swap)
                if room // count >= agent.PLACE_FLOOR_MB:   # the guichet never puts more places on a server
                    assert count * total <= room, (memory_mb, swap, count, settings, got)
                assert got["MemoryHigh"] <= got["MemoryMax"] <= memory_mb - agent.SYSTEM_MB
                # a small step over the soft share: a place whose swap is full is stopped soon, not slowed for minutes
                assert got["MemoryMax"] - got["MemoryHigh"] <= agent.MAX_ABOVE_HIGH_MB
                assert got["MemorySwapMax"] >= 0
                if not settings and swap != (0, 0):
                    # with swap (zram and the swap file on every server of the offer), the soft share is the one of
                    # before: a place slows down where it did
                    assert got["MemoryHigh"] == max(agent.PLACE_FLOOR_MB, int(memory_mb * 0.8 / count))
    # a server with swap: each place may use some of it (its cold memory goes to zram, not the neighbours')
    assert agent.limits(7750, 6, {}, (3875, 2047))["MemorySwapMax"] > 0


def test_each_running_place_gets_its_hard_ceiling_live(tmp_path, monkeypatch):
    """Set with systemctl set-property: at once on the running slice (nothing restarted) and kept across reboots; a
    slice set before today (no swap ceiling) is set again; a kernel without swap accounting is not set every round."""
    agent = _seat_agent()
    _places(agent, monkeypatch, {"bip": 1000, "bip2": 1001})
    swaps = tmp_path / "swaps"
    swaps.write_text(VPS1_SWAPS)
    root = tmp_path / "user.slice"
    old = {"memory.high": 1520 * MB, "memory.max": 2544 * MB, "cpu.weight": 100, "pids.max": 8192}
    for uid in (1000, 1001):
        (root / ("user-%d.slice" % uid)).mkdir(parents=True)
        for name, value in old.items():
            (root / ("user-%d.slice" % uid) / name).write_text("%d\n" % value)
        (root / ("user-%d.slice" % uid) / "memory.swap.max").write_text("max\n")
    calls = []
    agent.ceiling(3800, {}, str(root), lambda *args: calls.append(args), swaps=str(swaps))
    assert calls == [("systemctl", "set-property", "user-%d.slice" % uid, "MemoryHigh=1520M", "MemoryMax=1648M",
                      "MemorySwapMax=1240M", "CPUWeight=100", "TasksMax=8192") for uid in (1000, 1001)]
    assert all("--runtime" not in call for call in calls)   # kept across reboots too
    # set as wanted: nothing again
    for uid in (1000, 1001):
        (root / ("user-%d.slice" % uid) / "memory.max").write_text("%d\n" % (1648 * MB))
        (root / ("user-%d.slice" % uid) / "memory.swap.max").write_text("%d\n" % (1240 * MB))
    calls.clear()
    agent.ceiling(3800, {}, str(root), lambda *args: calls.append(args), swaps=str(swaps))
    assert calls == []
    # no memory.swap.max (swap accounting off): the rest compared, not set again every two minutes
    (root / "user-1001.slice" / "memory.swap.max").unlink()
    agent.ceiling(3800, {}, str(root), lambda *args: calls.append(args), swaps=str(swaps))
    assert calls == []


def test_the_readmes_say_it():
    for name in ("README.md", "README.fr.md"):
        text = (ROOT / "installer" / name).read_text(encoding="utf-8")
        assert "MemorySwapMax" in text, name


def _slice(root, uid, **files):
    folder = root / ("user-%d.slice" % uid)
    folder.mkdir(parents=True, exist_ok=True)
    for name, value in files.items():
        (folder / name.replace("_", ".")).write_text(value if isinstance(value, str) else "%d\n" % value)
    return folder


def _program(proc, pid, name, score, adj=0):
    (proc / str(pid)).mkdir(parents=True)
    (proc / str(pid) / "oom_score").write_text("%d\n" % score)
    (proc / str(pid) / "oom_score_adj").write_text("%d\n" % adj)
    (proc / str(pid) / "comm").write_text(name + "\n")


def test_a_place_held_at_its_ceiling_with_its_swap_full_gets_its_biggest_program_stopped(tmp_path, monkeypatch):
    """Measured on Debian 13 (01/12): with its swap part full, the kernel holds a place just over its MemoryHigh, all
    of it slowed (its own bridge answered in 1 s), and its memory crawls to MemoryMax for minutes before the kernel
    stops anything. The sampler (every 15 s) stops the biggest program (the kernel's own choice, oom_score) of a
    place held so twice in a row, the kernel still holding it back; nothing for a place that is only busy."""
    agent = _seat_agent()
    _places(agent, monkeypatch, {"bip": 1000, "bip2": 1001})
    root, proc = tmp_path / "user.slice", tmp_path / "proc"
    held = dict(memory_high=1568 * MB, memory_current=1640 * MB, memory_swap_max=1266 * MB,
                memory_swap_current=1265 * MB, memory_stat="anon %d\nfile %d\n" % (1500 * MB, 100 * MB))
    one = _slice(root, 1000, memory_events="low 0\nhigh 900\nmax 0\noom 0\noom_kill 0\n", **held)
    # bip2: over its MemoryHigh too but with room in its swap: only slowed while it swaps, nothing stopped
    _slice(root, 1001, memory_events="high 50\n", **dict(held, memory_swap_current=300 * MB))
    service = one / "user@1000.service" / "app.slice" / "bridge.service"
    service.mkdir(parents=True)
    (service / "cgroup.procs").write_text("11\n")
    sandbox = one / "user@1000.service" / "user.slice" / "libpod-abc.scope" / "container"
    sandbox.mkdir(parents=True)
    (sandbox / "cgroup.procs").write_text("21\n22\n")
    _program(proc, 11, "bipbridge", 40)
    _program(proc, 21, "catatonit", 1)
    _program(proc, 22, "python3", 610)
    killed = []
    stuck = tmp_path / "stuck.json"

    def look():
        agent.unstick(str(root), str(stuck), str(proc), lambda pid, sig: killed.append((pid, sig)))

    look()
    assert killed == []   # once: maybe a burst
    (one / "memory.events").write_text("low 0\nhigh 1400\nmax 0\noom 0\noom_kill 0\n")
    look()
    assert killed == [(22, agent.signal.SIGKILL)]
    # the next look starts over (the place got its memory back, or is held again: twice more before anything)
    killed.clear()
    (one / "memory.events").write_text("high 1500\n")
    look()
    assert killed == []
    # held, but the kernel no longer holding it back (its high count still): nothing
    look()
    assert killed == []
    # a program the kernel would never take (oom_score_adj -1000) is never taken here either
    (proc / "22" / "oom_score_adj").write_text("-1000\n")
    for count in (1600, 1700):
        (one / "memory.events").write_text("high %d\n" % count)
        look()
    assert killed == [(11, agent.signal.SIGKILL)]
    # held there by files the kernel keeps in cache (a backup reading the place's files, its swap part already
    # full of idle programs), or with no swap part at all: only slowed, nothing stopped
    killed.clear()
    (proc / "22" / "oom_score_adj").write_text("0\n")
    (one / "memory.stat").write_text("anon %d\nfile %d\n" % (600 * MB, 1000 * MB))
    for count in (1800, 1900, 2000):
        (one / "memory.events").write_text("high %d\n" % count)
        look()
    (one / "memory.stat").write_text("anon %d\nfile %d\n" % (1500 * MB, 100 * MB))
    (one / "memory.swap.max").write_text("0\n")
    (one / "memory.swap.current").write_text("0\n")
    for count in (2100, 2200, 2300):
        (one / "memory.events").write_text("high %d\n" % count)
        look()
    assert killed == []
    # the sampler runs it every 15 s
    source = (ROOT / "installer" / "cloud" / "seat-agent.py").read_text(encoding="utf-8")
    assert "unstick()" in source[source.index("def sample("):source.index("def places_memory(")]
