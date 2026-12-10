"""Review 02/12 of backup-stale-lock eeb8bc0b4 (memory shares: max_places, occupied places, reserve parts).
Red on eeb8bc0b4: each test is one defect of the review (passation-pro/briefs/review-backup-stale-lock.md)."""
import importlib.util
import json
import pwd
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
VPS1_SWAPS = ("Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n"
              "/swapfile                               file\t\t2097148\t\t0\t\t-2\n"
              "/dev/zram0                              partition\t1955836\t\t0\t\t100\n")


def _seat_agent():
    spec = importlib.util.spec_from_file_location("seat_agent_review", ROOT / "installer" / "cloud" / "seat-agent.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _server(agent, tmp_path, monkeypatch, count):
    uids = {("bip" if n == 1 else "bip%d" % n): 999 + n for n in range(1, count + 1)}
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

    def set_by_uid(settings):
        calls = []
        agent.ceiling(3826, settings, str(root), lambda *args: calls.append(args), swaps=str(swaps))
        return {int(call[2][5:-6]): call[3:6] for call in calls}
    return homes, root, set_by_uid


def test_review_b1_a_guichet_that_no_longer_sends_occupied_leaves_no_stale_list(tmp_path, monkeypatch):
    """B1: `occupied` is kept in settings.json and never dropped. A guichet that stops sending it (rolled back to a
    version before trim-extra-places 6bf1949) leaves the last list for good: a person paired after that is never in
    it, and the fallback (the places their app paired) never applies again: their place stays at the reserve's
    384 / 512 MB."""
    agent = _seat_agent()
    homes, _, set_by_uid = _server(agent, tmp_path, monkeypatch, 3)
    path = tmp_path / "settings.json"
    agent.keep_settings({"settings": {"clean_imports": False, "max_places": 3, "occupied": [1, 2]}}, str(path))
    # the guichet rolled back: its beat answers settings without max_places / occupied
    agent.keep_settings({"settings": {"clean_imports": False}}, str(path))
    # place 3 paired since (its pairing secret gone): someone's
    settings = json.loads(path.read_text())
    assert agent.occupied("3", settings), "a paired place stays a reserve place: %r" % settings
    assert set_by_uid(settings)[1002][0] != "MemoryHigh=%dM" % agent.RESERVE_HIGH_MB


def test_review_b2_the_place_running_the_server_s_shared_pocket_is_never_cut_to_a_reserve_part(tmp_path, monkeypatch):
    """B2: the server's Pocket voice server runs in the first place installed (bipagents-pocket.service, place 1:
    `PROTECTED_UNITS`), and serves every place's voices. Once place 1 is an empty reserve place (its person left,
    the place installed again), its slice gets RESERVE_HIGH_MB / +128 MB: its own ~290 MB at rest plus Pocket
    (~105 MB at rest for the ONNX server, more while it speaks) live over MemoryHigh, held back, swapped: every
    place's voice slowed."""
    agent = _seat_agent()
    _, root, set_by_uid = _server(agent, tmp_path, monkeypatch, 3)
    pocket = root / "user-1000.slice" / "user@1000.service" / "app.slice" / "bipagents-pocket.service"
    pocket.mkdir(parents=True)
    (pocket / "cgroup.procs").write_text("4242\n")
    got = set_by_uid({"max_places": 3, "occupied": [2, 3]})
    assert got[1000][0] != "MemoryHigh=%dM" % agent.RESERVE_HIGH_MB, got[1000]


def test_review_b3_more_people_than_max_places_never_overcommit_the_soft_shares(tmp_path, monkeypatch):
    """B3: place_count = min(accounts, max_places) even when more places than max_places are someone's (a server
    whose max_places was lowered under the places it already carried, as server 1's): each person then gets the
    share of max_places, and their MemoryHigh together pass the server's memory (4 x 1020 MB on 3826 MB), where
    before eeb8bc0b4 they shared 80 % of it."""
    agent = _seat_agent()
    _, _, set_by_uid = _server(agent, tmp_path, monkeypatch, 4)
    got = set_by_uid({"max_places": 3, "occupied": [1, 2, 3, 4]})
    total = sum(int(v[0].split("=")[1][:-1]) for v in got.values())
    # (fix, 02/12) the share of all 4 people, as before eeb8bc0b4: 80 % of the memory, but never under a place's
    # PLACE_FLOOR_MB (place-hard-cap: 4 x 768 = 3072 MB, 11 MB over the 80 %, as it already was)
    before = agent.limits(3826, 4, {}, agent.swap_sizes(str(tmp_path / "swaps")))
    assert all(v[0] == "MemoryHigh=%dM" % before["MemoryHigh"] for v in got.values()), got
    assert total <= max(3826 * agent.MEMORY_FOR_PLACES, 4 * agent.PLACE_FLOOR_MB), (total, got)


def test_review_m5_a_beat_between_long_orders_applies_the_memory_settings_too(monkeypatch):
    """m5 (fix 02/12): during a wave's long orders the beats in between left the settings, so a person given a
    reserve place then stayed at its 384 / 512 MB for tens of minutes. They are kept and applied at once."""
    agent = _seat_agent()
    kept, applied = [], []
    answer = {"settings": {"max_places": 3, "occupied": [1, 2, 3]}}
    monkeypatch.setattr(agent, "call", lambda *a, **k: answer)
    monkeypatch.setattr(agent, "vitals", lambda: {"memory_mb": 3826})
    monkeypatch.setattr(agent, "beat_of", lambda *a, **k: {})
    monkeypatch.setattr(agent, "keep_offer_cards", lambda answer: None)
    monkeypatch.setattr(agent, "keep_settings", lambda answer: kept.append(answer))
    monkeypatch.setattr(agent, "read_json", lambda path: {"occupied": [1, 2, 3]} if path == agent.SETTINGS else {})
    monkeypatch.setattr(agent, "ceiling", lambda memory_mb, settings: applied.append((memory_mb, settings)))
    agent.Beating({}, {})._beat()
    assert kept == [answer] and applied == [(3826, {"occupied": [1, 2, 3]})]


def test_the_soft_share_is_cut_for_the_people_not_for_max_places(tmp_path, monkeypatch):
    """09/12, server 1 (3826 MB, max_places 3): two people and an empty reserve each had 1018 MB, the share of three
    people; the two places sat at it all day. The soft share is now the people's: 80 % of the memory less the
    reserve's RESERVE_HIGH_MB, for two. Their hard part stays cut for max_places (never more than half the server)."""
    agent = _seat_agent()
    _, _, set_by_uid = _server(agent, tmp_path, monkeypatch, 3)
    got = set_by_uid({"max_places": 3, "occupied": [1, 2]})
    expected = int((3826 * agent.MEMORY_FOR_PLACES - agent.RESERVE_HIGH_MB) / 2)
    assert expected == 1338
    assert got[1000][0] == got[1001][0] == "MemoryHigh=%dM" % expected
    assert got[1002][0] == "MemoryHigh=%dM" % agent.RESERVE_HIGH_MB
    # the people's and the reserve's MemoryHigh together stay within the 80 %
    assert sum(int(v[0].split("=")[1][:-1]) for v in got.values()) <= 3826 * agent.MEMORY_FOR_PLACES
    hard = agent.limits(3826, 3, {}, agent.swap_sizes(str(tmp_path / "swaps")))
    assert got[1000][1:] == ("MemoryMax=%dM" % (expected + agent.MAX_ABOVE_HIGH_MB), "MemorySwapMax=%dM" % (
        hard["MemoryMax"] + hard["MemorySwapMax"] - expected - agent.MAX_ABOVE_HIGH_MB))
    # a person arrives on the reserve: three people's shares at the next beat
    got = set_by_uid({"max_places": 3, "occupied": [1, 2, 3]})
    assert {v[0] for v in got.values()} == {"MemoryHigh=%dM" % int(3826 * agent.MEMORY_FOR_PLACES / 3)}
    # one person alone with two reserves: never more than the server's half-rule part allows
    got = set_by_uid({"max_places": 3, "occupied": [1]})
    one = int(got[1000][0].split("=")[1][:-1])
    # (review 10/12) within its hard part less its swap part and its step over MemoryHigh
    whole = hard["MemoryMax"] + hard["MemorySwapMax"]
    assert one == min(int(3826 * agent.MEMORY_FOR_PLACES - 2 * agent.RESERVE_HIGH_MB),
                      whole - agent.SWAP_PART_MIN_MB - agent.MAX_ABOVE_HIGH_MB,
                      3826 - agent.SYSTEM_MB - agent.MAX_ABOVE_HIGH_MB) == 1408
    assert int(got[1000][1].split("=")[1][:-1]) <= 3826 - agent.SYSTEM_MB
