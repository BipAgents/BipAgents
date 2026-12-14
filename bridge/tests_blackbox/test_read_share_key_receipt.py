"""One key per read-share epoch, even if the response goes missing or local data goes backwards."""
import json
import time

from starlette.responses import JSONResponse

from bbkit.common import AUTH
from test_read_shares import FakeGuichet, Phone, open_item

SHARE = "share0123456789abcdef"
ROUTE = "/v1/read-shares/" + SHARE
SESSION = "test-key-handoff"


class LostReceipt(FakeGuichet):
    fail_after_put = False

    async def handle(self, seen):
        reply = await super().handle(seen)
        if self.fail_after_put and seen.method == "PUT" and seen.path.endswith("/keys") and reply.status_code == 200:
            self.fail_after_put = False
            return JSONResponse({"detail": "lost receipt"}, status_code=502)
        return reply


def setup_share(bridge, fakes, guichet):
    fakes.hermes.add_session(SESSION, [{"id": 1, "role": "user", "content": "Maps?"}], title="Maps")
    made = bridge.post("/v1/read-shares", headers=AUTH, json={
        "agent": "wellness", "session": SESSION, "title": "Maps", "from": "Owner", "share": SHARE,
        "writer": "writer-token-0123456789", "guichet": guichet.url, "ends": time.time() + 86400})
    assert made.status_code == 200, made.text
    for viewer in ("1", "2"):
        invited = bridge.post(f"{ROUTE}/invites", headers=AUTH, json={"name": "Viewer " + viewer})
        assert invited.status_code == 200
        phone = Phone(invited.json()["link"])
        guichet.redeem(phone.invite, phone.public, phone.proof(), viewer)
    assert bridge.post(f"{ROUTE}/sync", headers=AUTH).status_code == 200
    assert len(guichet.viewers) == 2
    return phone


def test_a_key_handed_out_before_a_lost_receipt_still_opens_the_first_item_after_restart(bridge, fakes):
    guichet = LostReceipt().start()
    try:
        phone = setup_share(bridge, fakes, guichet)
        guichet.fail_after_put = True
        assert bridge.delete(f"{ROUTE}/viewers/1", headers=AUTH).status_code == 502
        assert guichet.epoch == 2 and [v["viewer"] for v in guichet.viewers] == ["2"]
        key = phone.unwrap(guichet.viewers[0]["wrapped"], SHARE, 2)
        mark = len(guichet.requests)
        bridge.stop()
        bridge.start()
        assert bridge.post(f"{ROUTE}/sync", headers=AUTH).status_code == 200
        assert not any(r.method == "PUT" and r.path.endswith("/keys") for r in guichet.requests[mark:])
        assert open_item(key, guichet.items["m-1"]["data"])["text"] == "Maps?"
        assert guichet.notified[-1] is False
    finally:
        guichet.stop()


def test_a_legacy_snapshot_only_asks_to_reconfirm_current_viewers(bridge, fakes):
    guichet = FakeGuichet().start()
    try:
        phone = setup_share(bridge, fakes, guichet)
        path = bridge.data / "read-shares.json"
        previous = path.read_bytes()
        assert json.loads(previous)["shares"][SHARE]["epoch"] == 1
        assert bridge.delete(f"{ROUTE}/viewers/1", headers=AUTH).status_code == 200
        assert guichet.epoch == 2 and [v["viewer"] for v in guichet.viewers] == ["2"]
        key = phone.unwrap(guichet.viewers[0]["wrapped"], SHARE, 2)
        encrypted = guichet.items["m-1"]["data"]
        assert open_item(key, encrypted)["text"] == "Maps?"
        bridge.stop()
        legacy = json.loads(previous)
        del legacy["shares"][SHARE]["epoch_seed"]
        path.write_text(json.dumps(legacy))
        mark = len(guichet.requests)
        bridge.start()
        res = bridge.post(f"{ROUTE}/sync", headers=AUTH)
        assert res.status_code == 200, res.text
        [viewer] = res.json()["viewers"]
        assert (viewer["id"], viewer["state"]) == ("2", "reconfirm")
        assert res.json()["count"] == 1
        assert bridge.post(f"{ROUTE}/sync", headers=AUTH).json() == res.json()
        assert not any(r.method != "GET" for r in guichet.requests[mark:])
        assert guichet.items["m-1"]["data"] == encrypted
        assert open_item(key, encrypted)["text"] == "Maps?"
        assert bridge.delete(f"{ROUTE}/viewers/2", headers=AUTH).status_code == 200
        link = bridge.post(f"{ROUTE}/invites", headers=AUTH, json={"name": "Viewer 2"}).json()["link"]
        invited = Phone(link)
        guichet.redeem(invited.invite, invited.public, invited.proof(), "3")
        [fresh] = bridge.post(f"{ROUTE}/sync", headers=AUTH).json()["viewers"]
        assert (fresh["id"], fresh["state"]) == ("3", "ok")
        new_key = invited.unwrap(guichet.viewers[0]["wrapped"], SHARE, guichet.epoch)
        assert new_key != key and open_item(new_key, guichet.items["m-1"]["data"])["text"] == "Maps?"
    finally:
        guichet.stop()


def test_duplicate_registration_cannot_erase_the_current_key(bridge, fakes):
    guichet = FakeGuichet().start()
    try:
        phone = setup_share(bridge, fakes, guichet)
        key = phone.unwrap(guichet.viewers[1]["wrapped"], SHARE, 1)
        path = bridge.data / "read-shares.json"
        previous = path.read_bytes()
        duplicate = bridge.post("/v1/read-shares", headers=AUTH, json={
            "agent": "wellness", "session": SESSION, "title": "Maps", "from": "Owner", "share": SHARE,
            "writer": "writer-token-0123456789", "guichet": guichet.url, "ends": time.time() + 86400})
        assert duplicate.status_code == 409
        assert path.read_bytes() == previous
        assert bridge.post(f"{ROUTE}/sync", headers=AUTH).status_code == 200
        assert open_item(key, guichet.items["m-1"]["data"])["text"] == "Maps?"
    finally:
        guichet.stop()
