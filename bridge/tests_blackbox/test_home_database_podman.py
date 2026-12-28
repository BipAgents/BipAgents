"""Alex 28/12: his agent at home notes his night every morning in the SQLite database of a folder of his, which programs
of the computer (his watch's connector) write too. Since the guarded view of 20/12: « attempt to write a readonly
database ». With the real podman, a database older than the update, two mornings in a row."""
import shutil
import sqlite3
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_first_agent_podman import IMAGE, podman, pytestmark, tool  # noqa: F401 (fixture, mark)
from test_routine_approvals import approvals, run_now
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge

NOTE = """import sqlite3, sys
db = sqlite3.connect('/data/suivi/sommeil.db', timeout=5)
with db: db.execute('insert into nuits values (?)', (sys.argv[1],))
print(db.execute('select count(*) from nuits').fetchone()[0], 'nuits')
"""


@pytest.mark.parametrize("journal", ["delete", "wal"])
@pytest.mark.parametrize("adopted", [False, True], ids=["folder", "volume"])
def test_an_agent_at_home_writes_its_database_every_morning(bridges, podman, tmp_path, adopted, journal):  # noqa: F811
    folder = source = tmp_path / "suivi"
    if adopted:   # `bipagents sandbox adopt --link`: the folder is a named volume, a link at its old place
        source = f"bipagents-wellness-suivi-{journal}"
        podman("volume", "create", source)
        folder.symlink_to(podman("volume", "inspect", "--format", "{{.Mountpoint}}", source).strip())
    else:
        folder.mkdir()
    (folder / "noter.py").write_text(NOTE)
    connector = sqlite3.connect(folder / "sommeil.db", timeout=5)   # stays open, as the connector's
    assert connector.execute(f"pragma journal_mode={journal}").fetchone() == (journal,)
    with connector:
        connector.execute("create table nuits (qui text)")
        connector.execute("insert into nuits values ('avant')")
    results = []

    def reply(body):
        if not body.get("stream"):
            return {"content": "Sommeil"}
        done = [m["content"] for m in body["messages"] if m["role"] == "tool"]
        if not done:
            return tool("terminal", command=f"python3 /data/suivi/noter.py matin-{len(results) + 1}")
        results.append(done[-1])
        return {"content": "C'est noté."}

    def prepare(b):
        b.env_extra = {**podman.env, "PATH": f"{podman.env['PATH'].split(':')[0]}:{b.fakebin}:/usr/bin:/bin"}
        profile = Path(b.config["hermes"]["home"]) / "profiles/wellness"
        with (profile / "config.yaml").open("a") as out:
            out.write(f"terminal:\n  backend: podman\n  docker_image: {IMAGE}\n  docker_network: false\n"
                      f"  docker_volumes: ['{source}:/data/suivi{'' if adopted else ':z'}']\n")
        with (profile / ".env").open("a") as out:
            out.write(f"HERMES_DOCKER_BINARY={shutil.which('podman', path=podman.env['PATH'])}\n")

    model = MockOpenAI(reply).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url, local=True, prepare=prepare)
        job = bridge.post("/v1/agents/wellness/routines", headers=AUTH, json={
            "name": "Sommeil", "schedule": "every day at 08:00", "prompt": "Note ma nuit."}).json()["job"]
        for day in (1, 2):
            run_now(bridge, job)
            assert wait_until(lambda: len(results) == day, timeout=60), (results, approvals(bridge))
            assert results[-1].startswith("exit_code: 0"), results
            with connector:
                connector.execute("insert into nuits values (?)", (f"montre-{day}",))
            assert wait_until(lambda: bridge.get("/v1/agents/wellness/routines", headers=AUTH).json()["jobs"][0]
                              ["last_run_at"] != job.get("last_run_at"), timeout=15)
            job = bridge.get("/v1/agents/wellness/routines", headers=AUTH).json()["jobs"][0]
        assert not approvals(bridge)
        assert [who for who, in connector.execute("select qui from nuits")] == [
            "avant", "matin-1", "montre-1", "matin-2", "montre-2"]
        assert connector.execute("pragma integrity_check").fetchone() == ("ok",)
    finally:
        connector.close()
        model.stop()
