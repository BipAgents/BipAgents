"""« Télécharger mes données » (bridge-rs data_export) through the real binary and real sockets: the same phone asking
again for its part after a silent cut gets it, another device waits (409 `export_busy`), a device taken off is cut at
once, mid-part (review 27/11: R2, R3)."""
import os
from pathlib import Path

import httpx
import pytest

from bbkit.common import AUTH


def with_files(bridges):
    """A bridge whose home (`place_home`) is its folder, with 24 MB that don't compress in the agent's uploads (more
    than the sockets' buffers hold: a part not read stays « being sent »)."""
    bridge = bridges.new(change=lambda c: c.update(place_home=str(Path(c["data_dir"]).parent)))
    folder = bridge.root / "uploads" / "wellness" / "2025-12"
    folder.mkdir(parents=True)
    for i in range(6):
        (folder / f"big-{i}.jpg").write_bytes(os.urandom(4_000_000))
    return bridge.start()


def device(bridge, name):
    made = bridge.post("/v1/device-keys", headers=AUTH, json={"name": name})
    assert made.status_code == 200, made.text
    return made.json()["id"], {"Authorization": f"Bearer {made.json()['key']}"}


def read_rest(chunks):
    return b"".join(chunks)


def test_the_same_phone_goes_on_another_waits_a_removed_one_is_cut(bridges):
    bridge = with_files(bridges)
    phone_id, phone = device(bridge, "iPhone")
    _, ipad = device(bridge, "iPad")
    plan = bridge.post("/v1/export", headers=phone, json={"lang": "fr"})
    assert plan.status_code == 200, plan.text
    part = f"/v1/export/{plan.json()['id']}/parts/1"
    with httpx.Client(base_url=bridge.url, timeout=30) as one, httpx.Client(base_url=bridge.url, timeout=30) as two:
        with one.stream("GET", part, headers=phone) as first:
            assert first.status_code == 200
            first_chunks = first.iter_bytes()
            next(first_chunks)   # then nothing read: the phone's network gone without a word
            busy = bridge.get(part, headers=ipad)
            assert busy.status_code == 409 and busy.json()["code"] == "export_busy", busy.text
            assert bridge.post("/v1/export", headers=ipad, json={}).status_code == 409
            with two.stream("GET", part, headers=phone) as again:
                assert again.status_code == 200, "the same phone gets its part again"
                with pytest.raises(httpx.HTTPError):
                    read_rest(first_chunks)   # the one before was stopped: cut, never a short zip that looks whole
                again_chunks = again.iter_bytes()
                next(again_chunks)
                removed = bridge.delete(f"/v1/device-keys/{phone_id}", headers=AUTH)
                assert removed.status_code == 200, removed.text
                with pytest.raises(httpx.HTTPError):
                    read_rest(again_chunks)   # taken off: cut at once, not the rest of its part
    assert bridge.get("/v1/export", headers=phone).status_code == 401
    assert bridge.get("/v1/export", headers=AUTH).status_code == 404, "its plan gone"
    # the place serves another device at once
    plan = bridge.post("/v1/export", headers=ipad, json={"lang": "en"})
    assert plan.status_code == 200, plan.text
    whole = bridge.get(f"/v1/export/{plan.json()['id']}/parts/1", headers=ipad)
    assert whole.status_code == 200 and whole.content[:2] == b"PK"
