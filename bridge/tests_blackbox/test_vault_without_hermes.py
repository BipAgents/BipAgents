"""The vault on the Rust engine, Hermes' program there or not (23/12: a fresh 1.3 install has none, and its vault refused
every agent). The person gives, changes and takes back a login, adds Home Assistant: nothing runs Hermes' Python."""
import json
import os
import shlex
import shutil
import sys

import pytest
from cryptography.fernet import Fernet

from bbkit.common import AUTH
from bbkit.servers import wait_until
from conftest import managed_install

LOGIN = {"label": "SNCF", "site": "sncf-connect.com", "identifier": "a@example.org", "password": "p1"}
# stands for Hermes' vault, and says each time it is asked
STORE = '''
import json, os, uuid
class VaultError(Exception): pass
class Meta:
    def __init__(self, d): self.d = d; self.id = d["id"]
    def to_dict(self): return self.d
class VaultStore:
    def __init__(self, base_dir):
        base_dir.mkdir(parents=True, exist_ok=True)
        from cryptography.fernet import Fernet
        self.key, self.enc = base_dir / "vault.key", base_dir / "vault.json.enc"
        if not self.key.exists(): self.key.write_bytes(Fernet.generate_key())
        self.box = Fernet(self.key.read_bytes())
        self.items = json.loads(self.box.decrypt(self.enc.read_bytes()))["items"] if self.enc.exists() else []
        open(os.path.expanduser("~/hermes-asked"), "a").write("x")
    def write(self): self.enc.write_bytes(self.box.encrypt(json.dumps({"items": self.items}).encode()))
    def add_item(self, kind, label, secret, origin=None):
        item = {"id": "vault_" + uuid.uuid4().hex[:8], "kind": kind, "label": label, "origin": origin, "secret": secret}
        self.items.append(item); self.write(); return Meta(item)
    def list_items(self): return [Meta(i) for i in self.items]
    def remove_item(self, id):
        self.items = [i for i in self.items if i["id"] != id]; self.write(); return True
'''


def install(bridges, fakes, *, program: bool, rust: bool = True, place: bool = False):
    bridge = bridges.new()
    bridge.config["sandbox"]["isolate"] = "on"
    home = managed_install(bridge, fakes, isolated=True, rust_agent=rust)
    bridge.config["hermes"].pop("root")
    if program:
        (home / "hermes-agent" / "agent").mkdir(parents=True)
        (home / "hermes-agent" / "agent" / "__init__.py").write_text("")
        (home / "hermes-agent" / "agent" / "vault_store.py").write_text(STORE)
        (home / "hermes-agent" / "hermes_bootstrap.py").write_text("")
        python = home / "tools" / "python-3.14.9" / "bin" / "python3"
        python.parent.mkdir(parents=True)
        python.write_text(f'#!/bin/sh\nexec "{sys.executable}" "$@"\n')
        python.chmod(0o755)
    if place:   # a place's settings name the server's shared Hermes, there or not
        bridge.config["cloud"] = True
        bridge.config["hermes"]["python"] = [str(home / "shared" / "bin" / "python3"), "-I"]
        bridge.config["hermes"]["root"] = str(home / "shared" / "hermes-agent")
    folder = home / "profiles" / "coach"
    folder.mkdir(parents=True)
    (folder / "config.yaml").write_text("model:\n  provider: lmstudio\nterminal:\n  backend: docker\n")
    return bridge.start(), home


def given(bridge, id):
    return next(i["agents"] for i in bridge.get("/v1/vault", headers=AUTH).json()["items"] if i["id"] == id)


def records(bridge):
    folder = bridge.state_dir / "vault"
    return json.loads(Fernet((folder / "vault.key").read_bytes().strip()).decrypt((folder / "vault.json.enc").read_bytes()))


def in_hermes_copy(home):
    folder = home / "profiles" / "coach" / "vault"
    if not (folder / "vault.json.enc").exists():
        return []
    return [i["secret"]["password"] for i in
            json.loads(Fernet((folder / "vault.key").read_bytes()).decrypt((folder / "vault.json.enc").read_bytes()))["items"]]


@pytest.mark.parametrize("kind", ["home", "place", "home with Hermes"])
def test_the_vault_works_whatever_hermes_is(bridges, fakes, kind):
    bridge, home = install(bridges, fakes, program=kind == "home with Hermes", place=kind == "place")
    [coach] = [a for a in bridge.get("/v1/vault", headers=AUTH).json()["agents"] if a["id"] == "coach"]
    assert (coach["can_hold"], coach["why"]) == (True, None)
    made = bridge.post("/v1/vault", headers=AUTH, json={**LOGIN, "agents": ["coach"]})
    assert made.status_code == 201 and made.json()["agents"] == ["coach"], made.text
    item = made.json()["id"]
    changed = bridge.patch(f"/v1/vault/{item}", headers=AUTH, json={"password": "p2"})
    assert changed.status_code == 200 and given(bridge, item) == ["coach"], changed.text
    assert records(bridge)[0]["secret"]["password"] == "p2"
    service = bridge.post("/v1/agents/coach/services", headers=AUTH,
                          json={"catalog": "home_assistant", "address": "ha.local:8123", "token": "t"})
    assert service.status_code == 201, service.text
    assert bridge.patch(f"/v1/vault/{item}", headers=AUTH, json={"agents": []}).status_code == 200
    assert given(bridge, item) == [] and in_hermes_copy(home) == []
    assert not (bridge.home / "hermes-asked").exists()


def test_a_vault_filled_through_hermes_goes_on_without_it(bridges, fakes):
    """The update from the Hermes engine: read as it was, changed and taken back here, the copy Hermes kept cleaned of
    it; back on Hermes (its program still there), it gets what was changed meanwhile, never what was taken back."""
    bridge, home = install(bridges, fakes, program=True, rust=False)
    ids = [bridge.post("/v1/vault", headers=AUTH, json={**LOGIN, "label": label, "site": f"{label}.example",
                                                        "password": label, "agents": ["coach"]}).json()["id"]
           for label in ("kept", "changed", "taken")]
    assert in_hermes_copy(home) == ["kept", "changed", "taken"]
    asked = bridge.home / "hermes-asked"
    bridge.stop()
    asked.unlink()
    aside = home.with_name("program")
    aside.mkdir()
    for name in ("hermes-agent", "tools"):
        shutil.move(home / name, aside / name)
    bridge.config["hermes"]["rust_agent"] = True
    bridge.start()
    assert all(given(bridge, i) == ["coach"] for i in ids)
    assert bridge.patch(f"/v1/vault/{ids[1]}", headers=AUTH, json={"password": "new"}).status_code == 200
    assert bridge.patch(f"/v1/vault/{ids[2]}", headers=AUTH, json={"agents": []}).status_code == 200
    assert in_hermes_copy(home) == ["kept"] and not asked.exists()
    bridge.stop()
    for name in ("hermes-agent", "tools"):
        shutil.move(aside / name, home / name)
    bridge.config["hermes"]["rust_agent"] = False
    bridge.start()
    assert wait_until(lambda: in_hermes_copy(home) == ["kept", "new"])
    assert [given(bridge, i) for i in ids] == [["coach"], ["coach"], []]


@pytest.mark.skipif(not os.environ.get("BRIDGE_BEFORE_CMD"), reason="the version before: BRIDGE_BEFORE_CMD")
def test_the_version_before_reads_what_this_one_wrote(bridges, fakes):
    bridge, _ = install(bridges, fakes, program=True)
    item = bridge.post("/v1/vault", headers=AUTH, json={**LOGIN, "agents": ["coach"]}).json()["id"]
    bridge.stop()
    bridge.command = shlex.split(os.environ["BRIDGE_BEFORE_CMD"])
    bridge.start()
    assert given(bridge, item) == ["coach"]
    assert bridge.patch(f"/v1/vault/{item}", headers=AUTH, json={"password": "p3"}).status_code == 200
    assert records(bridge)[0]["secret"]["password"] == "p3" and given(bridge, item) == ["coach"]
