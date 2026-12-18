"""Ordinary messages must still reach the agent."""
import json

from bbkit.common import AUTH
from test_promise_stop import thread_of


def send(bridge, thread, n, text):
    return bridge.post(f"/v1/threads/{thread}/messages", headers=AUTH,
                       json={"agent": "wellness", "client_id": f"C0FFEE00-0000-4000-8000-0000000000{n:02d}", "text": text})


def test_review2_ordinary_sentences_are_accepted_at_send(bridges, fakes):
    bridge = bridges.new().start()
    thread = thread_of(bridge, fakes)
    seen = {}
    for n, text in enumerate(["Tu peux me reparler du voyage à Lisbonne ?", "Ne me parle plus de ça",
                              "Tu peux me reparler de ton idée de menus ?"]):
        sent = send(bridge, thread, n, text)
        seen[text] = (sent.status_code, sent.text[:200])
    assert [code for code, _ in seen.values()] == [200, 200, 200], seen
    assert send(bridge, thread, 9, "Ne me parle pas en anglais").status_code == 200
    assert not (bridge.state_dir / "offers.json").exists() or "blocked" not in json.loads((bridge.state_dir / "offers.json").read_text())["daily"]
    assert send(bridge, thread, 10, "Tu peux me parler du voyage à Lisbonne ?").status_code == 200
