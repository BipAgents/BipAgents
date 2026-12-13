"""A broken trigger registry is never a new installation or a deletion."""
import json
import stat

import pytest

from bbkit.common import AUTH
from test_triggers import make, setup, turns


@pytest.mark.parametrize("damage", ["truncated", "utf8", "wrong", "missing_field", "directory", "dangling"])
def test_trigger_registry_fault(bridges, fakes, damage):
    b = setup(bridges, fakes, batch_seconds=3600, hook_per_minute=1)
    b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
    b.start()
    path = b.state_dir / "triggers.json"
    assert b.get("/v1/triggers", headers=AUTH).json() == {"items": []}
    assert not path.exists()

    def add(name):
        return make(b, agent="wellness", name=name, prompt="Note.", kind="link")

    first, second = add("Avant"), add("Voisin")
    link = first["link"]["path"]
    endpoint = "/v1/triggers/" + first["id"]
    assert b.post(link, json={"text": "kept"}).status_code == 202
    b.stop()
    original = path.read_bytes()
    prior = json.loads(original)["triggers"]
    assert len(prior) == 2 and prior[0]["events_total"] == len(prior[0]["pending"]) == 1
    if damage == "directory":
        path.unlink()
        path.mkdir(mode=0o700)
        (path / "untouched").write_bytes(original)
    elif damage == "dangling":
        path.unlink()
        path.symlink_to("absent-trigger-fixture")
    else:
        damaged = {
            "truncated": original.rstrip()[:-1], "utf8": b"\xff" + original,
            "wrong": b'{"triggers":false}', "missing_field": b'{"routines":[]}',
        }[damage]
        path.write_bytes(damaged)
    before = path.lstat()

    def intact():
        now = path.lstat()
        assert (now.st_dev, now.st_ino, now.st_mode, now.st_mtime_ns) == (
            before.st_dev, before.st_ino, before.st_mode, before.st_mtime_ns)
        if damage == "directory":
            assert list(path.iterdir()) == [path / "untouched"]
            assert (path / "untouched").read_bytes() == original
        elif damage == "dangling":
            assert str(path.readlink()) == "absent-trigger-fixture" and not path.exists()
        else:
            assert path.read_bytes() == damaged
        assert not turns(fakes)

    def rejected(response):
        intact()
        assert response.status_code == 503
        assert response.json() == {"detail": "Trigger storage unavailable. Check the registry before trying again."}
        assert "Retry-After" not in response.headers

    b.start(write=False)
    intact()
    rejected(b.post("/v1/agents/wellness/triggers", headers=AUTH,
                    json={"name": "Refus", "prompt": "Note.", "kind": "link"}))
    rejected(b.get("/v1/triggers", headers=AUTH))
    rejected(b.patch(endpoint, headers=AUTH, json={"enabled": False}))
    rejected(b.delete(endpoint, headers=AUTH))
    rejected(b.post(endpoint + "/link", headers=AUTH))
    rejected(b.post(endpoint + "/run", headers=AUTH, json={"text": "refused"}))
    rejected(b.post(link, json={"text": "refused"}))
    rejected(b.post("/v1/approve", headers=AUTH,
                    json={"agent": "wellness", "run_id": "bip-trig-0123456789ab", "choice": "once"}))
    b.stop()
    intact()

    # Explicit repair while stopped. Restore the exact queued event and its neighbour.
    if damage == "directory":
        (path / "untouched").unlink()
        path.rmdir()
    elif damage == "dangling":
        path.unlink()
    path.write_bytes(original)
    path.chmod(0o600)
    b.start(write=False)
    third = add("Après")
    b.restart(write=False)
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    rows = json.loads(path.read_bytes())["triggers"]
    assert rows[:-1] == prior and rows[-1]["id"] == third["id"]
    assert {t["id"] for t in b.get("/v1/triggers", headers=AUTH).json()["items"]} == {
        first["id"], second["id"], third["id"]}
    assert b.delete(endpoint, headers=AUTH).status_code == 200
    assert b.delete(endpoint, headers=AUTH).status_code == 404
    assert b.post(link, json={"text": "revoked"}).status_code == 404
    assert not turns(fakes)
