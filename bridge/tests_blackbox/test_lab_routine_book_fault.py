"""A broken routine book must survive a rejected edit and a bridge restart."""
import json
import stat

import pytest

from bbkit.common import AUTH
from test_lab_automations import pilot
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge


@pytest.mark.parametrize("damage", ["truncated", "invalid_utf8", "wrong_type", "directory"])
@pytest.mark.parametrize("operation", ["create", "patch", "delete"])
def test_unreadable_book_is_not_a_new_account(bridges, damage, operation):
    calls = []

    def answer(body):
        if body.get("stream"):
            calls.append(1)
        return {"content": "Unexpected scheduled run"}

    fake = MockOpenAI(answer).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        pilot(b)
        path = b.state_dir / "routines.json"
        endpoint = "/v1/agents/wellness/routines"

        def create(name):
            return b.post(endpoint, headers=AUTH, json={
                "name": name, "schedule": "every 24h", "prompt": "Fais le bilan " + name,
            })

        def add(name):
            response = create(name)
            assert response.status_code == 200
            return response.json()["job"]["id"]

        def persisted():
            assert stat.S_IMODE(path.stat().st_mode) == 0o600
            rows = json.loads(path.read_bytes())["routines"]
            result = {r["id"]: r for r in rows}
            assert len(result) == len(rows)
            return result

        first, second = add("Avant"), add("Voisin")
        b.stop()
        original = path.read_bytes()
        prior = persisted()
        assert first != second and {first, second} <= prior.keys()
        if damage == "directory":
            path.unlink()
            path.mkdir(mode=0o700)
            (path / "untouched").write_bytes(original)
        else:
            damaged = {
                "truncated": original.rstrip()[:-1],
                "invalid_utf8": b"\xff" + original,
                "wrong_type": b'{"routines":false,"attempts":{"fixture":1}}',
            }[damage]
            path.write_bytes(damaged)
        before = path.lstat()

        def intact():
            current = path.lstat()
            assert (current.st_dev, current.st_ino, current.st_mode, current.st_mtime_ns) == (
                before.st_dev, before.st_ino, before.st_mode, before.st_mtime_ns)
            if damage == "directory":
                assert list(path.iterdir()) == [path / "untouched"]
                assert (path / "untouched").read_bytes() == original
            else:
                assert path.read_bytes() == damaged

        b.start(write=False)
        intact()
        if operation == "create":
            response = create("Refus")
        elif operation == "patch":
            response = b.patch(f"/v1/routines/{first}", headers=AUTH, json={"name": "Refus"})
        else:
            response = b.delete(f"/v1/routines/{second}", headers=AUTH)
        intact()
        # A storage fault is neither a missing job nor an empty account.
        unavailable = {"detail": "Routine storage unavailable. Check the registry before trying again."}
        assert response.status_code == 503
        assert response.json() == unavailable
        listing = b.get(endpoint, headers=AUTH)
        assert listing.status_code == 503
        assert listing.json() == unavailable
        intact()
        b.stop()
        intact()
        # Explicit fixture repair while stopped. No repair is inferred from reading a failed book.
        if damage == "directory":
            (path / "untouched").unlink()
            path.rmdir()
        path.write_bytes(original)
        path.chmod(0o600)
        b.start(write=False)
        third = add("Après")
        b.restart(write=False)
        after = persisted()
        assert third not in prior and after.pop(third)["name"] == "Après"
        assert after == prior
        listing = b.get(endpoint, headers=AUTH)
        assert listing.status_code == 200
        assert {job["id"] for job in listing.json()["jobs"]} == {first, second, third}
        assert not calls
    finally:
        fake.stop()
