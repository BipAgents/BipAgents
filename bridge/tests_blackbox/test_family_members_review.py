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


def edit(a, members):
    return {"members": members, "members_version": owner_views(a)["famille"]["members_version"]}


def linked(a, guest, path="files"):
    key = json.loads((guest.data / "households.json").read_text())["households"]["alex"]["key_out"]
    return httpx.get(f"{a.url}/family/s/famille/{path}", headers={"Authorization": f"Bearer {key}"}, timeout=30)


def pending(view, review):
    assert view["everyone"] is False
    assert {m["id"]: m["in"] for m in view["members"]} == {"marie": False, "paul": False}
    assert view["members_review"] == review


def test_members_card_distinguishes_an_outage_from_a_private_share(bridges, fakes):
    a, b, _ = family(bridges, fakes)
    assert b.request("HEAD", POOL, headers=AUTH).status_code == 200
    a.stop()
    assert b.request("HEAD", POOL, headers=AUTH).status_code == 502
    assert b.get("/v1/family-agent", headers=AUTH).json()["agent"]["id"] == "famille__alex"
    (a.state_dir / "family-agent.json").write_text(json.dumps({
        "agent": "famille", "members": {"famille": []}, "members_review": {"famille": REVIEW}}))
    a.start()
    assert b.request("HEAD", POOL, headers=AUTH).status_code == 404
    assert a.put(MEMBERS, headers=AUTH, json={"members": ["marie"], "members_review": REVIEW}).status_code == 200
    assert b.request("HEAD", POOL, headers=AUTH).status_code == 200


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
    stale = edit(a, None)
    assert stale["members_version"] == private.json()["members_version"]
    for change in ({"members": None}, {"members": ["marie"]}, {"members": None, "members_version": SECOND}):
        assert a.put(MEMBERS, headers=AUTH, json=change).status_code == 409
        assert linked(a, b).status_code == linked(a, c).status_code == 404
    assert a.put(MEMBERS, headers=AUTH, json=edit(a, ["paul"])).status_code == 200
    a.stop()
    a.start()
    assert a.put(MEMBERS, headers=AUTH, json=stale).status_code == 409
    assert linked(a, b).status_code == 404 and linked(a, c).status_code == 200
    assert a.put(MEMBERS, headers=AUTH, json=edit(a, None)).status_code == 200
    assert linked(a, b).status_code == 200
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


def test_restored_author_content_is_private_even_after_another_member_is_confirmed(bridges, fakes):
    import hashlib
    from bbkit.mcp import TOKEN, call, give_token, not_done, text_of
    a, b, c = family(bridges, fakes)
    a.stop()
    links = json.loads((a.data / "households.json").read_text())["households"]
    seal = hashlib.sha256(links["paul"]["key_in"].encode()).hexdigest()
    (a.data / "family-agent.json").write_text(json.dumps({
        "agent": "famille", "members": {"famille": []}, "members_review": {"famille": REVIEW}}))
    folder = a.data / "shared-files/famille"
    folder.mkdir(parents=True, exist_ok=True)
    key = "123456789abc"
    name = key + "-example.pdf"
    (folder / name).write_bytes(FILE)
    import time
    entry = {"file": name, "name": "example.pdf", "mime": "application/pdf", "size": len(FILE),
             "sent": True, "household": "paul", "at": time.time(), "kind": "document", "restored_author": seal}
    (a.data / "shared-files.json").write_text(json.dumps({"agents": {"famille": {key: entry}}}))
    held = {"q": "private-search", "title": "demo", "id": "k000001", "by_household": "paul", "restored_author": seal}
    stale = dict(held, q="old-link", id="k000002", restored_author="b" * 64)
    (a.data / "family-notebook.json").write_text(json.dumps({"kept_private": [held, stale]}))
    a.start()
    endpoint = "/v1/family-agent/notebook/kept"
    tool = "read_sent_file"
    def owner_only():
        give_token(a, "famille", TOKEN)
        [file] = listed(a, "/v1/agents/famille/shared-files")
        assert file["private_after_restore"] is True and "restored_author" not in file
        owner = a.get(endpoint, headers=AUTH).json()
        assert [x["q"] for x in owner["private_kept"]] == ["private-search", "old-link"]
        assert owner["kept"] == [] and "restored_author" not in json.dumps(owner)
        assert a.get("/v1/agents/famille/shared-files/" + key, headers=AUTH).content == FILE
        assert "example.pdf" not in text_of(call(a, tool, {}))
        assert not_done(call(a, tool, {"path": "/famille/" + name}))
    owner_only()
    assert a.put(MEMBERS, headers=AUTH, json={"members": ["marie"], "members_review": REVIEW}).status_code == 200
    a.stop()
    a.start()
    owner_only()
    assert linked(a, b).json()["files"] == []
    assert linked(a, b, "files/" + key).status_code == 404
    assert linked(a, c, "files/" + key).status_code == 404
    def guest():
        result = b.get(endpoint, headers=AUTH)
        assert result.status_code == 200 and "private_kept" not in result.json()
        assert "old-link" not in result.text and "restored_author" not in result.text
        return [x["q"] for x in result.json()["kept"]]
    assert guest() == []
    assert a.put(MEMBERS, headers=AUTH, json=edit(a, ["paul", "marie"])).status_code == 200
    assert guest() == ["private-search"]
    assert "private_after_restore" not in listed(a, "/v1/agents/famille/shared-files")[0]
    assert "private_after_restore" not in linked(a, b).json()["files"][0]
    assert linked(a, b, "files/" + key).content == FILE
    assert "example.pdf" in text_of(call(a, tool, {}))
    assert "Demo" in text_of(call(a, tool, {"path": "/famille/" + name}))
    assert a.put(MEMBERS, headers=AUTH, json=edit(a, ["marie"])).status_code == 200
    assert linked(a, b, "files/" + key).status_code == 404
    assert guest() == []
    assert [k["q"] for k in a.get(endpoint, headers=AUTH).json()["private_kept"]] == ["old-link"]


def test_private_searches_take_no_shared_slots_or_priority_over_new_choices(bridges, fakes):
    import hashlib
    a, b, _ = family(bridges, fakes)
    a.stop()
    links = json.loads((a.data / "households.json").read_text())["households"]
    seal = hashlib.sha256(links["paul"]["key_in"].encode()).hexdigest()
    (a.data / "family-agent.json").write_text(json.dumps({
        "agent": "famille", "members": {"famille": []}, "members_review": {"famille": REVIEW}}))
    saved = [dict(id=f"k{i:06x}", q=q, title="restored-only", by_household="paul", restored_author=seal)
             for i, q in enumerate(("Courses", "jardin", "école", "menu", "sorties", "travaux"))]
    (a.data / "family-notebook.json").write_text(json.dumps({"kept_private": saved}))
    a.start()
    endpoint = "/v1/family-agent/notebook/kept"
    assert a.put(MEMBERS, headers=AUTH, json={"members": ["marie"], "members_review": REVIEW}).status_code == 200
    def read(who):
        result = who.get(endpoint, headers=AUTH)
        assert result.status_code == 200
        return result.json()

    assert read(b)["kept"] == []
    words = ["courses", "lait", "vacances", "rentrée", "piscine", "réunion"]
    for word in words:
        added = b.post(endpoint, headers=AUTH, json={"q": word})
        assert added.status_code == 200 and "private_kept" not in added.json()
    assert b.post(endpoint, headers=AUTH, json={"q": "septième"}).status_code == 409
    choose = {"members": ["marie", "paul"]}
    assert a.put(MEMBERS, headers=AUTH, json=edit(a, choose["members"])).status_code == 200
    current = read(b)["kept"]
    assert [r["q"] for r in current] == words
    assert len(read(a)["private_kept"]) == 6
    assert b.delete(endpoint, headers=AUTH, params={"id": current[-1]["id"]}).status_code == 200
    assert len(read(b)["kept"]) == 5
    # A fresh owner action is required, never a relative's deletion alone.
    assert a.put(MEMBERS, headers=AUTH, json=edit(a, choose["members"])).status_code == 200
    found = read(b)
    assert [r["q"] for r in found["kept"]] == words[:-1] + ["jardin"]
    assert "private_kept" not in found and "restored_author" not in json.dumps(found)
    assert [r["q"] for r in read(a)["private_kept"]] == [s["q"] for s in saved if s["q"] != "jardin"]


def test_saving_members_still_retires_removed_files_if_search_release_fails(bridges, fakes):
    import time
    a, b, c = family(bridges, fakes)
    a.stop()
    (a.data / "family-agent.json").write_text(json.dumps({
        "agent": "famille", "members": {"famille": ["paul"]}, "members_version": {"famille": SECOND}}))
    folder = a.data / "shared-files/famille"
    folder.mkdir(parents=True, exist_ok=True)
    key = "123456789abc"
    name = key + "-example.pdf"
    doc = folder / name
    doc.write_bytes(FILE)
    entry = {"file": name, "name": "example.pdf", "mime": "application/pdf", "size": len(FILE),
             "sent": True, "household": "paul", "at": time.time(), "kind": "document"}
    (a.data / "shared-files.json").write_text(json.dumps({"agents": {"famille": {key: entry}}}))
    held = {"q": "saved", "by_household": "paul", "id": "k000001", "restored_author": "b" * 64}
    book = a.data / "family-notebook.json"
    book.write_text(json.dumps({"kept": {}, "kept_private": [held]}))
    a.start()
    assert linked(a, c, "files/" + key).content == FILE
    assert linked(a, b).status_code == 404
    choice = edit(a, ["marie"])
    assert a.put(MEMBERS, headers=AUTH, json=choice).status_code == 500
    assert a.put(MEMBERS, headers=AUTH, json=choice).status_code == 409
    a.stop()
    assert not doc.exists()
    assert json.loads(book.read_text())["kept_private"] == [held]
    a.start()
    assert linked(a, c).status_code == 404
    assert linked(a, b).json()["files"] == []
    assert linked(a, b, "files/" + key).status_code == 404
