"""Creation on a migrated place, without a gateway or a usable Hermes executable."""
import json

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from conftest import managed_install, profile, wait_registered
from test_rust_agent_122_parity import MockOpenAI


@pytest.mark.parametrize("mode", ["offer", "coexist", "allowlist"])
def test_direct_profile_and_first_turn_leave_neighbours_alone(bridges, fakes, mode):
    calls = []

    def answer(body):
        if body.get("stream"):
            calls.append(body)
        return {"content": "Bonjour Lilas"}

    model = MockOpenAI(answer).start()
    try:
        b = bridges.new()
        b.config.update(agents={}, cloud=mode != "coexist", place={"spare_agents": 1, "agents_max": 2})
        home = managed_install(b, fakes, agents=("bip",), rust_agent=True, coexist_hermes=mode == "coexist",
                               hub_url="http://127.0.0.1:1")
        b.config["agents"]["bip"]["hermes_url"] = "http://127.0.0.1:1/p/bip"
        if mode == "allowlist":
            # A trailing comma is not an opt-in for every future agent.
            b.env_extra["BIPAGENTS_RUST_AGENT"] = "bip,lilas-2,"
        for folder in (home, profile(home, "bip")):
            (folder / "config.yaml").write_text(
                f"model:\n  provider: custom\n  default: test-model\n  base_url: {model.url}\n  key_env: CUSTOM_MODEL_API_KEY\n")
            (folder / ".env").write_text("CUSTOM_MODEL_API_KEY=synthetic-key\nAPI_SERVER_KEY=old-key\n")
        pool = b.root / "spare-agents.json"
        pool.write_text(json.dumps([{"id": "agent_b1234567", "key": "spare-key"}]))
        files = [pool]
        for name in ("lilas", "agent_b1234567"):
            folder = profile(home, name)
            for filename, text in [("config.yaml", "model: {provider: lmstudio}\n"), (".env", "API_SERVER_KEY=private\n"),
                                   ("SOUL.md", "Keep this personality.")]:
                path = folder / filename
                path.write_text(text)
                files.append(path)
        if mode == "coexist":
            files.extend([home / "config.yaml", home / ".env"])
        original = [path.read_bytes() for path in files]
        b.start()
        wait_registered(b, ["bip"])
        if mode == "allowlist":
            # The Hermes pool remains active: its startup maintenance (no_nous)
            # still reconciles managed spares. The native creation must leave it alone.
            assert [path.read_bytes() for path in files[:4]] == original[:4]
            original = [path.read_bytes() for path in files]
        body = {"name": "Lilas", "kind": "work", "role": "Suivre les ventes", "client_id": "create-lilas"}
        made = b.post("/v1/agents", headers=AUTH, json=body)
        assert made.status_code == 201 and made.json()["id"] == "lilas-2", made.text
        target = home / "profiles" / "lilas-2"
        assert (target / "state.db").is_file()
        assert "Suivre les ventes" in (target / "SOUL.md").read_text()
        assert "API_SERVER_KEY=old-key" not in (target / ".env").read_text()
        assert not (b.root / "agents-preparing.json").exists()
        sent = b.post("/v1/threads/main/messages", headers=AUTH,
                      json={"agent": "lilas-2", "client_id": "first-lilas", "text": "Bonjour"})
        assert sent.json().get("state") == "started", sent.text
        assert b.post("/v1/agents", headers=AUTH, json=body).json() == made.json()
        assert b.post("/v1/agents", headers=AUTH, json={"name": "Rose", "kind": "daily"}).status_code == 409

        def replies():
            page = b.get("/v1/threads/main/timeline", headers=AUTH, params={"agent": "lilas-2"}).json()
            return [item for item in page["items"] if item.get("text") == "Bonjour Lilas"]

        assert wait_until(replies, timeout=10)
        assert len(calls) == len(replies()) == 1
        tools = {t["function"]["name"] for t in calls[0]["tools"]}
        if mode == "coexist":
            # The personal config has no deferred tool catalogue.
            assert "clarify" in tools and any(t.startswith("mcp__bipagents__") for t in tools), tools
            assert not {"terminal", "execute_code"} & tools
        else:
            assert {"tool_call", "tool_search"} <= tools
        assert any("Suivre les ventes" in str(m["content"]) for m in calls[0]["messages"] if m["role"] == "system")
        assert not b.logged("spare agent taken") and not b.logged("spare agents made")
        assert not [c for c in b.commands.all() if c["cmd"] == "hermes" or "restart" in c["argv"]]
        assert [path.read_bytes() for path in files] == original
    finally:
        model.stop()
