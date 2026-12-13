"""The first POST has no server receipt yet. Partial selections must not start a turn."""
from contextlib import closing

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_lab_pilot import AGENT, ANSWER, MockOpenAI, get, pilot, uploaded


@pytest.mark.parametrize("device", ["iphone", "android"])
def test_first_post_with_incomplete_selection_is_never_reserved(bridges, device):
    model = MockOpenAI(lambda body: {"content": ANSWER}).start()
    try:
        b = pilot(bridges, model)
        thread = get(b, "/v1/threads/main")["id"]
        root = "/v1/threads/" + thread
        client = "CCABB210-A123-8BFA-9200-02EFC0ACEE35"
        if device == "android":
            client = client.lower()
        payload = dict(agent=AGENT, text="Lire les deux documents", client_id=client)
        docs = [uploaded(b, f"lab-{i}.txt", str(i).encode()) for i in range(2)]
        before = get(b, root + "/changes")
        for entry in ("/v1/threads/main", root):
            for attrs in ({}, {"attachments": []}, {"attachments": docs[:1]}):
                r = b.post(entry + "/messages", headers=AUTH, json={**payload, **attrs})
                assert r.status_code == 409, (entry, r.status_code)
        with closing(b.db()) as db:
            for table in ("thread_sends", "lab_requests", "lab_dispatch"):
                assert not db.execute(f"SELECT 1 FROM {table} WHERE client_id=?", (client,)).fetchone()
        assert not [r for r in model.calls if r.get("stream")]
        delta = get(b, root + "/changes", since=before["sync_cursor"], compact=1)
        assert delta.get("unchanged") and delta["sync_cursor"] == before["sync_cursor"]
        complete = dict(payload, attachments=docs)
        assert b.post(root + "/messages", headers=AUTH, json=complete).status_code == 200
        assert wait_until(lambda: get(b, root + "/sends/" + client)["dispatch_state"] == "completed", timeout=20)
        assert b.post(root + "/messages", headers=AUTH, json=complete).json()["state"] == "known"
        assert len([r for r in model.calls if r.get("stream")]) == 1
        row, = [r for r in get(b, root + "/changes")["items"] if r.get("client_id") == client]
        assert [f["name"] for f in row["attachments"]] == ["lab-0.txt", "lab-1.txt"]
    finally:
        model.stop()


def test_reference_does_not_infer_attachments_from_client_id(bridges):
    model = MockOpenAI(lambda body: {"content": ANSWER}).start()
    try:
        b = pilot(bridges, model, lab=False)
        msg = dict(agent=AGENT, text="Texte historique", client_id="CCABB210-A123-8BFA-9200-02EFC0ACEE35")
        assert b.post("/v1/threads/main/messages", headers=AUTH, json=msg).status_code == 200
        assert wait_until(lambda: any(r.get("stream") for r in model.calls), timeout=15)
    finally:
        model.stop()
