"""The bridge side of outage recovery. The installer tests cover the transition to this state."""
import json

import httpx

from bbkit.common import AUTH, sse
from test_family_agent_files import SHARED, family, listed, pool, tiny_pdf
from test_family_thread import family as several_agents
from test_shared_agents import wait

REVIEW = "a0" * 16
SECOND = "c1" * 16
MEMBERS = "/v1/family-agent/famille/members"
FILE = tiny_pdf("Demo")
POOL = "/v1/shared-agents/famille__alex/files"


def owner_views(a):
    view = a.get("/v1/family-agent", headers=AUTH)
    assert view.status_code == 200
    return {entry["id"]: entry for entry in view.json()["agents"]}


def linked(a, guest, path="files"):
    key = json.loads((guest.data / "households.json").read_text())["households"]["alex"]["key_out"]
    return httpx.get(f"{a.url}/family/s/famille/{path}", headers={"Authorization": f"Bearer {key}"}, timeout=30)


def pending(view, review):
    assert view["everyone"] is False
    assert {m["id"]: m["in"] for m in view["members"]} == {"marie": False, "paul": False}
    assert view["members_review"] == review


def test_a_restored_pool_is_private_until_the_owner_confirms_one_reader(bridges, fakes):
    a, b, c = family(bridges, fakes)
    fakes.hermes.runs["r1"] = [sse("run.completed", run_id="r1", output="OK")]
    held = c.post("/v1/files", headers=AUTH, data=SHARED, files={"file": ("sample.pdf", FILE, "application/pdf")})
    assert held.status_code == 200
    sent = c.post("/v1/threads/main/messages", headers=AUTH,
                  json={**SHARED, "client_id": "C0FFEE00-0000-4000-8000-00000000E005", "text": "Demo",
                        "attachments": [{"kind": "document", "name": "sample.pdf", "path": held.json()["path"]}]})
    assert sent.status_code == 200
    assert wait(lambda: "r1" in fakes.hermes.started, timeout=15)
    fakes.hermes.started["r1"]["status"] = "completed"
    assert wait(lambda: [f["name"] for f in listed(c, POOL)] == ["sample.pdf"], timeout=15), pool(a)
    fid = listed(c, POOL)[0]["id"]
    assert linked(a, b, "files/" + fid).content == FILE
    a.stop()
    saved = a.data / "family-agent.json"
    old = json.loads(saved.read_text())
    old.update(members={"famille": []}, members_review={"famille": REVIEW})
    saved.write_text(json.dumps(old))
    a.start()
    pending(owner_views(a)["famille"], REVIEW)
    owner_file = listed(a, "/v1/agents/famille/shared-files")[0]
    assert a.get(owner_file["url"], headers=AUTH).content == FILE
    for guest in (b, c):
        assert linked(a, guest).status_code == 404
        assert linked(a, guest, "files/" + fid).status_code == 404
    for change in ({"members": None}, {"members": ["marie"]},
                   {"members": None, "members_review": REVIEW}, {"members": ["marie"], "members_review": SECOND}):
        assert a.put(MEMBERS, headers=AUTH, json=change).status_code == 409
    assert a.put(MEMBERS, headers=AUTH, json={"members": ["unknown"], "members_review": REVIEW}).status_code == 422
    a.stop()
    a.start()
    pending(owner_views(a)["famille"], REVIEW)
    confirmed = a.put(MEMBERS, headers=AUTH, json={"members": ["paul"], "members_review": REVIEW})
    assert confirmed.status_code == 200 and "members_review" not in confirmed.json()
    assert a.put(MEMBERS, headers=AUTH, json={"members": ["marie"], "members_review": REVIEW}).status_code == 409
    a.stop()
    a.start()
    assert linked(a, c, "files/" + fid).content == FILE
    assert linked(a, b).status_code == 404
    assert linked(a, b, "files/" + fid).status_code == 404
    assert "members_review" not in owner_views(a)["famille"]


def test_each_agent_needs_its_own_choice_and_an_empty_list_keeps_everyone_out(bridges, fakes):
    a, b, c = several_agents(bridges, fakes)
    path = a.state_dir / "family-agent.json"
    # Even inconsistent old access lists cannot override a pending review.
    path.write_text(json.dumps({"agent": "famille", "agents": ["famille", "budget"],
                                "members": {"famille": ["marie"]}, "common": {"famille": 1.0, "budget": 1.0},
                                "members_review": {"famille": REVIEW, "budget": SECOND}}))
    views = owner_views(a)
    pending(views["famille"], REVIEW)
    pending(views["budget"], SECOND)
    assert linked(a, b).status_code == 404
    assert a.put(MEMBERS, headers=AUTH, json={"members": [], "members_review": SECOND}).status_code == 409
    private = a.put(MEMBERS, headers=AUTH, json={"members": [], "members_review": REVIEW})
    assert private.status_code == 200 and "members_review" not in private.json()
    assert not private.json()["everyone"] and not any(m["in"] for m in private.json()["members"])
    pending(owner_views(a)["budget"], SECOND)
    assert linked(a, b).status_code == linked(a, c).status_code == 404
    assert a.put(MEMBERS, headers=AUTH, json={"members": ["paul"]}).status_code == 200
    pending(owner_views(a)["budget"], SECOND)


def test_a_room_and_the_family_notebook_follow_the_same_explicit_choice(bridges, fakes):
    a, b, c = family(bridges, fakes)
    a.stop()
    (a.state_dir / "family-agent.json").write_text(json.dumps({
        "agent": "famille", "members": {"famille": []}, "members_review": {"famille": REVIEW}}))
    a.start()

    def access(guest):
        key = json.loads((guest.data / "households.json").read_text())["households"]["alex"]["key_out"]
        headers = {"Authorization": f"Bearer {key}"}
        notebook = httpx.get(f"{a.url}/family/fa/notebook", headers=headers, timeout=30)
        # An empty body can reach room validation only after the membership check. No real turn.
        room = httpx.post(f"{a.url}/family/r/famille/turn", json={}, headers=headers, timeout=30)
        return notebook.status_code, room.status_code

    assert access(b) == access(c) == (404, 404)
    assert a.put(MEMBERS, headers=AUTH, json={"members": ["paul"], "members_review": REVIEW}).status_code == 200
    assert access(c) == (200, 422)
    assert access(b) == (404, 404)
    assert not fakes.hermes.started


def test_invalid_confirmation_is_renewed_for_the_owner_without_opening_access(bridges, fakes):
    a, b, c = several_agents(bridges, fakes)
    path = a.state_dir / "family-agent.json"
    for broken in ({"famille": "expired", "budget": SECOND}, "damaged"):
        a.stop()
        path.write_text(json.dumps({"agent": "famille", "agents": ["famille", "budget"],
                                    "members_review": broken, "members": {"famille": ["marie"]}}))
        a.start()
        assert linked(a, b).status_code == 404
        assert a.put(MEMBERS, headers=AUTH, json={"members": ["marie"], "members_review": "expired"}).status_code == 409
        views = owner_views(a)
        key = views["famille"]["members_review"]
        other = views["budget"]["members_review"]
        assert len(key) == 32 and key != other
        if isinstance(broken, dict):
            assert other == SECOND
        pending(views["famille"], key)
        pending(views["budget"], other)
        a.stop()
        a.start()
        pending(owner_views(a)["famille"], key)
        assert a.put(MEMBERS, headers=AUTH, json={"members": [], "members_review": key}).status_code == 200
        assert linked(a, b).status_code == linked(a, c).status_code == 404
        pending(owner_views(a)["budget"], other)
