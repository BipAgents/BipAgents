"""An agent's first command, in the real podman's sandbox (27/12: on a new place of 1.3.2 every command failed, « local
Podman volume unavailable »). Everywhere else podman is the fake one, or the test makes the volumes itself: here nobody
has made any, as on a new place, and each way an agent comes to be is gone through. Linux with podman (the build
server, the release battery); GitHub's machines refuse it user namespaces."""
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from bbkit.common import AUTH, read_sse
from bbkit.servers import wait_until
from conftest import managed_install
from test_family_agent import make_family_agent
from test_rust_agent_122_parity import MockOpenAI
from test_threads_send import send

PODMAN = shutil.which("podman", path="/usr/bin:/bin")
pytestmark = pytest.mark.skipif(sys.platform != "linux" or not PODMAN or "GITHUB_ACTIONS" in os.environ,
                                reason="the real podman, on Linux")
IMAGE = "localhost/bipagents-sandbox:latest"


@pytest.fixture(scope="module")
def podman(tmp_path_factory):
    """The real one, with a store of its own that holds the agents' image and no volume; no network (its settings are
    the account's, shared with its other runs): the sandboxes have none. Called as podman(*args)."""
    root = tmp_path_factory.mktemp("podman")
    (root / "bin").mkdir()
    (root / "bin/podman").write_text(f'#!/bin/sh\n[ "$1" = network ] && exit 1\nexec {PODMAN} "$@"\n')
    (root / "bin/podman").chmod(0o755)
    env = {"XDG_DATA_HOME": f"{root}/store", "PATH": f"{root}/bin:/usr/bin:/bin",
           **{k: v for k, v in os.environ.items() if k == "XDG_RUNTIME_DIR"}}

    def call(*args):
        return subprocess.run(["podman", *args], env={**os.environ, **env}, check=True, text=True, capture_output=True).stdout

    # never the account's own store: every volume and container of this one goes
    assert call("info", "--format", "{{.Store.GraphRoot}}").startswith(f"{root}/store/")
    call("unshare", "true")   # the account's namespace, there before the bridge (its service may not make one)
    guard = Path(__file__).parents[2] / "bridge-rs/tests/guard"
    subprocess.run(["bash", guard / "image.sh"], env={**os.environ, **env}, check=True, capture_output=True)
    call("tag", "localhost/bip-guard:test", IMAGE)
    call.env = env
    yield call
    call("rm", "--all", "--force", "--time", "0")
    # (a removed container's own cleanup may still write there for a moment, seen red once on 30/12)
    call("unshare", "sh", "-c", 'umount -l "$0/containers/storage/overlay"; for n in 1 2 3 4 5; do rm -rf "$0" && exit; sleep 1; done; exit 1',
         f"{root}/store")


@pytest.fixture
def place(bridges, fakes, podman):
    """A place of the offer just installed: no agent yet, nothing in podman but the image."""
    model = MockOpenAI(lambda body: model.steps.pop(0) if body.get("stream") and model.steps else {"content": "Fait."}).start()
    model.steps = []
    b = bridges.new()
    b.config.update(agents={}, cloud=True, sandbox={**b.config["sandbox"], "isolate": "auto"})
    home = managed_install(b, fakes, agents=(), rust_agent=True, isolated=True, hub_url="http://127.0.0.1:1")
    (home / "config.yaml").write_text(
        f"model:\n  provider: custom\n  default: test-model\n  base_url: {model.url}\n  key_env: CUSTOM_MODEL_API_KEY\n"
        "terminal:\n  backend: docker\n")
    (home / ".env").write_text(f"CUSTOM_MODEL_API_KEY=synthetic-key\nTERMINAL_ENV=docker\nHERMES_DOCKER_BINARY={PODMAN}\n")
    b.env_extra = {**podman.env, "PATH": f"{podman.env['PATH'].split(':')[0]}:{b.fakebin}:/usr/bin:/bin"}
    # as the place's service: a program it starts gains no right
    b.command = ["setpriv", "--no-new-privs", *b.command]
    b.model = model
    podman("volume", "rm", "--all", "--force")
    yield b.start()
    model.stop()


def create(b, name):
    made = b.post("/v1/agents", headers=AUTH, json={"name": name, "kind": "daily"})
    assert made.status_code == 201, made.text
    return made.json()["id"]


def tool(name, **args):
    return {"tool_calls": [{"index": 0, "id": f"call_{name}", "type": "function",
                            "function": {"name": name, "arguments": json.dumps(args)}}]}


def works(b, agent, word):
    """A command, a file written then read again, one kept in its shared folder, one given to the person."""
    b.model.steps[:] = [
        tool("terminal", command=f"echo {word} > note.txt; echo {word} > /envoi/{word}.txt"),
        tool("terminal", command=f"echo {word} > /partage/{word}.txt"),
        tool("terminal", command=f"cat note.txt /partage/{word}.txt"),
        tool("read_file", path="/workspace/note.txt"),
        {"content": f"C'est dans /envoi/{word}.txt"}]
    thread = b.get("/v1/threads/main", params={"agent": agent}, headers=AUTH).json()["id"]
    sent = send(b, thread, f"{agent}-{word}-1", "Écris une note et donne-la moi.", agent=agent).json()
    with b.stream("GET", f"/v1/runs/{sent['run_id']}/events?agent={agent}", headers=AUTH) as response:
        end = read_sse(response)[-1]
    results = [m["content"] for m in b.model.calls[-1]["messages"] if m["role"] == "tool"][-4:]
    assert results[0].startswith("exit_code: 0") and results[2].count(word) == 2 and word in results[3], results
    assert [a["path"] for a in end[1]["attachments"]] == [f"/envoi/{word}.txt"], end
    given = b.get("/v1/media", params={"path": f"/envoi/{word}.txt", "agent": agent}, headers=AUTH)
    assert given.text == f"{word}\n", given.text


def test_every_way_an_agent_comes_to_be(place, podman):
    first = create(place, "Lilas")
    works(place, first, "premier")
    # deleted, then made again: works, and nothing is left of the one before, which no agent ever read
    assert place.delete(f"/v1/agents/{first}", headers=AUTH).is_success
    assert wait_until(lambda: not podman("volume", "ls", "--quiet"), timeout=10), podman("volume", "ls")
    first = create(place, "Lilas")
    works(place, first, "refait")
    # a second one, then an agent put aside (« Isoler »): nobody reads it, as the first one alone
    second = create(place, "Rose")
    works(place, second, "second")
    aside = create(place, "Iris")
    assert place.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": aside, "on": True}).is_success
    works(place, aside, "isole")
    # put back from a backup, or moved to another server: the bridge's files, none of podman's
    place.stop()
    podman("rm", "--all", "--force", "--time", "0")
    podman("volume", "rm", "--all", "--force")
    place.start()
    held = ("ps", "--all", "--quiet", "--filter", "label=bipagents.role=lecture")   # what each reads, made at start
    assert wait_until(lambda: len(podman(*held).split()) == 3, timeout=30)
    for agent in (first, second, aside):
        works(place, agent, "restaure")
    # the family's agent has no terminal at all
    make_family_agent(place, second)
    place.restart()
    place.model.steps[:] = [tool("terminal", command="echo non")]
    thread = place.get("/v1/threads/main", params={"agent": second}, headers=AUTH).json()["id"]
    assert send(place, thread, "famille-1", "Lance une commande.", agent=second).is_success
    assert wait_until(lambda: not place.model.steps, timeout=20)
    assert "terminal" not in {t["function"]["name"] for t in place.model.calls[-1]["tools"]}
