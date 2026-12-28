"""Alex 28/12: his agent at home notes his night every morning in the SQLite database of its folder, and renews its
connectors' tokens; programs of the computer (his watch's connector) write both too. Since the guarded view of 20/12:
« attempt to write a readonly database ». With the real podman, files older than the update, three mornings in a row,
the bridge restarted before the last one as an update does."""
import shutil
import sqlite3
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_first_agent_podman import IMAGE, podman, pytestmark, tool  # noqa: F401 (fixture, mark)
from test_routine_approvals import approvals, run_now
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge

DATA, TOKENS = "/home/hermes/.hermes/profiles/wellness/data", "/home/hermes/.garmin-mcp"
MORNING = f"""import os, sqlite3, sys
def base():
    db = sqlite3.connect('{DATA}/sommeil.db', timeout=5)
    with db: db.execute('insert into nuits values (?)', (sys.argv[1],))
def in_place():
    with open('{TOKENS}/oauth1.json', 'w') as f: f.write(sys.argv[1])
def replaced():
    with open('{TOKENS}/oauth2.new', 'w') as f: f.write(sys.argv[1])
    os.replace('{TOKENS}/oauth2.new', '{TOKENS}/oauth2.json')
for step in (base, in_place, replaced):
    try: step(); print(step.__name__, 'ok')
    except Exception as e: print(step.__name__, 'refused:', e)
"""


@pytest.mark.parametrize("journal", ["delete", "wal"])
@pytest.mark.parametrize("adopted", [False, True], ids=["folder", "volume"])
def test_an_agent_at_home_writes_its_folders_every_morning(bridges, podman, tmp_path, adopted, journal):  # noqa: F811
    mounts = []
    for name, target in (("data", DATA), ("jetons", TOKENS)):
        folder, volume = tmp_path / name, f"bipagents-wellness-{name}-{journal}"
        if adopted:   # `bipagents sandbox adopt --link`: the folder is a named volume, a link at its old place
            podman("volume", "create", volume)
            folder.symlink_to(podman("volume", "inspect", "--format", "{{.Mountpoint}}", volume).strip())
        else:
            folder.mkdir()
        mounts.append(f"{volume}:{target}" if adopted else f"{folder}:{target}:z")
    data, tokens = tmp_path / "data", [tmp_path / "jetons/oauth1.json", tmp_path / "jetons/oauth2.json"]
    (data / "matin.py").write_text(MORNING)
    connector = sqlite3.connect(data / "sommeil.db", timeout=5)   # stays open, as the connector's
    assert connector.execute(f"pragma journal_mode={journal}").fetchone() == (journal,)
    with connector:
        connector.execute("create table nuits (qui text)")

    def computer_writes(what):
        with connector:
            connector.execute("insert into nuits values (?)", (what,))
        for token in tokens:
            token.write_text(what)

    computer_writes("avant")
    results = []

    def reply(body):
        if not body.get("stream"):
            return {"content": "Sommeil"}
        done = [m["content"] for m in body["messages"] if m["role"] == "tool"]
        if not done:
            return tool("terminal", command=f"python3 {DATA}/matin.py matin-{len(results) + 1}")
        results.append(done[-1])
        return {"content": "C'est noté."}

    def prepare(b):
        b.env_extra = {**podman.env, "PATH": f"{podman.env['PATH'].split(':')[0]}:{b.fakebin}:/usr/bin:/bin"}
        profile = Path(b.config["hermes"]["home"]) / "profiles/wellness"
        with (profile / "config.yaml").open("a") as out:
            out.write(f"terminal:\n  backend: podman\n  docker_image: {IMAGE}\n  docker_network: false\n"
                      f"  docker_volumes: {mounts}\n")
        with (profile / ".env").open("a") as out:
            out.write(f"HERMES_DOCKER_BINARY={shutil.which('podman', path=podman.env['PATH'])}\n")

    model = MockOpenAI(reply).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url, local=True, prepare=prepare)
        job = bridge.post("/v1/agents/wellness/routines", headers=AUTH, json={
            "name": "Sommeil", "schedule": "every day at 08:00", "prompt": "Note ma nuit."}).json()["job"]
        for day in (1, 2, 3):
            if day == 3:
                bridge.restart()
            run_now(bridge, job)
            assert wait_until(lambda: len(results) == day, timeout=60), (results, approvals(bridge))
            assert results[-1].split("\n")[:4] == ["exit_code: 0", "base ok", "in_place ok", "replaced ok"], results
            assert [token.read_text() for token in tokens] == [f"matin-{day}"] * 2
            computer_writes(f"montre-{day}")
            assert wait_until(lambda: bridge.get("/v1/agents/wellness/routines", headers=AUTH).json()["jobs"][0]
                              ["state"] != "running", timeout=15)
        assert not approvals(bridge)
        assert [who for who, in connector.execute("select qui from nuits")] == [
            "avant", "matin-1", "montre-1", "matin-2", "montre-2", "matin-3", "montre-3"]
        assert connector.execute("pragma integrity_check").fetchone() == ("ok",)
    finally:
        connector.close()
        model.stop()
