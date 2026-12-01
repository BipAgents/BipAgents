"""Black-box HTTP tests for `/v1/seat/nudge` (seat_nudge.rs, Constat #8):
- non-cloud bridge returns 404
- 10+ invalid requests (bad signature, wrong seat, stale timestamp) return 403 without IP-banning the guichet
- a valid Ed25519-signed nudge returns 200 and writes `<nudge_dir>/<seat>`
- a second valid nudge within 10 s returns 429 without overwriting `<seat>`."""
import base64
import time

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

from bbkit.common import AUTH

SERVER_ID = "vps-bb-1"
SEAT = 4


def _sign(key: Ed25519PrivateKey, server: str, seat: int, at: int) -> dict:
    msg = f"bipagents-nudge-v1\n{server}\n{seat}\n{at}".encode("utf-8")
    sig = base64.b64encode(key.sign(msg)).decode("ascii")
    return {"server": server, "seat": seat, "at": at, "signature": sig}


def test_seat_nudge_200_403_without_ban_and_429(bridges):
    key = Ed25519PrivateKey.generate()
    pub_pem = key.public_key().public_bytes(
        encoding=serialization.Encoding.PEM,
        format=serialization.PublicFormat.SubjectPublicKeyInfo,
    )

    bridge = bridges.new()
    nudge_dir = bridge.root / "nudge"
    nudge_dir.mkdir()
    (nudge_dir / "server").write_text(f"{SERVER_ID}\n")
    seat_file = nudge_dir / str(SEAT)
    seat_file.write_text("")
    pub_path = bridge.root / "guichet.pub"
    pub_path.write_bytes(pub_pem)

    bridge.config.update({
        "cloud": True,
        "setup": {"nudge_dir": str(nudge_dir), "guichet_pub": str(pub_path)},
    })
    bridge.start()

    now = int(time.time())
    # 10+ invalid nudges return 403, write nothing, and never trigger the IP guard ban
    for i in range(11):
        if i % 3 == 0:
            body = {"server": SERVER_ID, "seat": SEAT, "at": now, "signature": "AAAA"}
        elif i % 3 == 1:
            body = _sign(key, SERVER_ID, SEAT + 1, now)
        else:
            body = _sign(key, SERVER_ID, SEAT, now - 600)
        r = bridge.post("/v1/seat/nudge", json=body)
        assert r.status_code == 403, f"attempt {i}: {r.status_code} {r.text}"
    assert seat_file.read_text() == ""
    assert bridge.get("/v1/agents", headers=AUTH).status_code == 200

    # Valid signed nudge: 200 and `<seat>` updated with current unix timestamp
    now = int(time.time())
    valid = _sign(key, SERVER_ID, SEAT, now)
    ok = bridge.post("/v1/seat/nudge", json=valid)
    assert ok.status_code == 200, ok.text
    assert ok.json() == {"ok": True, "seat": SEAT}
    written = seat_file.read_text()
    ts = int(written.strip())
    assert abs(ts - now) <= 5, f"unexpected timestamp {ts} vs {now}"

    # Immediate second valid nudge (< 10 s): 429 and `<seat>` untouched
    again = bridge.post("/v1/seat/nudge", json=valid)
    assert again.status_code == 429, again.text
    assert seat_file.read_text() == written


def test_seat_nudge_returns_404_when_not_cloud(bridges):
    bridge = bridges.new()
    bridge.start()
    r = bridge.post("/v1/seat/nudge", json={"server": SERVER_ID, "seat": SEAT, "at": int(time.time()), "signature": "AAAA"})
    assert r.status_code == 404, r.text
