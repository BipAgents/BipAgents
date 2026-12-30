"""« Passer à l'offre » on the computer's side (bridge-rs/src/send_to_place.rs): the phone gives the place's address and
code, the installer sends in a unit of its own (installer/tests/test_to_place.py has what it does there)."""
import fcntl
import hashlib
import json
import time

from bbkit.common import AUTH
from bbkit.servers import wait_until

CODE = "C4DS-0K95-JSJD-H76J"
ASK = {"address": "203.0.113.7:8701", "code": CODE}


def test_only_who_administers_a_computer_of_ones_own_sends_it(bridges):
    own = bridges.new("own").start()
    kept = own.state_dir / "agent-tools.json"
    kept.write_text(json.dumps({"tokens": {"wellness": hashlib.sha256(b"an-agents-own-token").hexdigest()}}))
    for headers in ({}, {"Authorization": "Bearer an-agents-own-token"}, {"Authorization": "Bearer a-familys-key"}):
        assert own.get("/v1/send", headers=headers).status_code == 401
        assert own.post("/v1/send", headers=headers, json=ASK).status_code == 401
        assert own.delete("/v1/send", headers=headers).status_code == 401
    assert own.commands.of("systemd-run") == []
    place = bridges.new(change=lambda c: c.update(cloud=True)).start()
    for answer in (place.get("/v1/send", headers=AUTH), place.post("/v1/send", headers=AUTH, json=ASK),
                   place.delete("/v1/send", headers=AUTH)):
        assert answer.status_code == 404
    # a phone with a key of its own administers it too, until that key goes
    key = own.post("/v1/device-keys", headers=AUTH, json={"name": "iPhone"}).json()
    phone = {"Authorization": f"Bearer {key['key']}"}
    assert own.get("/v1/send", headers=phone).json() == {"state": "none"}
    own.delete(f"/v1/device-keys/{key['id']}", headers=AUTH)
    assert own.post("/v1/send", headers=phone, json=ASK).status_code == 401


def test_the_code_goes_to_the_installer_unseen_and_one_send_at_a_time(bridges):
    b = bridges.new("own").start()
    file = b.home / ".local" / "state" / "bipagents" / "send.json"
    for wrong in ({}, {**ASK, "code": "C4DS"}, {**ASK, "address": "--yes"}, {**ASK, "address": "a b"}):
        assert b.post("/v1/send", headers=AUTH, json=wrong).status_code == 400
    started = b.post("/v1/send", headers=AUTH, json=ASK)
    assert started.status_code == 202 and started.json() == {"state": "preparing"}
    assert wait_until(lambda: b.commands.of("systemd-run"))
    [entry] = b.commands.entries("systemd-run")
    run = json.loads(file.read_text())["id"]
    assert entry["argv"][:5] == ["--user", "--unit", f"bipagents-send-{run}", "--collect", "--pipe"]
    assert entry["argv"][-6:-2] == ["send", ASK["address"], "--from-app", run]
    assert entry["stdin"].strip() == CODE.replace("-", "")
    hidden = CODE.replace("-", "")
    assert not [x for x in entry["argv"] if CODE in x or hidden in x]
    said = file.read_text() + json.dumps(b.logs())
    assert hidden not in said and CODE not in said
    assert b.post("/v1/send", headers=AUTH, json=ASK).status_code == 409
    # called off while nothing is stopped; then what the installer says
    assert b.delete("/v1/send", headers=AUTH).status_code == 204 and not file.exists()
    file.write_text(json.dumps({"id": "x", "state": "copying", "at": time.time()}))
    assert b.delete("/v1/send", headers=AUTH).status_code == 409
    file.write_text(json.dumps({"id": "x", "state": "failed", "at": 1, "error": "No.", "reason": "cut"}))
    assert b.get("/v1/send", headers=AUTH).json() == {"state": "failed", "error": "No.", "reason": "cut"}
    assert b.delete("/v1/send", headers=AUTH).status_code == 204
    assert b.get("/v1/send", headers=AUTH).json() == {"state": "none"}


def test_a_send_nothing_runs_any_more_is_over_and_its_copy_goes(bridges):
    b = bridges.new("own").start()
    folder = b.home / ".local" / "state" / "bipagents"
    folder.mkdir(parents=True, exist_ok=True)
    left = b.home / ".bipagents-send-abc"
    left.mkdir()
    (left / "export.bipagents").write_text("sealed")
    (folder / "send.json").write_text(json.dumps({"id": "x", "state": "copying", "at": time.time() - 61}))
    with open(folder / "send.lock", "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)   # it runs: a long copy
        assert b.get("/v1/send", headers=AUTH).json() == {"state": "copying"} and left.exists()
    now = b.get("/v1/send", headers=AUTH).json()   # this computer restarted in the middle
    assert now["state"] == "failed" and now["reason"] == "interrupted" and not left.exists()
    assert b.post("/v1/send", headers=AUTH, json=ASK).status_code == 202
