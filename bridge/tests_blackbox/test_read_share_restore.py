import json
import time

import pytest
from cryptography.exceptions import InvalidTag

from bbkit.common import AUTH
from test_read_shares import FakeGuichet, Phone, open_item

SHARE = "share0123456789abcdef"
ROUTE = "/v1/read-shares/" + SHARE
SESSION = "restore"
LATER = "Rendez-vous au col à 9 h."


def put_back_after_removal(bridge, fakes, guichet, upgrade=False):
    fakes.hermes.add_session(SESSION, [{"id": 1, "role": "user", "content": "Rando dimanche ?"}], title="Rando")
    made = bridge.post("/v1/read-shares", headers=AUTH, json={
        "agent": "wellness", "session": SESSION, "title": "Rando", "from": "Owner", "share": SHARE,
        "writer": "writer-token-0123456789", "guichet": guichet.url, "ends": time.time() + 86400})
    assert made.status_code == 200, made.text
    phones = {}
    for viewer in ("1", "2"):
        invited = bridge.post(f"{ROUTE}/invites", headers=AUTH, json={"name": "Viewer " + viewer})
        assert invited.status_code == 200
        phones[viewer] = Phone(invited.json()["link"])
        guichet.redeem(phones[viewer].invite, phones[viewer].public, phones[viewer].proof(), viewer)
    assert bridge.post(f"{ROUTE}/sync", headers=AUTH).status_code == 200
    path = bridge.data / "read-shares.json"
    revoked_key = phones["1"].unwrap(guichet.viewers[0]["wrapped"], SHARE, guichet.epoch)
    if upgrade:
        # The share was created by an old bridge. A normal sync after upgrade
        # must prepare future rotations without replacing the current key.
        bridge.stop()
        old = json.loads(path.read_text())
        del old["shares"][SHARE]["epoch_seed"]
        path.write_text(json.dumps(old))
        bridge.start()
        assert bridge.post(f"{ROUTE}/sync", headers=AUTH).status_code == 200
        assert open_item(revoked_key, guichet.items["m-1"]["data"])["text"] == "Rando dimanche ?"
    before = path.read_bytes()                      # the snapshot a restore would bring back (epoch 1)
    assert json.loads(before)["shares"][SHARE]["epoch"] == 1
    assert bridge.delete(f"{ROUTE}/viewers/1", headers=AUTH).status_code == 200
    assert guichet.epoch == 2 and [v["viewer"] for v in guichet.viewers] == ["2"]
    current_key = phones["2"].unwrap(guichet.viewers[0]["wrapped"], SHARE, guichet.epoch)
    bridge.stop()
    path.write_bytes(before)                        # owner's place put back to before the removal
    bridge.start()
    fakes.hermes.messages[("", SESSION)].append({"id": 2, "role": "assistant", "content": LATER})
    return revoked_key, current_key


@pytest.mark.parametrize("upgrade", [False, True])
def test_a_friend_still_invited_reads_the_new_reply_after_a_restore(bridge, fakes, upgrade):
    guichet = FakeGuichet().start()
    try:
        revoked, current = put_back_after_removal(bridge, fakes, guichet, upgrade)
        last = None
        for _ in range(3):                          # a repair may take more than one round
            last = bridge.post(f"{ROUTE}/sync", headers=AUTH)
            if last.status_code == 200 and "m-2" in guichet.items:
                break
        assert last.status_code == 200, last.text
        assert open_item(current, guichet.items["m-2"]["data"])["text"] == LATER
        with pytest.raises(InvalidTag):
            open_item(revoked, guichet.items["m-2"]["data"])
        assert [v["viewer"] for v in guichet.viewers] == ["2"]   # the removed friend stays out
    finally:
        guichet.stop()


def test_owner_list_does_not_show_the_removed_friend_after_a_restore(bridge, fakes):
    guichet = FakeGuichet().start()
    try:
        put_back_after_removal(bridge, fakes, guichet)
        listed = bridge.get("/v1/read-shares", headers=AUTH, params={"agent": "wellness", "session": SESSION})
        assert listed.status_code == 200
        [share] = listed.json()["shares"]
        assert share["count"] == 1, share
        assert [v["id"] for v in share["viewers"]] == ["2"], share["viewers"]
    finally:
        guichet.stop()
