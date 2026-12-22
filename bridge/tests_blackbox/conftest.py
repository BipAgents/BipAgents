"""The black-box suite's fixtures: the fakes (started once), the fake executables, an APNs key, and the bridges of each
test (separate processes, `BRIDGE_CMD`). Nothing here imports the bridge's code."""
from __future__ import annotations

import contextlib
import json
import os
import signal
import sqlite3
import sys
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any
from zoneinfo import ZoneInfo

import pytest
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from bbkit.bridge import Bridge, Bridges, patched_hermes  # noqa: E402
from bbkit.common import AUTH  # noqa: E402
from bbkit.fakebin import install  # noqa: E402
from bbkit.fakes import Fakes  # noqa: E402
from bbkit.mcp import TOKEN, give_token  # noqa: E402
from bbkit.parts import files_of  # noqa: E402


def pytest_configure(config):
    config.addinivalue_line("markers", "slow: waits for the bridge's own timers (10 s and more); -m 'not slow' skips them")
    config.addinivalue_line("markers", "serial: never beside other tests (scripts/blackbox-parallel.sh runs these after "
                                       "the parallel pass, alone)")
    # A run stopped with `kill` ends like Ctrl-C: the test's bridges are stopped. They run in a session of their own
    # (`start_new_session`), so a run killed plainly left its bridge running on, timers and ports (2026-11-01).
    signal.signal(signal.SIGTERM, _interrupted)
    # xdist would hand out the files with the most tests first: the longest first instead (below)
    config.option.loadscopereorder = False


def _interrupted(signum, frame):
    raise KeyboardInterrupt(f"signal {signum}")


# In parallel (pytest-xdist, `--dist loadfile`: a file's tests stay together, in their order, on one worker), the
# longest files are handed out first, so the run does not end on one long file started last: `durations.json` holds
# each file's seconds on the build server (scripts/blackbox-parallel.sh --durations writes it again). A file not in it
# counts as a long one (a new file: early rather than last). A serial run keeps the files' own order.
DURATIONS = Path(__file__).with_name("durations.json")


def pytest_collection_modifyitems(config, items):
    try:
        seconds = json.loads(DURATIONS.read_text())
    except (OSError, ValueError):
        seconds = {}
    if part := os.environ.get("BB_PART"):   # this machine's share of the files (bbkit/parts.py)
        mine = files_of(part, (item.path.name for item in items), seconds)
        config.hook.pytest_deselected(items=[item for item in items if item.path.name not in mine])
        items[:] = [item for item in items if item.path.name in mine]
    if not os.environ.get("PYTEST_XDIST_WORKER"):
        return
    unknown = max(seconds.values(), default=0)
    first = {}
    for i, item in enumerate(items):
        first.setdefault(item.path.name, i)
    items.sort(key=lambda item: (-seconds.get(item.path.name, unknown), first[item.path.name]))


@pytest.fixture(scope="session")
def all_fakes():
    fakes = Fakes().start()
    yield fakes
    fakes.stop()


@pytest.fixture
def fakes(all_fakes):
    all_fakes.reset()
    yield all_fakes
    all_fakes.release()


@pytest.fixture(scope="session")
def fakebin(tmp_path_factory) -> Path:
    return install(tmp_path_factory.mktemp("bin"))


@pytest.fixture(scope="session")
def p8_path(tmp_path_factory) -> str:
    key = ec.generate_private_key(ec.SECP256R1())
    pem = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                            serialization.NoEncryption())
    path = tmp_path_factory.mktemp("apns") / "AuthKey_TESTKEY123.p8"
    path.write_bytes(pem)
    os.chmod(path, 0o600)
    return str(path)


@pytest.hookimpl(hookwrapper=True)
def pytest_runtest_makereport(item, call):
    outcome = yield
    report = outcome.get_result()
    setattr(item, f"report_{report.when}", report)


@pytest.fixture
def bridges(request, tmp_path, fakes, fakebin, p8_path):
    made = Bridges(tmp_path, fakes, fakebin, p8_path)
    yield made
    made.stop()
    failed = getattr(request.node, "report_call", None)
    if failed is not None and failed.failed:
        for bridge in made.made:   # shown under « Captured stdout teardown »
            print(f"\n----- {bridge.name}'s log ({bridge.log_path}) -----\n{bridge.log_tail(80)}")


@pytest.fixture
def bridge(bridges) -> Bridge:
    """The default bridge (tests/conftest.py's `client`), started."""
    return bridges.new().start()


@pytest.fixture(params=["UTC", "Europe/Paris"])
def phone_zone(request):
    return request.param


@pytest.fixture(params=[-1, 0, 1], ids=["22h30Z", "23h30Z", "00h30Z"])
def midnight(request, phone_zone):
    """Start a UTC bridge on either side of both midnights. Date inputs follow the phone, never pytest's host."""
    now = datetime(2026, 12, 19, 23, 30, tzinfo=timezone.utc) + timedelta(hours=request.param)
    today = now.astimezone(ZoneInfo(phone_zone)).date()

    def start(bridge):
        clock = bridge.root / "clock"
        clock.write_text(str(now.timestamp()))
        bridge.env_extra["BB_CLOCK"] = str(clock)
        bridge.start()
        response = bridge.put("/v1/time/device", headers=AUTH, json={"time_zone": phone_zone})
        assert response.status_code == 200 and response.json()["time_zone"] == phone_zone, response.text
        return lambda days: (today + timedelta(days=days)).isoformat()

    return start


def managed_install(bridge: Bridge, fakes, agents=("coach",), **hermes: Any) -> Path:
    """`[hermes]` set: this install manages its own Hermes (the fake one, its profiles under the test's folder) and
    serves `agents` from the hub (`<hub>/p/<name>`). Returns the hub's HERMES_HOME."""
    home = bridge.root / ".hermes"
    (home / "profiles").mkdir(parents=True, exist_ok=True)
    # the install's model: the person's own (LM Studio), so its agents are not « outside » (agent_shared_memory.rs: a
    # model the bridge cannot tell is protected as outside); a test writes its own over it
    if not (home / "config.yaml").exists():
        (home / "config.yaml").write_text("model:\n  provider: lmstudio\n")
    bridge.config["hermes"] = {"root": patched_hermes(bridge.root), "bin": str(bridge.fakebin / "hermes"),
                               "home": str(home), "hub_url": fakes.hermes.url, **hermes}
    # no space starts here unless a test sets `[spaces]` itself: a project agent's move out of the hub (made at once
    # since 24/11, own_space.rs) fails at once instead of waiting two minutes for a gateway nobody starts
    bridge.config.setdefault("spaces", {"start": "exit 3"})
    for name in agents:
        bridge.config["agents"][name] = {"display_name": name.title(), "hermes_url": f"{fakes.hermes.url}/p/{name}",
                                         "hermes_key": "k" * 32}
    return home


@pytest.fixture(params=["hermes", "rust"])
def engine(request, bridges, fakes, monkeypatch) -> str:
    """The test on both engines (22/12: the Carnet's tests ran on Hermes alone while places run the Rust one). On
    « rust », every bridge of the test runs it, and the fakes' `hermes.add_session` writes the conversation where that
    engine keeps it, its agent's own state.db, instead of the fake Hermes."""
    if request.param == "hermes":
        return "hermes"
    schema = Path(__file__).parents[2] / "bridge-rs" / "tests" / "golden" / "hermes_state_schema.sql"
    waiting, folders = [], []

    def write(session_id, messages, title="Discussion", last_active=0.0, agent="", **extra):
        if not folders:
            waiting.append((session_id, messages, title, last_active, agent))
            return
        folder = folders[-1] / (agent or "wellness")
        folder.mkdir(parents=True, exist_ok=True)
        with contextlib.closing(sqlite3.connect(folder / "state.db", timeout=20)) as db, db:
            db.executescript(schema.read_text())
            first = last_active - len(messages) * 1e-5
            # (given again with more: only what is new is added, as the engine does)
            [known] = db.execute("SELECT COUNT(*) FROM messages WHERE session_id = ?", (session_id,)).fetchone()
            db.execute("INSERT INTO sessions (id, source, title, started_at, last_activity_at, message_count)"
                       " VALUES (?1, 'api_server', ?2, ?3, ?4, ?5) ON CONFLICT (id) DO UPDATE SET"
                       " last_activity_at = ?4, message_count = ?5",
                       (session_id, title, first, last_active, len(messages)))
            for n, m in list(enumerate(messages, start=1))[known:]:
                calls = json.dumps(m["tool_calls"]) if m.get("tool_calls") else None
                db.execute("INSERT INTO messages (session_id, role, content, tool_calls, timestamp, message_uid)"
                           " VALUES (?, ?, ?, ?, ?, ?)", (session_id, m["role"], m["content"], calls,
                                                          m.get("timestamp", first + n * 1e-5), f"{session_id}-{n}"))

    def new(*args, **kwargs):
        bridge = make(*args, **kwargs)
        start = bridge.start

        def on_rust(*a, **k):
            hermes = bridge.config.setdefault("hermes", {})
            # (the HOME's own Hermes folder: its config says the install's model is the person's, bbkit/bridge.py)
            home = Path(hermes.setdefault("home", str(bridge.home / ".hermes")))
            hermes["rust_agent"] = True
            for name in map(str.lower, bridge.config["agents"]):
                folder = home / "profiles" / name
                folder.mkdir(parents=True, exist_ok=True)
                if not (folder / "config.yaml").exists():
                    # its tools' entry there already, with the tests' token: the bridge makes no other at its start
                    token = TOKEN if name == "wellness" else f"{TOKEN}-{name}"
                    (folder / "config.yaml").write_text(
                        "model:\n  provider: lmstudio\nmcp_servers:\n  bipagents:\n"
                        f"    url: http://127.0.0.1:{bridge.port}/v1/agent-tools/mcp\n"
                        f"    headers:\n      Authorization: Bearer {token}\n    call_context: true\n")
                    give_token(bridge, name, token)
            folders.append(home / "profiles")
            while waiting:
                write(*waiting.pop(0))
            return start(*a, **k)
        bridge.start = on_rust
        return bridge
    make = bridges.new
    monkeypatch.setattr(bridges, "new", new)
    monkeypatch.setattr(fakes.hermes, "add_session", write)
    return "rust"


def profile(home: Path, name: str) -> Path:
    folder = home / "profiles" / name
    folder.mkdir(parents=True, exist_ok=True)
    return folder


def marked(folder: Path) -> bool:
    """Whether a profile has Hermes' Bot Mode mark (`ui_meta.hermes-bots` in its profile.yaml): its Bot Chat then
    gets Hermes' own message_agent. The bridge marks only an agent that writes to another household (peers.rs)."""
    import yaml
    path = folder / "profile.yaml"
    data = yaml.safe_load(path.read_text()) if path.exists() else None
    return "hermes-bots" in ((data or {}).get("ui_meta") or {})


def servers(folder: Path) -> dict:
    """The `mcp_servers` of a profile's config.yaml (the bridge writes its entries there itself)."""
    import yaml
    path = folder / "config.yaml"
    data = yaml.safe_load(path.read_text()) if path.exists() else None
    return (data or {}).get("mcp_servers") or {}


def wait_registered(bridge: Bridge, agents) -> None:
    """At start, the bridge gives each agent it manages its tools (its entry written into the profile, in the
    background, then the card payment and vault account entries where they are offered): waited for, so a test's
    own commands and token come after them."""
    from bbkit.servers import wait_until

    def done() -> bool:
        tokens = bridge.state_dir / "agent-tools.json"   # written after the entry: a test's own token comes after
        kept = set(json.loads(tokens.read_text())["tokens"]) if tokens.exists() else set()
        return set(agents) <= kept
    assert wait_until(done, timeout=15), bridge.commands.of("hermes")
    # The other entries follow the `bipagents` one: done when no new command came for a while (a slow runner).
    count = [len(bridge.commands.of("hermes")), time.monotonic()]

    def quiet() -> bool:
        now = len(bridge.commands.of("hermes"))
        if now != count[0]:
            count[:] = [now, time.monotonic()]
        return time.monotonic() - count[1] > 0.5
    assert wait_until(quiet, timeout=15), bridge.commands.of("hermes")
