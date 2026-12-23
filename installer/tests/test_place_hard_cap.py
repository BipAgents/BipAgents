"""A hard ceiling per place (installer/cloud/seat-agent.py, `limits`; Alex 01/12). On 01/12 one place of a server
of the offer (OVH VPS-1: 3.8 GB of memory, 1.9 GB of zram and a 2 GB swap file, two places) filled all its swap
(3960/3960 MB, load 16) and its own bridge stopped answering: each slice had a MemoryMax but no MemorySwapMax. Each
place now gets its share of the memory AND the swap, and the places together stay under the server's memory and
swap less a reserve for the system (the zram counted for half: what it holds takes memory too), as long
as that leaves each place what one person's normal use needs (PART_FLOOR_MB, review 01/12)."""
import importlib.util
import json
import os
import pwd
from pathlib import Path

import pytest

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


def test_the_places_of_the_01_12_server_stay_under_its_memory_and_swap():
    agent = _seat_agent()
    swap = (1909, 2047)
    two = agent.limits(3800, 2, {}, swap)
    # its two places: the same soft share as before, a hard ceiling of memory and of swap
    assert two == {"MemoryHigh": 1520, "MemoryMax": 1648, "MemorySwapMax": 1240, "CPUWeight": 100, "TasksMax": 8192}
    assert 2 * (two["MemoryMax"] + two["MemorySwapMax"]) <= _room(agent, 3800, swap)
    # what they never take together: the reserve, and the memory the full zram itself takes at 2:1 (zstd on
    # what places usually hold; data that doesn't compress takes 1:1, the kernel's own OOM killer then: review 01/12)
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
                if room // count >= agent.PART_FLOOR_MB:   # each fair share holds a person's normal use
                    assert count * total <= room, (memory_mb, swap, count, settings, got)
                if count > 1:   # with neighbours, never more than half the server
                    assert total <= max(room // 2, agent.PLACE_FLOOR_MB), (memory_mb, swap, count, settings, got)
                if swap != (0, 0):   # a person's bridge, Hermes and a browser with 7 pages always fit
                    assert total >= min(agent.PART_FLOOR_MB, room // 2), (memory_mb, swap, count, settings, got)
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


def test_at_6_or_7_places_on_8_gb_each_place_keeps_a_person_s_normal_use():
    """Review 01/12 (7 places on a 7.7 GB server: 879 / 1007 / 513 MB): a browser with 7 ordinary pages, Hermes and
    the bridge filled the place. Its part never goes under PART_FLOOR_MB; its soft share stays the one of before."""
    agent = _seat_agent()
    for count in (6, 7):
        got = agent.limits(7695, count, {}, (3847, 2047))
        assert got["MemoryMax"] + got["MemorySwapMax"] == agent.PART_FLOOR_MB == 2048
        assert got["MemoryHigh"] == int(7695 * 0.8 / count)
    assert agent.limits(7695, 7, {}, (3847, 2047)) == {"MemoryHigh": 879, "MemoryMax": 1007, "MemorySwapMax": 1041,
                                                        "CPUWeight": 100, "TasksMax": 8192}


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


def test_the_server_s_share_counts_its_max_places_and_only_its_occupied_places_get_a_real_part(tmp_path,
                                                                                                    monkeypatch):
    """Alex 02/12: server 1 (a VPS-1 of the offer, max_places 3) carries 4 accounts (a reserve place from before),
    and each place got 768 / 896 MB: too little for a person and their backup (restic's prune 175-280 MB). The share
    is cut for at most the server's max_places (the guichet's beat answer), and only the places that are someone's
    (`occupied` in that answer; without it, the ones their app paired) get it: an empty reserve place keeps a small
    part (RESERVE_HIGH_MB: ~290 MB measured at rest). Server 1's two people: about 1 GB each."""
    agent = _seat_agent()
    uids = {"bip": 1000, "bip2": 1001, "bip3": 1002, "bip4": 1003}
    homes = {name: tmp_path / name for name in uids}
    for home in homes.values():
        (home / ".config" / "bipagents").mkdir(parents=True)

    def getpwnam(name):
        if name not in uids:
            raise KeyError(name)
        return pwd.struct_passwd((name, "x", uids[name], uids[name], "", str(homes[name]), "/bin/bash"))
    monkeypatch.setattr(agent.pwd, "getpwnam", getpwnam)
    swaps = tmp_path / "swaps"
    swaps.write_text(VPS1_SWAPS)
    root = tmp_path / "user.slice"
    for uid in uids.values():
        (root / ("user-%d.slice" % uid)).mkdir(parents=True)
    assert agent.place_count(4, {"max_places": 3}) == 3 and agent.place_count(4, {}) == 4
    assert agent.place_count(2, {"max_places": 3}) == 2
    calls = []

    def set_by_uid():
        calls.clear()
        agent.ceiling(3826, settings, str(root), lambda *args: calls.append(args), swaps=str(swaps))
        return {int(call[2][5:-6]): call[3:6] for call in calls}

    settings = {"max_places": 3, "occupied": [1, 2]}
    got = set_by_uid()
    # (09/12) the soft share is the two people's, the reserves' small parts taken out first (test_review_bsl_shares)
    person = ("MemoryHigh=1146M", "MemoryMax=1274M", "MemorySwapMax=774M")
    reserve = ("MemoryHigh=%dM" % agent.RESERVE_HIGH_MB,
               "MemoryMax=%dM" % (agent.RESERVE_HIGH_MB + agent.MAX_ABOVE_HIGH_MB),
               "MemorySwapMax=%dM" % agent.RESERVE_SWAP_MB)
    assert got == {1000: person, 1001: person, 1002: reserve, 1003: reserve}
    assert agent.limits(3826, 4, {}, (1909, 2047))["MemoryHigh"] == 768   # what each got before
    # what the parts hold together stays under the server: the people's at the max places, the reserve's small
    assert 2 * (1274 + 774) + 2 * (agent.RESERVE_HIGH_MB + agent.MAX_ABOVE_HIGH_MB + agent.RESERVE_SWAP_MB) <= \
        3826 + 2047 + 1909
    # an older guichet (no `occupied`): the places their app paired (no pairing secret left) are the people's
    for name in ("bip3", "bip4"):
        (homes[name] / ".config" / "bipagents" / "setup.json").write_text('{"pair": "x"}')
    settings = {"max_places": 3}
    assert set_by_uid() == {1000: person, 1001: person, 1002: reserve, 1003: reserve}
    # nor a max_places (a server of one's own): its accounts, as before
    settings = {}
    got = set_by_uid()
    assert got[1000] == person and got[1002] == reserve
    # a reserve place given to someone: its real part at the next beat, every person's share cut for three
    settings = {"max_places": 3, "occupied": [1, 2, 3]}
    got = set_by_uid()
    assert got[1000] == got[1002] == ("MemoryHigh=892M", "MemoryMax=1020M", "MemorySwapMax=1028M")


def test_the_guichet_s_max_places_and_occupied_places_are_kept_within_reason(tmp_path):
    agent = _seat_agent()
    path = tmp_path / "settings.json"
    agent.keep_settings({"settings": {"max_places": 3, "occupied": [1, 2]}}, str(path))
    assert json.loads(path.read_text()) == {"max_places": 3, "occupied": [1, 2]}
    agent.keep_settings({"settings": {"max_places": 7, "occupied": []}}, str(path))
    assert json.loads(path.read_text()) == {"max_places": 7, "occupied": []}
    # nonsense, or an answer without them (a guichet gone back): dropped, never a list of before kept (review 02/12,
    # B1): the places their app paired count again
    agent.keep_settings({"settings": {"max_places": True, "occupied": [1, "x", 0, 99]}}, str(path))
    assert json.loads(path.read_text()) == {}
    agent.keep_settings({"settings": {"max_places": 3, "occupied": [1, 2]}}, str(path))
    agent.keep_settings({"settings": {"clean_imports": False}}, str(path))
    assert json.loads(path.read_text()) == {"clean_imports": False}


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


def _program(proc, pid, name, adj, rss_anon_kb, swap_kb, where):
    (proc / str(pid)).mkdir(parents=True)
    (proc / str(pid) / "oom_score_adj").write_text("%d\n" % adj)
    (proc / str(pid) / "status").write_text("Name:\t%s\nVmRSS:\t%d kB\nRssAnon:\t%d kB\nVmSwap:\t%d kB\n"
                                            % (name, rss_anon_kb + 4000, rss_anon_kb, swap_kb))
    (proc / str(pid) / "cgroup").write_text("0::/user.slice/user-1000.slice/user@1000.service/%s\n" % where)
    return pid


def _stuck_place(tmp_path, monkeypatch, pressure="some avg10=88.00 avg60=60.00 avg300=20.00 total=1\n"
                                                  "full avg10=71.00 avg60=50.00 avg300=15.00 total=1\n"):
    """The 01/12 review's place at 7 places on 8 GB, held at its ceiling: high 879, current 891, swap 512/513."""
    agent = _seat_agent()
    _places(agent, monkeypatch, {"bip": 1000, "bip2": 1001})
    root, proc = tmp_path / "user.slice", tmp_path / "proc"
    held = dict(memory_high=879 * MB, memory_current=891 * MB, memory_swap_max=513 * MB,
                memory_swap_current=512 * MB, memory_stat="anon %d\nfile %d\n" % (852 * MB, 30 * MB),
                memory_pressure=pressure)
    one = _slice(root, 1000, memory_events="low 0\nhigh 900\nmax 0\noom 0\noom_kill 0\n", **held)
    # bip2: over its MemoryHigh too but with room in its swap: only slowed while it swaps, nothing stopped
    _slice(root, 1001, memory_events="high 50\n", **dict(held, memory_swap_current=300 * MB))
    units = {"app.slice/bipagents-bridge.service": [(11, "bipbridge", 200, 60000, 0)],
             "app.slice/bipagents-hermes.service": [(12, "python3", 200, 280000, 20000)],
             "app.slice/bipagents-pocket.service": [(13, "pocket-tts", 200, 700000, 0)],   # the shared Pocket
             "init.scope": [(14, "systemd", 200, 9000, 0)],
             "user.slice/libpod-chrome.scope/container": [(1469, "chrome", 200, 55644, 50708),
                                                          (2385, "chrome", 300, 9196, 14368)],
             "user.slice/libpod-sandbox.scope/container": [(21, "catatonit", 200, 300, 0),
                                                           (5895, "perl", 200, 649740, 11720)]}
    for unit, programs in units.items():
        (one / "user@1000.service" / unit).mkdir(parents=True)
        (one / "user@1000.service" / unit / "cgroup.procs").write_text("".join("%d\n" % p[0] for p in programs))
        for pid, name, adj, rss, swap in programs:
            _program(proc, pid, name, adj, rss, swap, unit)
    return agent, root, proc, one


def test_a_stuck_place_loses_its_runaway_script_not_chrome_s_tabs_nor_its_bridge_hermes_or_pocket(tmp_path,
                                                                                                    monkeypatch):
    """Review 01/12 (A1): ranked by the kernel's oom_score, a Chrome renderer (oom_score_adj 300, 23 MB) went before
    the script (200, 650 MB): nine tabs stopped in 4 minutes. The program holding the most memory of its own
    (RssAnon + VmSwap) goes, never the bridge, Hermes, Pocket (shared, in place 1) nor the place's systemd; told to
    the place's Hermes (patch 0031) in root's folder of the moment."""
    agent, root, proc, one = _stuck_place(tmp_path, monkeypatch)
    killed, stuck, told = [], tmp_path / "stuck.json", tmp_path / "stopped"
    monkeypatch.setattr(agent.pwd, "getpwuid", lambda uid: pwd.struct_passwd(("bip", "x", uid, os.getgid(), "", "/h",
                                                                              "/bin/sh")))

    def look():
        agent.unstick(str(root), str(stuck), str(proc), lambda pid, uid: killed.append((pid, uid)), str(told))

    look()
    assert killed == []   # once: maybe a burst
    (one / "memory.events").write_text("low 0\nhigh 1400\nmax 0\noom 0\noom_kill 0\n")
    look()
    assert killed == [(5895, 1000)]
    assert json.loads((told / "1000.json").read_text())["name"] == "perl"
    # the script gone, Pocket now the biggest (700 MB) and Hermes next: never them; Chrome's own process next
    killed.clear()
    (proc / "5895" / "oom_score_adj").write_text("-1000\n")   # (a program the kernel spares is spared too)
    for count in (1500, 1600):
        (one / "memory.events").write_text("high %d\n" % count)
        look()
    assert killed == [(1469, 1000)]
    # the sampler runs it every 15 s
    source = (ROOT / "installer" / "cloud" / "seat-agent.py").read_text(encoding="utf-8")
    assert "unstick()" in source[source.index("def sample("):source.index("def places_memory(")]


def test_the_beat_says_what_a_place_s_memory_is_made_of(tmp_path, monkeypatch):
    """Alex 22/12: « 600 Mo, c'est beaucoup pour du Rust »: the files the kernel keeps count in that number too."""
    agent, root, proc, one = _stuck_place(tmp_path, monkeypatch)
    (one / "memory.stat").write_text("anon %d\nfile %d\nshmem %d\n" % (852 * MB, 30 * MB, 8 * MB))
    beat = agent.places_memory(str(root), str(tmp_path / "memory.json"), str(proc))
    assert beat["1"]["mem_mb"] == 891
    assert beat["1"]["mem_parts"] == {"program": 340, "browser": 63, "voice": 683, "other": 634, "swap": 512,
                                       "shared": 8, "files": 22}
    assert beat["2"]["mem_parts"]["program"] == 0 and beat["2"]["mem_parts"]["files"] == 30


def test_a_stuck_place_never_loses_its_backup(tmp_path, monkeypatch):
    """02/12 (server 1, places 1 and 2): restic's daily thinning died at the place's ceiling and its lock refused every
    backup after it. The backup (restic under bipagents-backup.service, the app's button, or
    bipagents-backup-check.service, the timer's look) is spared like the bridge, Hermes and Pocket, even the biggest:
    its memory is bounded (backup.py `memory_env`)."""
    agent, root, proc, one = _stuck_place(tmp_path, monkeypatch)
    for unit, programs in {"app.slice/bipagents-backup-check.service": [(31, "python3", 200, 40000, 0),
                                                                         (32, "restic", 200, 900000, 0)],
                           "app.slice/bipagents-backup.service": [(33, "restic", 200, 800000, 0)]}.items():
        (one / "user@1000.service" / unit).mkdir(parents=True)
        (one / "user@1000.service" / unit / "cgroup.procs").write_text("".join("%d\n" % p[0] for p in programs))
        for pid, name, adj, rss, swap in programs:
            _program(proc, pid, name, adj, rss, swap, unit)
    killed, stuck = [], tmp_path / "stuck.json"
    monkeypatch.setattr(agent.pwd, "getpwuid", lambda uid: pwd.struct_passwd(("bip", "x", uid, os.getgid(), "", "/h",
                                                                              "/bin/sh")))
    for count in (1400, 1500):
        (one / "memory.events").write_text("high %d\n" % count)
        agent.unstick(str(root), str(stuck), str(proc), lambda pid, uid: killed.append(pid), str(tmp_path / "s"))
    assert killed == [5895]   # the runaway script, never restic (900 MB, the biggest)
    (proc / "5895" / "oom_score_adj").write_text("-1000\n")   # the script gone: Chrome's own process, still not restic
    assert agent.victim(str(one), str(proc))[:2] == (1469, "chrome")


def test_a_place_filled_by_its_hermes_keeps_its_way_out_and_podman_s_helpers(tmp_path, monkeypatch):
    """23/12 (the lab, a place filled from inside its Hermes): with everything big protected, the agents' relay (18 MB),
    then fuse-overlayfs, dbus-daemon, aardvark-dns and podman were stopped, one every 30 s: nothing freed, and the
    agents without internet. A program under VICTIM_MIN_MB is never stopped; one over it still is."""
    agent, root, proc, one = _stuck_place(tmp_path, monkeypatch)
    for pid in ("1469", "5895"):   # no big program left to stop: Chrome's own process and the script
        (proc / pid / "oom_score_adj").write_text("-1000\n")
    for unit, programs in {"user.slice/libpod-egress.scope/container": [(51, "python3", 200, 18400, 0)],
                           "app.slice/dbus.service": [(52, "dbus-daemon", 200, 700, 0)],
                           "user.slice/podman-1.scope": [(53, "podman", 200, 14300, 0),
                                                         (54, "aardvark-dns", 200, 400, 0)]}.items():
        (one / "user@1000.service" / unit).mkdir(parents=True)
        (one / "user@1000.service" / unit / "cgroup.procs").write_text("".join("%d\n" % p[0] for p in programs))
        for pid, name, adj, rss, swap in programs:
            _program(proc, pid, name, adj, rss, swap, unit)
    killed, stuck = [], tmp_path / "stuck.json"
    monkeypatch.setattr(agent.pwd, "getpwuid", lambda uid: pwd.struct_passwd(("bip", "x", uid, os.getgid(), "", "/h",
                                                                              "/bin/sh")))

    def look(count):
        (one / "memory.events").write_text("high %d\n" % count)
        agent.unstick(str(root), str(stuck), str(proc), lambda pid, uid: killed.append(pid), str(tmp_path / "s"))

    for count in (1000, 1100, 1200, 1300):
        look(count)
    assert killed == []
    (proc / "5895" / "oom_score_adj").write_text("200\n")   # a big one again: stopped at the next look
    look(1400)
    assert killed == [5895]
    held = agent.VICTIM_MIN_MB * 1024
    for swap, wanted in ((held - 18401, None), (held - 18400, (51, "python3", agent.VICTIM_MIN_MB))):
        (proc / "51" / "status").write_text("Name:\tpython3\nRssAnon:\t18400 kB\nVmSwap:\t%d kB\n" % swap)
        (proc / "5895" / "oom_score_adj").write_text("-1000\n")
        assert agent.victim(str(one), str(proc)) == wanted


def test_a_full_place_gets_room_for_its_own_update_then_gives_it_back(tmp_path, monkeypatch):
    """23/12 (the lab): the guard stopped the update of a full place (3 times out of 3 with 1.2.2's); spared, it
    waited 15 minutes at its download, the kernel holding everything in the place back. The place gets UPDATE_ROOM_MB
    more while root's session runs in it, once, nothing stopped; the next round after it puts its share back."""
    agent, root, proc, one = _stuck_place(tmp_path, monkeypatch)
    (one / "memory.max").write_text("%d\n" % (1007 * MB))
    session = one / "session-c20.scope"
    session.mkdir()
    (session / "cgroup.procs").write_text("84157\n")
    _program(proc, 84157, "python", 0, 90000, 0, "")
    monkeypatch.setattr(agent.pwd, "getpwuid", lambda uid: pwd.struct_passwd(("bip", "x", uid, os.getgid(), "", "/h",
                                                                              "/bin/sh")))
    killed, calls, stuck, counts = [], [], tmp_path / "stuck.json", iter(range(1000, 9000, 100))

    def setter(*args):
        calls.append(args)
        for name, file in (("MemoryHigh", "memory.high"), ("MemoryMax", "memory.max")):
            for arg in args:
                if arg.startswith(name + "="):
                    (one / file).write_text("%d\n" % (int(arg.split("=")[1][:-1]) * MB))

    def look(free=5000):
        (one / "memory.events").write_text("high %d\n" % next(counts))
        agent.unstick(str(root), str(stuck), str(proc), lambda pid, uid: killed.append(pid), str(tmp_path / "s"),
                      setter, free)

    look()
    assert (killed, calls) == ([], [])
    look()
    room = agent.UPDATE_ROOM_MB
    given = ("systemctl", "set-property", "--runtime", "user-1000.slice", "MemoryMax=%dM" % (1007 + room),
             "MemoryHigh=%dM" % (879 + room))
    assert (killed, calls) == ([], [given])
    look()   # under its new MemoryHigh: no longer stuck
    # a round during the update keeps it, one after it puts the place's share back
    settings = {"memory_high_share": 0.1134, "occupied": [1, 2]}   # 879 MB
    swaps = tmp_path / "swaps"
    swaps.write_text(VPS1_SWAPS)
    agent.ceiling(7757, settings, str(root), setter, str(swaps), lambda *a: None)
    assert not [c for c in calls[1:] if "user-1000.slice" in c]
    # an older agent's round, still the one running this update, takes it back: given again
    (one / "memory.high").write_text("%d\n" % (879 * MB))
    look(), look()
    assert killed == [] and calls[-1][3] == "user-1000.slice" and len([c for c in calls if "--runtime" in c]) == 2
    # full again with its room: the biggest program goes, as ever, never the update
    (one / "memory.current").write_text("%d\n" % ((879 + room + 5) * MB))
    (one / "memory.stat").write_text("anon %d\nfile 0\n" % ((879 + room) * MB))
    look(), look()
    assert killed == [5895] and len([c for c in calls if "--runtime" in c]) == 2
    (session / "cgroup.procs").write_text("")
    agent.ceiling(7757, settings, str(root), setter, str(swaps), lambda *a: None)
    assert int((one / "memory.high").read_text()) // MB == 879


def test_a_server_short_of_memory_gives_no_room_to_an_update(tmp_path, monkeypatch):
    agent, root, proc, one = _stuck_place(tmp_path, monkeypatch)
    (one / "session-c20.scope").mkdir()
    (one / "session-c20.scope" / "cgroup.procs").write_text("84157\n")
    monkeypatch.setattr(agent.pwd, "getpwuid", lambda uid: pwd.struct_passwd(("bip", "x", uid, os.getgid(), "", "/h",
                                                                              "/bin/sh")))
    killed, calls = [], []
    for count in (1000, 1100):
        (one / "memory.events").write_text("high %d\n" % count)
        agent.unstick(str(root), str(tmp_path / "stuck.json"), str(proc), lambda pid, uid: killed.append(pid),
                      str(tmp_path / "s"), lambda *a: calls.append(a), 2 * agent.UPDATE_ROOM_MB - 1)
    assert (killed, calls) == ([5895], [])


def test_a_place_only_full_is_left_alone(tmp_path, monkeypatch):
    """Review 01/12 (A2): a browser with 7 ordinary pages and Hermes filled a place (swap part full, at its
    MemoryHigh, anon over 90 %) while its bridge answered in 2 ms (PSI full avg10 0.02): a tab was stopped where
    the kernel would have stopped nothing. Only a place whose programs wait on memory is stuck; nor one held by
    files in cache, nor one without a swap part."""
    healthy = "some avg10=1.20 avg60=0.80 avg300=0.30 total=1\nfull avg10=0.02 avg60=0.01 avg300=0.00 total=1\n"
    agent, root, proc, one = _stuck_place(tmp_path, monkeypatch, pressure=healthy)
    killed, stuck = [], tmp_path / "stuck.json"

    def look(count):
        (one / "memory.events").write_text("high %d\n" % count)
        agent.unstick(str(root), str(stuck), str(proc), lambda pid, uid: killed.append(pid), str(tmp_path / "s"))

    for count in (1000, 1100, 1200):
        look(count)
    assert killed == []
    (one / "memory.pressure").write_text("full avg10=71.00 avg60=50.00 avg300=15.00 total=1\n")
    (one / "memory.stat").write_text("anon %d\nfile %d\n" % (300 * MB, 560 * MB))   # files in cache
    for count in (1300, 1400, 1500):
        look(count)
    (one / "memory.stat").write_text("anon %d\nfile %d\n" % (852 * MB, 30 * MB))
    (one / "memory.swap.max").write_text("0\n")
    (one / "memory.swap.current").write_text("0\n")
    for count in (1600, 1700, 1800):
        look(count)
    assert killed == []


@pytest.mark.linux   # os.pidfd_open is Linux's (the Mac lane failed it, 1/12)
def test_a_place_gone_between_two_readings_leaves_the_disks_looked_at(tmp_path, monkeypatch):
    """Review of 23/12: its slice's file read as nothing, « None // MB » ended the whole look, own disks included."""
    agent, looked = _seat_agent(), []
    _places(agent, monkeypatch, {})
    monkeypatch.setattr(agent, "unstick", lambda: None // MB)
    monkeypatch.setattr(agent, "disk_quick", lambda: looked.append(True))
    assert agent.sample(str(tmp_path), str(tmp_path / "samples.json")) == 0 and looked


def test_a_program_is_stopped_through_a_pidfd_only_while_still_in_its_place(tmp_path):
    """No PID reused between the look and the kill: the pidfd is taken first, then the program is seen in the
    place's slice."""
    import subprocess
    agent = _seat_agent()
    child = subprocess.Popen(["sleep", "30"])
    try:
        with pytest.raises(OSError):
            agent.stop(child.pid, 1000, proc=str(tmp_path))   # no /proc entry here: refused
        (tmp_path / str(child.pid)).mkdir()
        (tmp_path / str(child.pid) / "cgroup").write_text("0::/user.slice/user-1001.slice/app.slice/x.service\n")
        with pytest.raises(OSError):
            agent.stop(child.pid, 1000, proc=str(tmp_path))   # another place's program: refused
        assert child.poll() is None
        (tmp_path / str(child.pid) / "cgroup").write_text("0::/user.slice/user-1000.slice/app.slice/x.service\n")
        agent.stop(child.pid, 1000, proc=str(tmp_path))
        assert child.wait(timeout=5) == -9
    finally:
        child.kill()
