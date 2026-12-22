"""An agent's own Kerfy Studio address (agent_email.rs), asked of a fake guichet with the place's token. The guichet
gives an address it already made a new password only with its current one (audit 2026-10-27, 17): told « exists »,
the bridge asks again with the password it holds instead of failing."""
import json
import shutil
import time

import pytest
from starlette.responses import JSONResponse

from bbkit.common import AUTH
from bbkit.fakes import Fake
from bbkit.servers import wait_until
from conftest import managed_install, profile


class FakeMailGuichet(Fake):
    name = "guichet-mail"

    def reset(self) -> None:
        super().reset()
        self.passwords = {}   # agent -> its address's current password
        self.made = 0
        self.down = False

    async def handle(self, seen):
        if seen.headers.get("authorization") != "Bearer place-token":
            return JSONResponse({"detail": "unknown token"}, status_code=401)
        if self.down:
            return JSONResponse({"detail": "mail isn't open yet"}, status_code=503)
        parts = seen.path.strip("/").split("/")   # v1 mailboxes <agent>
        if parts[:2] != ["v1", "mailboxes"] or len(parts) != 3:
            return JSONResponse({"detail": "no route"}, status_code=404)
        agent = parts[2]
        if seen.method == "DELETE":
            return JSONResponse({"ok": True}) if self.passwords.pop(agent, None) else JSONResponse(
                {"detail": "no address"}, status_code=404)
        body = json.loads(seen.body or b"{}")
        with self.lock:
            if agent in self.passwords and body.get("current") != self.passwords[agent]:
                return JSONResponse({"detail": "this address exists: its current password is needed (else delete it "
                                               "and make a new one)"}, status_code=403)
            self.made += 1
            self.passwords[agent] = f"pw-{self.made}"
        return JSONResponse({
            "address": f"{agent}.k7m2@a.bipagents.test", "password": self.passwords[agent],
            "imap": {"host": "mail.bipagents.test", "port": 993, "security": "tls"},
            "smtp": {"host": "mail.bipagents.test", "port": 465, "security": "tls"},
            "authserv_id": "mail.bipagents.test", "retention_days": 90})


def place_bridge(bridges, fakes, guichet, agents=("coach",)):
    bridge = bridges.new()
    home = managed_install(bridge, fakes, agents=agents)
    for name in agents:
        (profile(home, name) / "SOUL.md").write_text("Bonjour")
    folder = profile(home, "coach")
    settings = bridge.home / ".config" / "bipagents" / "backup.json"
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text(json.dumps({"url": guichet.url + "/v1/backup", "token": "place-token"}))
    return bridge.start(), folder


def puts(guichet):
    return [json.loads(r.body or b"{}") for r in guichet.seen("/v1/mailboxes/coach", "PUT")]


def test_an_existing_address_is_asked_again_with_its_current_password(bridges, fakes):
    guichet = FakeMailGuichet().start()
    try:
        bridge, folder = place_bridge(bridges, fakes, guichet)
        on = bridge.post("/v1/agents/coach/email", headers=AUTH, json={"kind": "bipagents"})
        assert on.status_code == 201, on.text
        assert "EMAIL_PASSWORD=pw-1" in (folder / ".env").read_text()
        assert [("current" in b) for b in puts(guichet)] == [False]
        # this place lost the agent's record (its profile wasn't written, say): the address is still the guichet's
        (bridge.data / "agent-email" / "coach.json").unlink()
        again = bridge.post("/v1/agents/coach/email", headers=AUTH, json={"kind": "bipagents"})
        assert again.status_code == 201, again.text
        sent = puts(guichet)
        assert len(sent) == 3 and "current" not in sent[1] and sent[2]["current"] == "pw-1"
        assert "EMAIL_PASSWORD=pw-2" in (folder / ".env").read_text()
        assert bridge.logged("agent e-mail address asked again with its current password")
        assert "pw-1" not in bridge.log_path.read_text()
        # turned off: deleted at the guichet, nothing of its password kept here
        assert bridge.delete("/v1/agents/coach/email", headers=AUTH).status_code == 200
        assert not (bridge.data / "agent-email" / "given" / "coach.json").exists()
    finally:
        guichet.stop()


def test_an_existing_address_whose_password_is_lost_is_refused_plainly(bridges, fakes):
    guichet = FakeMailGuichet().start()
    try:
        bridge, folder = place_bridge(bridges, fakes, guichet)
        guichet.passwords["coach"] = "made-elsewhere"
        refused = bridge.post("/v1/agents/coach/email", headers=AUTH, json={"kind": "bipagents"})
        assert refused.status_code == 409 and "no longer has its password" in refused.json()["detail"]
        assert [("current" in b) for b in puts(guichet)] == [False]   # nothing to prove it with: asked once
        assert not (bridge.data / "agent-email" / "coach.json").exists()
        assert "EMAIL_PASSWORD" not in ((folder / ".env").read_text() if (folder / ".env").exists() else "")
    finally:
        guichet.stop()


def test_an_address_change_works_with_a_local_tool_and_a_refused_write_changes_nothing(bridges, fakes):
    bridge = bridges.new()
    folder = profile(managed_install(bridge, fakes, agents=("coach",)), "coach")
    bridge.start()
    (bridge.state_dir / "home-link").write_text("{")
    config = folder / "config.yaml"
    config.write_text(config.read_text() + "\nmcp_servers:\n  mail:\n    command: /bin/true\n"
                      "    env: {TO: '$EMAIL_ADDRESS', PASS: '${EMAIL_PASSWORD}'}\n")
    url, env = "/v1/agents/coach/email", folder / ".env"
    own = {"kind": "own", "address": "coach@example.test", "password": "pw", "imap_host": "imap.example.test",
           "smtp_host": "smtp.example.test", "allowed": ["alex@example.test"]}
    blocked = folder / ".env.bip-tmp"

    def refused(method, body=None):
        before, shown = env.read_text() if env.exists() else None, bridge.get(url, headers=AUTH).json()
        blocked.mkdir()
        assert bridge.request(method, url, headers=AUTH, json=body).status_code == 500
        assert bridge.get(url, headers=AUTH).json() == shown
        assert (env.read_text() if env.exists() else None) == before
        blocked.rmdir()

    refused("POST", own)
    assert bridge.post(url, headers=AUTH, json=own).status_code == 201
    assert "EMAIL_ADDRESS=coach@example.test" in env.read_text()
    refused("PATCH", {"allowed": ["chi@example.test"]})
    assert bridge.patch(url, headers=AUTH, json={"allowed": ["chi@example.test"]}).json()["allowed"] == ["chi@example.test"]
    assert "EMAIL_ALLOWED_USERS=chi@example.test" in env.read_text()
    refused("DELETE")
    assert bridge.delete(url, headers=AUTH).status_code == 200
    assert "EMAIL_" not in env.read_text() and not bridge.get(url, headers=AUTH).json()["enabled"]


OWN = {"kind": "own", "address": "coach@example.test", "password": "pw", "imap_host": "imap.example.test",
       "smtp_host": "smtp.example.test", "allowed": ["alex@example.test"]}


def deletions(guichet):
    return [r.path.rsplit("/", 1)[1] for r in guichet.requests if r.method == "DELETE"]


def kept_of(bridge, agent):
    return sorted(str(p.relative_to(bridge.data)) for p in (bridge.data / "agent-email").rglob(f"{agent}*"))


def owed(bridge):
    path = bridge.data / "erasing.json"
    return json.loads(path.read_text()).get("mail", []) if path.exists() else []


def two_addresses(bridges, fakes, guichet):
    bridge, folder = place_bridge(bridges, fakes, guichet, ("coach", "lilas"))
    for agent in ("coach", "lilas"):
        on = bridge.post(f"/v1/agents/{agent}/email", headers=AUTH, json={"kind": "bipagents"})
        assert on.status_code == 201, on.text
    assert kept_of(bridge, "coach") == ["agent-email/coach.json", "agent-email/given/coach.json"]
    return bridge, folder


def test_a_deleted_agent_takes_its_address_with_it(bridges, fakes):
    guichet = FakeMailGuichet().start()
    try:
        bridge, _ = two_addresses(bridges, fakes, guichet)
        assert bridge.delete("/v1/agents/coach", headers=AUTH).status_code == 204
        assert wait_until(lambda: not kept_of(bridge, "coach") and not owed(bridge), timeout=10), kept_of(bridge, "coach")
        assert list(guichet.passwords) == ["lilas"] and set(deletions(guichet)) == {"coach"}
        assert len(kept_of(bridge, "lilas")) == 2
    finally:
        guichet.stop()


@pytest.mark.parametrize("again", ["the next start", "the next pass"])
def test_the_address_of_a_deleted_agent_waits_for_the_guichet(bridges, fakes, again):
    guichet = FakeMailGuichet().start()
    try:
        bridge, _ = two_addresses(bridges, fakes, guichet)
        guichet.down = True
        assert bridge.delete("/v1/agents/coach", headers=AUTH).status_code == 204     # it holds nothing up
        assert "coach" not in str(bridge.get("/v1/agents", headers=AUTH).json())
        assert wait_until(lambda: deletions(guichet), timeout=10)
        if again == "the next start":
            bridge.restart(write=False)     # still nobody there
            assert wait_until(lambda: len(deletions(guichet)) > 1, timeout=10)
        assert owed(bridge) == ["coach"] and len(kept_of(bridge, "coach")) == 2 and "coach" in guichet.passwords
        guichet.down = False
        if again == "the next start":
            bridge.restart(write=False)
        assert wait_until(lambda: not kept_of(bridge, "coach") and not owed(bridge), timeout=75), owed(bridge)
        assert list(guichet.passwords) == ["lilas"]
    finally:
        guichet.stop()


@pytest.mark.parametrize("offer", [True, False])
def test_a_mailbox_of_the_person_s_own_only_loses_its_link_to_a_deleted_agent(bridges, fakes, offer):
    guichet = FakeMailGuichet().start()
    try:
        bridge, _ = place_bridge(bridges, fakes, guichet, ("coach", "lilas"))
        if not offer:
            (bridge.home / ".config" / "bipagents" / "backup.json").unlink()
        for agent in ("coach", "lilas"):
            assert bridge.post(f"/v1/agents/{agent}/email", headers=AUTH, json=OWN).status_code == 201
        assert bridge.delete("/v1/agents/coach", headers=AUTH).status_code == 204
        assert not kept_of(bridge, "coach") and len(kept_of(bridge, "lilas")) == 1 and not owed(bridge)
        time.sleep(1)
        assert not guichet.seen("/v1/mailboxes")
    finally:
        guichet.stop()


def test_the_address_of_an_agent_deleted_before_1_3_1_goes_too(bridges, fakes):
    guichet = FakeMailGuichet().start()
    try:
        bridge, folder = two_addresses(bridges, fakes, guichet)
        bridge.stop()
        # every agent left has its folder: one out of sight would stop the look at the agents of before
        (profile(folder.parent.parent, "wellness") / "SOUL.md").write_text("Bonjour")
        # as a bridge before 1.3.1 left it
        shutil.rmtree(folder)
        text = bridge.toml_text()
        start = text.index("[agents.coach]")
        end = text.find("\n[", start)
        bridge.config_path.write_text(text[:start] + ("" if end < 0 else text[end + 1:]))
        (bridge.data / "erasing.json").unlink(missing_ok=True)
        bridge.seed_db([("INSERT INTO outbox (id,agent,text,created_at) VALUES (?,?,?,?)",
                         ("a" * 32, "coach", "bonjour", "2026-01-01T00:00:00+00:00"))])
        bridge.start(write=False)
        assert wait_until(lambda: bridge.logged("what the agents deleted before had left behind: erased"), timeout=20), \
            bridge.logged("what the agents deleted before left: not looked at now")
        assert bridge.logged("what the agents deleted before had left behind: erased")[-1]["erased"] == 1
        assert wait_until(lambda: not kept_of(bridge, "coach") and not owed(bridge), timeout=75), owed(bridge)
        assert set(deletions(guichet)) == {"coach"} and list(guichet.passwords) == ["lilas"]
        assert len(kept_of(bridge, "lilas")) == 2
    finally:
        guichet.stop()
